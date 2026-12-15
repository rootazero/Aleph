"""Functional v8 checks on stock Gateway. No candidate timing or external Search requests."""
import argparse
import asyncio
from contextlib import AsyncExitStack
import gzip
from hashlib import sha256
import itertools
import json
from pathlib import Path
import re
import sys
import tempfile
import tomllib
from time import monotonic_ns as now

from records import inspect_frame, parse, require

NAMESPACE = 'aleph/search/providers'
CHANNEL = 'aleph/gateway/channels'
NAMES = [f'test-{i:04}' for i in range(1000)]


def encode(obj):
    return json.dumps(obj, separators=(',', ':'), ensure_ascii=False)


def compare_inventory(actual, expected):
    require(encode(actual) == encode(expected), 'inventory order or data')


def transition(before, after, changed, removed):
    require(list(after) == sorted((before.keys() - removed) | changed), 'ordered membership')
    revision = {after[k] for k in changed}
    if changed:
        require(len(revision) == 1 and min(revision) > max(before.values(), default=0), 'batch')
    require(all(v == before[k] for k, v in after.items() if k not in changed), 'unchanged')


def committed(before, diffs, final):
    """The two validated changes have distinct values. The persisted winner committed last."""
    require(len(diffs) == 2 and len(before) == 1, 'writer count')
    key, = before
    values = [d['new_value'] for d in diffs]
    require(len(set([*values, before[key]])) == 3 and final in values, 'commit values')
    last = values.index(final)
    require(all(d['path'] == key for d in diffs), 'commit path')
    require(diffs[1-last]['old_value'] == before[key] and
            diffs[last]['old_value'] in (before[key], values[1-last]), 'previews')
    return [1-last, last]


class Gateway:
    def __init__(self, out, sockets, pid):
        self.sockets, self.pid = sockets, pid
        self.ids = itertools.count(10000)
        self.out = out
        self.tag = 'setup'
        self.index = -1
        self.cursor = None
        self.descriptors = {}

    async def call(self, client, method, params, error=False):
        k = next(self.ids)
        request = encode(dict(id=k, jsonrpc='2.0', method=method, params=params))
        ws = self.sockets[client]
        start = now()
        await ws.send(request)
        async with asyncio.timeout(30):
            while True:
                raw = await ws.recv()
                obj = parse(raw)
                if obj.get('id') == k:
                    break
                require('id' not in obj, 'unmatched reply')
        end = now()
        self.out.write(encode(dict(pid=self.pid, client=client, tag=self.tag, index=self.index,
                                   request=request, start=start, end=end, raw=raw,
                                   length=len(raw.encode()), sha=sha256(raw.encode()).hexdigest()))+'\n')
        require(type(obj['id']) is int and obj['jsonrpc'] == '2.0', 'envelope')
        require(('error' in obj) == error and ('result' in obj) != error, (method, obj.get('error')))
        return obj

    async def discover(self, client, namespace):
        response = await self.call(client, 'capabilities.describe', {} if namespace is None else {'namespace': namespace})
        zero = {'voice/conversation', 'aleph/resources/browser.runtime'} if namespace is None else ()
        meta = inspect_frame(encode(response), response['id'], zero=zero)
        if self.cursor is None:
            self.cursor = meta['cursor']
        require(self.cursor == meta['cursor'], 'unexpected Channel cursor')
        return response['result']['capabilities']

    async def read(self, client=1):
        rows = await self.discover(client, NAMESPACE)
        vector = {}
        for row in rows:
            desc = row['descriptor']
            name = desc['id'].removeprefix(NAMESPACE + '/')
            require(desc['id'] == NAMESPACE + '/' + name and desc['namespace'] == NAMESPACE, 'search id')
            vector[name] = desc['revision']
            status = desc['provider_status']
            require(status['state'] == 'ready', 'unready provider')
            canonical = encode(dict(row, descriptor=dict(desc, revision=0)))
            require(self.descriptors.setdefault((name, status['provider_type']), canonical) == canonical,
                    'changed descriptor')
        return vector

    async def patch(self, changes, client=0, path='search', error=False):
        obj = await self.call(client, 'config.patch', dict(path=path, patch=changes, dry_run=False), error)
        return obj['error' if error else 'result']


async def inventory(g, count, size, rounds):
    from webhook_provider_lifecycle import validate_instances
    names = {f'fixture-{i}' for i in range(count)}
    previous = None
    for g.index in range(rounds):
        search = await g.discover(0, NAMESPACE)
        channels = await g.discover(1, CHANNEL)
        full = await g.discover(2, None)
        listing = (await g.call(3, 'channels.list', {}))['result']['channels']
        validate_instances(channels, names)
        require(len(listing) == count and {r['id'] for r in listing} == names, 'listing')
        require([r['descriptor']['id'] for r in search] == [NAMESPACE+'/'+n for n in NAMES[:size]], 'search')
        for ns, rows in [(CHANNEL, channels), (NAMESPACE, search)]:
            compare_inventory([r for r in full if r['descriptor']['namespace'] == ns], rows)
        current = [search, channels, full, listing]
        if previous is not None:
            compare_inventory(current, previous)
        previous = current


async def launch(server, out, size, count, rounds, writes):
    from webhook_provider_lifecycle import configure, connect, socket_port, Rpc
    with tempfile.TemporaryDirectory(prefix='g8') as tmp, (out/'server.log').open('xb') as log:
        root = Path(tmp)
        port = socket_port()
        env = configure(root, port, socket_port(), False)
        env.update(TMPDIR=tmp, TOKIO_WORKER_THREADS='8', RUST_MIN_STACK='268435456',
                   CARGO_NET_OFFLINE='true', RUSTUP_AUTO_INSTALL='0')
        config = Path(env['ALEPH_HOME'])/'config.toml'
        text = re.sub(r'(?ms)^\[channels\..*?(?=^\[cron\])', '', config.read_text())
        for i in range(count):
            text += f'\n[channels.fixture-{i}]\ntype="webhook"\nenabled=false\npath="/webhook/fixture-{i}"\n'
        text += '\n[search]\nweb_fetch_fallback=false\nmax_results=5\n'
        text += 'enabled=true\ndefault_provider="test-0000"\n' if size else 'enabled=false\nbackends={}\n'
        for n in NAMES[:size]:
            text += f'[search.backends.{n}]\nprovider_type="searxng"\nbase_url="https://search.invalid"\nmin_request_interval_ms=10\n'
        config.write_text(text)
        proc = await asyncio.create_subprocess_exec(str(server), '--port', str(port), 'start', cwd=root,
                                                    env=env, stdout=log, stderr=log)
        try:
            with server.open('rb') as f:
                import hashlib
                identity = dict(pid=proc.pid, binary=hashlib.file_digest(f,'sha256').hexdigest(),
                                config=sha256(text.encode()).hexdigest(), port=port, size=size, count=count, rounds=rounds)
            (out/'identity.json').write_text(encode(identity))
            async with AsyncExitStack() as stack:
                sockets = [await stack.enter_async_context(await connect(proc, port)) for _ in range(5)]
                for ws in sockets:
                    await Rpc(ws).result('connect', dict(client='z8', version='1'))
                with gzip.open(out/'frames.jsonl.gz','xt', compresslevel=1) as stream:
                    g = Gateway(stream, sockets, proc.pid)
                    await inventory(g, count, size, rounds)
                    if writes:
                        await matrix(g, rounds, config)
        finally:
            if proc.returncode is None:
                proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), 8)
                except TimeoutError:
                    proc.kill()
                    await proc.wait()
            (out/'server-exit').write_text(str(proc.returncode))


async def matrix(g, rounds, config):
    last = NAMES[-1]
    values = dict.fromkeys(NAMES, 10)
    before = await g.read()
    for g.index in range(rounds):
        i = g.index
        number = 100 + 10*i
        def delta(k, value):
            values[k] = value
            return {k: dict(min_request_interval_ms=value)}

        async def step(tag, patch, changed=(), removed=(), path='search', error=False, readers=1):
            nonlocal before
            g.tag = tag
            result, *reads = await asyncio.gather(g.patch(patch, path=path, error=error),
                                                 *(g.read(j+1) for j in range(readers)))
            after = await g.read()
            transition(before, after, set(changed), set(removed))
            for row in reads:
                require(encode(row) in (encode(before), encode(after)), 'partial publication')
            before = after
            return result

        await step('noop', dict(max_results=5 if i == 0 else 7 + (i-1)%2))
        await step('equivalent', dict(backends={last: dict(verified=i%2==0)}))
        await step('route', dict(max_results=7+i%2))
        await step('unrelated', dict(check_interval_secs=2+i%2), path='cron')
        single = NAMES[[0, 500, 999][i%3]]
        await step('single', dict(backends=delta(single, number)), [single])
        await step('all', dict(backends={k:delta(k, number+1)[k] for k in NAMES}), NAMES, readers=3)
        await step('invalid', dict(backends={last:dict(base_url='invalid')}), error=True)
        await step('recover', dict(backends=delta(last,number+2)), [last])
        await step('remove', dict(backends={last:None}), removed=[last])
        await step('insert', dict(backends={last:dict(provider_type='searxng', base_url='https://search.invalid',
                                                      min_request_interval_ms=values[last])}), [last])
        await step('disable', dict(enabled=False), removed=NAMES)
        await step('enable', dict(enabled=True), NAMES)
        for same in (True, False):
            g.tag = 'same' if same else 'different'
            keys = [NAMES[0], NAMES[0 if same else 1]]
            old = {f'search.backends.{k}.min_request_interval_ms': values[k] for k in keys}
            n = number + (3 if same else 5)
            patches = [dict(backends=delta(k, n+j)) for j, k in enumerate(keys)]
            a, b, *reads = await asyncio.gather(g.patch(patches[0]), g.patch(patches[1],4),
                                               *(g.read(j) for j in (1,2,3)))
            after = await g.read()
            diffs = [a['diff'][0], b['diff'][0]]
            require(all(len(r['diff']) == 1 for r in (a,b)), 'diff')
            require([r['new_value'] for r in diffs] == [n,n+1], 'values')
            persisted = tomllib.loads(config.read_text())['search']['backends']
            actual = {k:persisted[k]['min_request_interval_ms'] for k in keys}
            if same:
                order = committed(old, diffs, actual[keys[0]])
                values[keys[0]] = diffs[order[-1]]['new_value']
            else:
                require(all(old[r['path']] == r['old_value'] for r in diffs), 'old')
                order = sorted([0,1], key=lambda j:after[keys[j]])
            require(all(actual[k] == values[k] for k in keys), 'durable values')
            print(encode(dict(index=i, tag=g.tag, actual=actual, order=order)), flush=True)
            first, second = [keys[j] for j in order]
            end = after[second]
            mid = dict(before, **{first:end-1})
            transition(before, mid, {first}, set())
            transition(mid, after, {second}, set())
            for row in reads:
                require(encode(row) in (encode(before),encode(mid),encode(after)), 'multiwriter batch')
            before = after
        await step('policy', dict(allow_private_network=i%2==0), NAMES, path='ssrf')
        await step('synthetic', dict(backends={last:dict(provider_type='tavily', api_key='fixture-only-a')}), [last])
        await step('credential', dict(backends={last:dict(api_key='fixture-only-b')}), [last])
        await step('restore', dict(backends={last:dict(provider_type='searxng', api_key=None)}), [last])
        g.tag = 'adjacent'
        await g.call(0, 'health', {})
        await g.call(0, 'z8.missing', {}, True)
        await g.call(0, 'voice.turn.cancel', {}, True)
        print(i, 'ok', flush=True)


if __name__ == '__main__':
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]/'qa/channels'))
    parser = argparse.ArgumentParser()
    parser.add_argument('server', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--size', type=int, choices=[0,1,100,1000], default=1000)
    parser.add_argument('--count', type=int, choices=[0,1,16,128], default=0)
    parser.add_argument('--rounds', type=int, default=35)
    parser.add_argument('--writes', action='store_true')
    args = parser.parse_args()
    require(args.rounds >= 1 and (not args.writes or args.size == 1000), 'conditions')
    args.out.mkdir(parents=True)
    asyncio.run(launch(args.server.resolve(), args.out, args.size, args.count, args.rounds, args.writes))
