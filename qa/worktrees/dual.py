#!/usr/bin/env python3
"""Exercise one Core over Desktop IPC and paired WSS with isolated accounts and Git."""
import argparse
import asyncio
from contextlib import AsyncExitStack
import json
import time
from pathlib import Path
import ssl
import sys
import tempfile

from baseline import ROOT, build, dual, network, run, samples, start_desktop


def changes(frames):
    for frame in frames:
        params = frame.get('params') or {}
        if frame.get('method') == 'event' and params.get('topic') == 'worktrees.changed':
            yield params['data']
        elif frame.get('method') == 'worktrees.changed':
            yield params


async def wait_change(rpc, frames, tree):
    # Rpc consumes notifications while waiting for the next response.
    async with asyncio.timeout(5):
        while not any(e['worktree_id'] == tree['id'] and e['revision'] == tree['revision']
                      for e in changes(frames)):
            await rpc.result('events.list', {})
            await asyncio.sleep(.02)


async def create(binary, out):
    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/项目 one'
        run('git', 'init', '-q', '-b', 'main', str(root))
        (root / 'example.txt').write_text('fixture')
        run('git', 'add', 'example.txt', cwd=root)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=root)
        frames = []
        with start_desktop(binary, home, out, frames.append) as (local, _):
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            ticket = local('gateway.ticket.create', {})['ticket']
            web_frames = []
            async with dual.panel(port, tls, 'owner', bootstrap_ticket=ticket, remote_frames=web_frames) as (web, owner):
                await web.result('events.subscribe', {'topics': ['worktrees.changed']})
                project = local('projects.create', {'name': 'Dual'})['project']['id']
                local('projects.bind_workspace', {'id': project, 'path': str(root)})
                scope = {'project_id': project}
                account = await web.result('users.create', {'display_name': 'Member', 'role': 'member'})
                member = account['user']['user_id']
                roster = {'id': project, 'user_id': member}
                local('projects.member.add', roster)
                ticket = local('gateway.ticket.create', {'user_id': member})['ticket']
                seen = []
                async with dual.panel(port, tls, 'member', remote_frames=seen, bootstrap_ticket=ticket) as (other, _):
                    await other.result('events.subscribe', {'topics': ['worktrees.changed']})
                    request = dict(scope, operation_id='shared', title='Task')
                    ipc_result, gateway_result = await asyncio.gather(
                        asyncio.to_thread(local, 'worktrees.create', request), web.result('worktrees.create', dict(request, idempotency_key='transport')))
                    assert ipc_result['id'] == gateway_result['id']
                    assert ipc_result['creator_id'] == owner['user_id'] and ipc_result['state'] == 'ready'
                    key = {'worktree_id': ipc_result['id']}
                    assert 'error' in await web.call('worktrees.create', dict(request, title='Different', idempotency_key='transport'))
                    assert 'error' in await web.call('worktrees.create', dict(request, creator_id=member))
                    assert (await web.result('worktrees.list', scope)) == [ipc_result]
                    assert local('worktrees.get', key) == ipc_result
                    assert (await web.result('worktrees.reconcile', key)) == ipc_result
                    assert not await other.result('worktrees.list', scope)
                    assert 'error' in await other.call('worktrees.get', key)
                    assert 'error' in await other.call('worktrees.create', request)
                    rel = Path(ipc_result['path']).relative_to(root)
                    listing = await other.result('projects.workspace.list', dict(scope, rel_path=str(rel.parent)))
                    assert rel.name not in str(listing)
                    assert 'error' in await other.call('projects.workspace.read', dict(scope, rel_path=str(rel / 'example.txt')))
                    settings = dict(scope, expected_revision=0, default_parent=str(root), preview_presets=[])
                    assert 'error' in await other.call('worktrees.settings.set', settings)
                    saved = await web.result('worktrees.settings.set', settings)
                    assert saved['revision'] == 1 and saved == local('worktrees.settings.get', scope)
                    assert 'error' in await web.call('worktrees.settings.set', settings)
                    assert not list(changes(seen))
                    await wait_change(web, web_frames, ipc_result)
                    events = list(changes(frames))
                    assert events and events[-1]['revision'] == ipc_result['revision']
                    assert all(e['worktree_id'] == key['worktree_id'] for e in events)
                    assert list(changes(web_frames)) == events
                    # A reconnect with no event cursor must reload an authorized snapshot.
                    if events[-1]['sequence'] != 1:
                        snapshot = await web.result('worktrees.get', key)
                        assert snapshot['revision'] == events[-1]['revision']
                    assert [e['sequence'] for e in events] == sorted({e['sequence'] for e in events})
                    ticket = local('gateway.ticket.create', {'user_id': member})['ticket']
                    local_seen = []
                    async with dual.panel(port, tls, 'local-member', local_frames=local_seen,
                                          bootstrap_ticket=ticket) as (guest, member_hello):
                        assert member_hello['user_id'] == member
                        await guest.result('events.subscribe', {'topics': ['worktrees.changed']})
                        personal = await guest.result('worktrees.create', dict(request, title='Member task'))
                        private = {'worktree_id': personal['id']}
                        await wait_change(guest, local_seen, personal)
                        assert personal['creator_id'] == member
                        assert [e['worktree_id'] for e in changes(local_seen)] == [personal['id']]
                        for shared in ('example.txt', '.git/HEAD', '.git/config'):
                            await guest.result('projects.workspace.read', dict(scope, rel_path=shared))
                            await web.result('projects.workspace.read', dict(scope, rel_path=shared))
                        listing = await guest.result('projects.workspace.list', dict(scope, rel_path=str(rel.parent)))
                        assert rel.name not in str(listing)
                        assert 'error' in await guest.call('projects.workspace.read', dict(scope, rel_path=str(rel / 'example.txt')))
                        personal_path = Path(personal['path'])
                        assert personal_path.parent == root
                        # The directory picker is mounted on Gateway only.
                        workspace = local('projects.workspace.list', scope)
                        picker = await web.result('fs.list_dir', {'path': str(root)})
                        for listing in (workspace, picker):
                            names = {entry['name'] for entry in listing['entries']}
                            assert personal_path.name not in names
                            assert 'example.txt' in names
                        second = local('worktrees.create', dict(request, operation_id='second', title='Second'))
                        await wait_change(web, web_frames, second)
                        assert all(e['worktree_id'] != personal['id'] for e in changes(web_frames))
                        assert 'error' in await web.call('worktrees.get', private)
                        assert 'error' in await guest.call('worktrees.settings.set', dict(settings, expected_revision=1))
                        subscription = {'topic': 'worktrees.changed', 'where': [
                            {'field': 'worktree_id', 'equals': personal['id']} ]}
                        await guest.result('events.subscribe', {'topics': [subscription]})
                        assert personal['id'] in str(await guest.result('events.list', {}))
                        assert [e['worktree_id'] for e in changes(local_seen)] == [personal['id']]
                        local('projects.member.remove', roster)
                        assert 'error' in await guest.call('worktrees.get', private)
                        for _ in range(20):
                            filters = await guest.result('events.list', {})
                            if personal['id'] not in str(filters):
                                break
                            await asyncio.sleep(.05)
                        assert personal['id'] not in str(filters)
                        assert 'worktrees.changed' in str(filters)
                        third = local('worktrees.create', dict(request, operation_id='third', title='Third'))
                        await wait_change(web, web_frames, third)
                        # Drain actual frames while the broad subscription remains live.
                        for _ in range(5):
                            await asyncio.sleep(.05)
                            await guest.result('events.list', {})
                        assert [e['worktree_id'] for e in changes(local_seen)] == [personal['id']]
                    assert 'error' in await other.call('worktrees.list', scope)
                    assert not list(changes(seen))
                assert (await web.result('worktrees.create', dict(request, idempotency_key='transport'))) == ipc_result
                assert len(run('git', 'worktree', 'list', '--porcelain', cwd=root).split('worktree ')) == 6
            network(local, False, 'cwd')
        with start_desktop(binary, home, out, name='restart') as (local, _):
            assert local('worktrees.create', request) == ipc_result
            assert local('worktrees.settings.get', scope) == saved


async def paired_owner(stack, local, port, tls, name):
    ticket = local('gateway.ticket.create', {})['ticket']
    web, _ = await stack.enter_async_context(
        dual.panel(port, tls, name, bootstrap_ticket=ticket, remote_frames=[]))
    return web


async def review_changes(binary, out):
    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/项目 review'
        run('git', 'init', '-q', '-b', 'main', str(root))
        run('git', 'config', 'user.name', 'QA', cwd=root)
        run('git', 'config', 'user.email', 'qa@example.invalid', cwd=root)
        (root / 'shared.txt').write_text('original\n')
        run('git', 'add', '.', cwd=root)
        run('git', 'commit', '-qm', 'fixture', cwd=root)
        with start_desktop(binary, home, out) as (local, _):
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            async with AsyncExitStack() as clients:
                web = await paired_owner(clients, local, port, tls, 'review')

                async def both(method, params):
                    ipc, gateway = await asyncio.gather(
                        asyncio.to_thread(local, method, params), web.result(method, params))
                    assert ipc == gateway, method
                    return ipc

                conflict = dict(code=-32031, data='conflict', message='worktree conflict')
                invalid = dict(code=-32602, data='invalid_request', message='invalid worktree request')

                async def rejected(method, params, expected):
                    reply = await web.call(method, params)
                    assert reply.get('error') == expected, reply
                    try:
                        local(method, params)
                    except RuntimeError as error:
                        assert str(error) == f"{method} failed: {reply['error']}", error
                    else:
                        raise AssertionError(f'{method} accepted stale or foreign input')

                project = local('projects.create', {'name': 'Review'})['project']['id']
                local('projects.bind_workspace', {'id': project, 'path': str(root)})
                trees = []
                markers = [f'REVIEW_TREE_{i}!' for i in range(5)]
                for i, marker in enumerate(markers):
                    create_tree = dict(project_id=project, title=f'Review {i}', operation_id=f'review-{i}')
                    tree = await (web.result('worktrees.create', create_tree) if i % 2 else
                                  asyncio.to_thread(local, 'worktrees.create', create_tree))
                    path = Path(tree['path'])
                    trees.append(tree)
                    file = path / 'shared.txt'
                    file.write_text(marker + ' committed\n')
                    run('git', 'commit', '-qam', 'committed', cwd=path)
                    file.write_text(marker + ' staged\n')
                    run('git', 'add', 'shared.txt', cwd=path)
                    file.write_text(marker + ' unstaged\n')
                    (path / 'new file').write_text(marker + ' untracked\n')
                for i, tree in enumerate(trees):
                    # Each tree costs 22 RPCs across both transports. Let the shared
                    # 100-request window expire between complete tree reviews.
                    if i == 3:
                        await clients.aclose()
                        await asyncio.sleep(60)
                        web = await paired_owner(clients, local, port, tls, 'review-reconnect')
                    path = Path(tree['path'])
                    params = dict(id=tree['id'], revision=tree['revision'])
                    listing = await both('worktrees.changes', params)
                    assert listing['id'] == tree['id'] and not listing['next_cursor']
                    assert len(listing['files']) == 6
                    seen = set()
                    for file in listing['files']:
                        scope, name = file['scope'], file['path']
                        seen.add((scope, name))
                        request = dict(id=tree['id'], generation=listing['generation'],
                                       file_id=file['file_id'], idempotency_key='repeat-review')
                        diff = await both('worktrees.diff', request)
                        assert not diff['binary'] and not diff['truncated'] and not diff['next_cursor']
                        assert diff['generation'] == listing['generation'] and diff['file_id'] == file['file_id']
                        assert [m for m in markers if m in diff['patch']] == [markers[i]]
                        if name == 'shared.txt':
                            args = {'cumulative': [tree['base_commit']], 'committed': [tree['base_commit'], 'HEAD'],
                                    'staged': ['--cached', 'HEAD'], 'unstaged': []}[scope]
                            assert diff['patch'].strip() == run('git', 'diff', *args, '--', name, cwd=path)
                        else:
                            assert name == 'new file' and '+' + (path / name).read_text() in diff['patch']
                    assert seen == {(s, 'shared.txt') for s in ('cumulative', 'committed', 'staged', 'unstaged')} | {
                        ('cumulative', 'new file'), ('untracked', 'new file')}
                    await rejected('worktrees.diff', dict(request, id=trees[i-1]['id']), conflict)
                    await rejected('worktrees.diff', dict(request, path='../shared.txt'), invalid)
                    (path / 'new file').write_text(markers[i] + ' externally changed\n')
                    await rejected('worktrees.diff', request, conflict)
                    assert (await both('worktrees.changes', params))['generation'] != listing['generation']
                assert (root / 'shared.txt').read_text() == 'original\n'
            network(local, False, 'cwd')


class Probe(dual.Turn):
    def __init__(self, label, name, args):
        super().__init__(label)
        self.name, self.args = name, args

    def reply(self, request):
        if not self.sent:
            assert self.name in {tool['name'] for tool in request['tools']}, self.name
            self.sent.append(f'toolu_{self.label}')
            return dual.events(request, [(self.sent[0], self.name, self.args)], self.answer)
        response = super().reply(request)
        assert self.sent[-1] in self.received, self.received
        if self.name == 'file_write' and len(self.sent) == 1:
            # Verify cwd even after denial so the verifier sees a follow-up check.
            assert 'bash' in {tool['name'] for tool in request['tools']}
            self.done = False
            self.sent.append(f'toolu_{self.label}_shell')
            return dual.events(request, [(self.sent[-1], 'bash', {'cmd': f'pwd -P > {self.pwd_file}'})], self.answer)
        return response

    def check_cwd(self, expected):
        assert Path((expected / self.pwd_file).read_text().strip()) == expected


class RunTurn(Probe):
    def __init__(self, label, filename, shell_gate=None):
        super().__init__(label, 'file_write', {'file_path': filename})
        self.filename = filename
        self.args['content'] = self.marker
        self.write_received = asyncio.Event()
        self.shell_gate = shell_gate

    def reply(self, request):
        if not self.sent:
            self.first_prompt = time.monotonic()
        response = super().reply(request)
        if self.done:
            self.final_prompt = time.monotonic()
        elif self.sent[0] in self.received:
            self.write_received.set()
            self.release = self.shell_gate
        return response

    async def finish(self, web, provider, receipt, report, path):
        await dual.finish(web.result, provider, self, receipt, report, poll_interval=.15)
        self.check_cwd(path)
        # The model may see only a receipt. Check the actual write in Core history.
        assert not self.received[self.sent[0]].get('is_error'), self.received
        history = await web.result('chat.history', {'session_key': receipt['session_key']})
        row, = [row for row in history['messages'] if row.get('tool_call', {}).get('call_id') == self.sent[0]
                and row['tool_call']['run_id'] == receipt['run_id'] and row['content']]
        assert row['tool_call']['status'] == 'succeeded', row
        # History encodes the tool's JSON string as a JSON value.
        result = json.loads(json.loads(row['content']))
        assert result['success'] and Path(result['path']) == path / self.filename, result


class RunProvider(dual.Provider):
    child_path = None
    child_verified = False

    async def respond(self, server, writer, request):
        # The isolated child has fresh context. Inspect the checkout while its handle is live.
        messages = json.dumps(request['messages'])
        if request.get('stream') and 'qa-child-checkout' in messages and 'qa-cwd-delegate-request' not in messages:
            try:
                inventory = run('git', '-c', 'core.quotePath=false', 'worktree', 'list', '--porcelain', cwd=self.root)
                added = {Path(line[9:]) for line in inventory.splitlines() if line.startswith('worktree ')} - self.checkouts
                assert len(added) == 1, inventory
                child = added.pop()
                assert run('git', 'rev-parse', 'HEAD', cwd=child) == self.commit
                if self.child_path is None:
                    self.child_path = child
                    calls = [('toolu_child_shell', 'bash', {'cmd': 'pwd -P > child-pwd.txt'})]
                    server.respond(writer, dual.events(request, calls, ''), 'text/event-stream')
                    return
                assert child == self.child_path
                cwd = child / self.relative
                assert Path((cwd / 'child-pwd.txt').read_text().strip()) == cwd
                self.child_verified = True
            except Exception as error:
                self.errors.append(error)
            server.respond(writer, dual.events(request, [], 'child checkout verified'), 'text/event-stream')
            return
        await super().respond(server, writer, request)


def core_usage(pid):
    duration, rss = run('ps', '-p', str(pid), '-o', 'time=,rss=').split()
    fields = duration.split(':')
    return sum(float(part) * 60**i for i, part in enumerate(reversed(fields))), int(rss)


async def timings(binary, out, n):
    results = {}
    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/measure'
        run('git', 'init', '-q', '-b', 'main', str(root))
        (root / 'file.txt').write_text('original\n')
        run('git', 'add', '.', cwd=root)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=root)
        with (home / 'config.toml').open('a') as config:
            config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 2000\n')
        with start_desktop(binary, home, out) as (local, _):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            ticket = local('gateway.ticket.create', {})['ticket']
            async with dual.panel(port, tls, 'timings', bootstrap_ticket=ticket) as (web, _):
                for channel, call in [('desktop', ipc), ('gateway', web.result)]:
                    directory = root.parent / channel
                    run('git', 'clone', '-q', str(root), str(directory))
                    project = (await call('projects.create', {'name': channel}))['project']['id']
                    await call('projects.bind_workspace', {'id': project, 'path': str(directory)})
                    create, summary = [], []
                    for i in range(n + 1):
                        params = dict(project_id=project, operation_id=f'bench-{i}', title=f'Task {i}')
                        start = time.monotonic()
                        tree = await call('worktrees.create', params)
                        create.append(dual.elapsed(start))
                        assert tree['state'] == 'ready' and any(r['kind'] == 'session' for r in tree['resources'])
                        (Path(tree['path']) / 'file.txt').write_text('modified\n')
                        params = dict(id=tree['id'], revision=tree['revision'])
                        start = time.monotonic()
                        page = await call('worktrees.changes', params)
                        summary.append(dual.elapsed(start))
                        assert page['id'] == tree['id'] and {f['path'] for f in page['files']} == {'file.txt'}
                    results[channel] = dict(create=samples(create, n), summary=samples(summary, n))
    return results


async def runs(binary, out):
    provider = RunProvider(out)
    report = {'turns': {}, 'samples': {}}
    async with dual.profile(out, provider) as (home, port):
        root = home.parent / 'workspaces/parallel'
        provider.root = root
        run('git', 'init', '-q', '-b', 'main', str(root))
        provider.relative = Path('apps/client')
        selected = root / provider.relative
        definition = selected / '.aleph/agents/checkout.md'
        definition.parent.mkdir(parents=True)
        definition.write_text('''---
id: checkout
description: Inspect checkout
when_to_use: Verify checkout
isolation: {kind: worktree}
---
Report the checkout.
''')
        commit = ['git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm']
        run('git', 'add', '.', cwd=root)
        run(*commit, 'fixture', cwd=root)
        with start_desktop(binary, home, out) as (local, process):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            whole = local('projects.create', {'name': 'Repository'})['project']['id']
            local('projects.bind_workspace', {'id': whole, 'path': str(root)})
            project = local('projects.create', {'name': 'Five'})['project']['id']
            local('projects.bind_workspace', {'id': project, 'path': str(selected)})
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            ticket = local('gateway.ticket.create', {})['ticket']
            async with dual.panel(port, tls, 'runs', bootstrap_ticket=ticket, remote_frames=[]) as (web, _):
                trees = [await web.result('worktrees.create', {'project_id': project, 'operation_id': f'tree{i}',
                                                                'title': f'Task {i}'}) for i in range(5)]
                keys = [next(r['id'] for r in tree['resources'] if r['kind'] == 'session') for tree in trees]
                checkouts = [Path(tree['path']) for tree in trees]
                paths = [checkout / provider.relative for checkout in checkouts]
                assert len(set(keys)) == len(set(paths)) == 5
                second = {'id': trees[0]['id'], 'operation_id': 'another'}
                extra = local('worktrees.sessions.create', second)['session_key']
                assert extra not in keys and (await web.result('worktrees.sessions.create', second))['session_key'] == extra
                for method, field in [('chat.send', 'message'), ('agent.run', 'input')]:
                    for override, value in [('initial_directory', str(root)), ('project_root', str(root)),
                                            ('worktree_id', trees[1]['id']), ('worktree_root', str(paths[0])),
                                            ('worktree_session', extra)]:
                        reply = await web.call(method, {'session_key': extra, field: 'invalid', override: value})
                        assert 'error' in reply, reply
                        if override.startswith('worktree_'):
                            assert 'Invalid worktree session' in reply['error']['message'], reply

                async def agent_run(_method, params):
                    params['input'] = params.pop('message')
                    return await web.result('agent.run', params)

                shell_gate = asyncio.Event()
                turns = [RunTurn(f'run{i}', 'marker.txt', shell_gate) for i in range(5)]
                gate = asyncio.Event()
                receipts = []
                # Measure a quiescent five-tree Core before run events can back up the IPC writer.
                assert len(await ipc('worktrees.list', {'project_id': project})) == 5
                memory = []
                await asyncio.sleep(1)
                begin = time.monotonic()
                initial, _ = core_usage(process.pid)
                idle_samples = 5
                for _ in range(idle_samples):
                    await asyncio.sleep(1)
                    cpu, rss = core_usage(process.pid)
                    memory.append(rss)
                idle = 100 * (cpu - initial) / (time.monotonic() - begin)

                async def monitor():
                    while True:
                        memory.append((await asyncio.to_thread(core_usage, process.pid))[1])
                        await asyncio.sleep(.1)

                sampler = asyncio.create_task(monitor())
                try:
                    for i, (key, turn) in enumerate(zip(keys, turns)):
                        turn.release = gate
                        call = ipc if i % 2 else web.result
                        if i == 0:
                            call = agent_run
                        hint = {'worktree_id': trees[i]['id']} if i < 2 else {}
                        receipt = await dual.send(call, provider, turn, session_key=key, **hint)
                        assert receipt['session_key'] == key
                        receipts.append(receipt)
                    assert len({r['run_id'] for r in receipts}) == 5
                    await asyncio.wait_for(asyncio.gather(*(t.arrived.wait() for t in turns)), 7)
                    provider.check()
                    gate.set()
                    await asyncio.wait_for(asyncio.gather(*(t.write_received.wait() for t in turns)), 7)
                    provider.check()
                    # Release all Shell requests together. The shared WSS client has one reader.
                    shell_gate.set()
                    for turn, receipt, path in zip(turns, receipts, paths):
                        await turn.finish(web, provider, receipt, report, path)
                finally:
                    sampler.cancel()
                    gate.set()
                    shell_gate.set()
                    try:
                        await sampler
                    except asyncio.CancelledError:
                        pass
                starts = [t.first_prompt for t in turns]
                finishes = [t.final_prompt for t in turns]
                markers = [(path / 'marker.txt').read_text() for path in paths]
                assert max(starts) < min(finishes)
                assert len(set(markers)) == 5
                assert markers == [t.marker for t in turns]
                assert all(not (base / 'marker.txt').exists() for base in [root, selected, *checkouts])
                evidence = [dict(id=r['run_id'], start=start, finish=finish, expected=t.marker, marker=m)
                            for r, t, start, finish, m in zip(receipts, turns, starts, finishes, markers, strict=True)]
                print(json.dumps(evidence), flush=True)
                assert len(memory) > idle_samples

                async def exercise(key, turn):
                    sent = await dual.send(ipc, provider, turn, session_key=key)
                    assert await dual.finish(ipc, provider, turn, sent, report, poll_interval=.15) == key

                for label, target in [('sibling', paths[1]), ('main', root)]:
                    forbidden = target / 'forbidden.txt'
                    probe = Probe(label, 'file_write', {'file_path': str(forbidden), 'content': 'denied'})
                    await exercise(extra, probe)
                    probe.check_cwd(paths[0])
                    result = probe.received[probe.sent[0]]
                    assert 'access denied' in str(result['content']).lower(), result
                    assert not forbidden.exists() and not (paths[0] / forbidden.name).exists()
                run('git', 'add', 'marker.txt', cwd=paths[0])
                run(*commit, 'task-only', cwd=paths[0])
                provider.commit = run('git', 'rev-parse', 'HEAD', cwd=paths[0])
                provider.checkouts = {root, *checkouts}
                delegate = Probe('delegate', 'subagent', {'action': 'run', 'agent_type': 'checkout',
                                 'context': 'isolated', 'task': 'qa-child-checkout', 'run_in_background': False})
                await exercise(extra, delegate)
                assert provider.child_verified and not provider.child_path.exists(), delegate.received
                assert run('git', 'worktree', 'list', '--porcelain', cwd=root).count('worktree ') == 6
                await dual.exercise_room(web, provider, home.parent, report)
            ticket = local('gateway.ticket.create', {})['ticket']
            async with dual.panel(port, tls, 'reconnected', bootstrap_ticket=ticket, remote_frames=[]) as (web, _):
                retry = RunTurn('retry', 'qa-retry.txt')
                receipt = await dual.send(web.result, provider, retry, session_key=extra)
                await retry.finish(web, provider, receipt, report, paths[0])
                assert (paths[0] / retry.filename).read_text() == retry.marker
                checkouts[1].rename(root / 'moved')
                reply = await web.call('chat.send', {'session_key': keys[1], 'message': 'invalid'})
                assert 'error' in reply, reply
                assert (paths[2] / 'marker.txt').read_text() == markers[2]
            network(local, False, 'cwd')
    return dict(runs=evidence, idle_cpu_pct=idle, peak_rss_kib=max(memory), idle_samples=idle_samples)


def terminal_frames(frames, address, topic):
    for frame in frames:
        params = frame.get('params') or {}
        if frame.get('method') == 'event' and params.get('topic') == topic:
            data = params['data']
        elif frame.get('method') == topic:
            data = params
        else:
            continue
        if data.get('session_id') == address['session_id']:
            assert data.get('worktree_id') == address['worktree_id'], data
            yield data


async def wait_terminal(call, frames, address, topic):
    async with asyncio.timeout(8):
        while not any(terminal_frames(frames, address, topic)):
            await call('pty.list', {})
            await asyncio.sleep(.03)


async def pty(binary, out):
    import ast
    import fcntl
    import shlex

    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/terminal'
        run('git', 'init', '-q', '-b', 'main', str(root))
        selected = root / 'app'
        selected.mkdir()
        (selected / 'file').write_text('fixture')
        run('git', 'add', '.', cwd=root)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=root)
        with (home / 'config.toml').open('a') as config:
            config.write('\n[policies.terminal]\nenabled = true\n')
        desktop_frames = []
        with start_desktop(binary, home, out, desktop_frames.append) as (local, _):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            async def rejected(rpc, method, params, code=-32602):
                reply = await rpc.call(method, params)
                assert 'error' in reply and reply['error']['code'] == code, (method, reply)

            # Scoped lists resolve through the terminal capability. Session methods
            # reject an inaccessible session before capability dispatch.
            unavailable = {'code': -32099, 'message': 'terminal capability unavailable'}
            missing = {'code': -32602, 'message': 'terminal session was not found'}

            def denied(method, params, expected=missing):
                try:
                    local(method, params)
                except RuntimeError as error:
                    prefix = f'{method} failed: '
                    assert str(error).startswith(prefix), error
                    assert ast.literal_eval(str(error)[len(prefix):]) == expected, error
                else:
                    raise AssertionError(f'{method} accepted a mismatched terminal')

            for directory in [root, selected]:
                project = local('projects.create', {'name': directory.name})['project']['id']
                local('projects.bind_workspace', {'id': project, 'path': str(directory)})
                if directory == root:
                    root_project = project
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            ticket = local('gateway.ticket.create', {})['ticket']
            web_frames = []
            topics = {'topics': ['pty.screen', 'pty.exit']}
            async def check_revocation(rpc, frames, address, revoke, restore, *, desktop=False):
                # The shell runs independently after admission. Use a file barrier so
                # output and natural exit are guaranteed to happen after revocation.
                scope = {'worktree_id': address['worktree_id']}
                gate = root / ('release-' + address['session_id'])
                done = root / ('finished-' + address['session_id'])
                script = (f'while [ ! -f {shlex.quote(str(gate))} ]; do sleep .05; done; '
                          f'echo revoked-output; sleep .25; touch {shlex.quote(str(done))}; exit\n')
                channels = [(rpc.result, frames)]
                if desktop:
                    channels.append((ipc, desktop_frames))
                for _, seen in channels:
                    seen.clear()
                await rpc.result('pty.input', dict(address, data=script))
                for call, seen in channels:
                    await wait_terminal(call, seen, address, 'pty.screen')
                revoke()
                for method, payload in [('input', dict(address, data='echo denied\n')), ('attach', address), ('list', scope)]:
                    expected = unavailable if method == 'list' else missing
                    if desktop:
                        denied('pty.' + method, payload, expected)
                    response = await rpc.call('pty.' + method, payload)
                    assert response.get('error') == expected, response
                for _, seen in channels:
                    seen.clear()
                gate.touch()
                async with asyncio.timeout(8):
                    while not done.exists():
                        await asyncio.sleep(.05)
                for _ in range(6):
                    await asyncio.sleep(.05)
                    for call, _ in channels:
                        await call('pty.list', {})
                for _, seen in channels:
                    for topic in topics['topics']:
                        assert not list(terminal_frames(seen, address, topic)), topic
                restore()
                assert (await rpc.result('pty.list', scope))['exited']

            async with dual.panel(port, tls, 'pty', bootstrap_ticket=ticket, remote_frames=web_frames) as (web, _):
                await web.result('events.subscribe', topics)
                legacy = local('pty.spawn', {'command': '/bin/sh'})['session_id']
                trees = [local('worktrees.create', {'project_id': project, 'operation_id': f'pty{i}',
                                                   'title': f'Terminal {i}'}) for i in range(5)]
                scopes = [{'worktree_id': tree['id']} for tree in trees]
                # Stall the first checkout, then submit on the independent IPC connection.
                with (root / '.git' / f"aleph-{trees[0]['id']}.lock").open('a') as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX)
                    blocked = asyncio.create_task(web.result('pty.spawn', dict(scopes[0], command='/bin/sh')))
                    try:
                        await asyncio.sleep(.25)
                        other = await ipc('pty.spawn', dict(scopes[1], command='/bin/sh'))
                        assert not blocked.done()
                    finally:
                        fcntl.flock(lock, fcntl.LOCK_UN)
                        first = await blocked
                await ipc('pty.close', dict(scopes[0], session_id=first['session_id']))
                await ipc('pty.close', dict(scopes[1], session_id=other['session_id']))
                sessions = []
                for i, scope in enumerate(scopes):
                    spawn, use = (ipc, web.result) if i % 2 else (web.result, ipc)
                    await rejected(web, 'pty.spawn', dict(scope, cwd=str(root)))
                    owned_id = (await spawn('pty.spawn', dict(scope, command='/bin/sh')))['session_id']
                    address = dict(scope, session_id=owned_id)
                    sessions.append(address)
                    path = Path(trees[i]['path']) / 'app'
                    marker = path / 'terminal.txt'
                    script = f'{{ pwd -P && cd / && pwd -P; }} > terminal.txt && echo marker-{i}\n'
                    await use('pty.input', dict(address, data=script))
                    async with asyncio.timeout(8):
                        while not marker.exists() or len(marker.read_text().splitlines()) < 2:
                            await asyncio.sleep(.025)
                        while f'marker-{i}' not in str(await use('pty.attach', address)):
                            await asyncio.sleep(.025)
                    assert marker.read_text().splitlines() == [str(path), '/']
                    await rejected(web, 'pty.spawn', {'command': '/bin/sh', 'cwd': str(path)})
                    for call in (ipc, web.result):
                        rows = (await call('pty.list', scope))['sessions']
                        listed_ids = {row['session_id'] for row in rows}
                        assert listed_ids == {owned_id}
                        assert rows[0]['worktree_id'] == scope['worktree_id'] and Path(rows[0]['cwd']) == path
                    for call, frames in [(ipc, desktop_frames), (web.result, web_frames)]:
                        await wait_terminal(call, frames, address, 'pty.screen')
                    await use('pty.resize', dict(address, rows=24, cols=100))
                    await use('pty.history', address)
                assert not (selected / 'terminal.txt').exists()
                for call in (ipc, web.result):
                    rows = (await call('pty.list', {}))['sessions']
                    assert [r['session_id'] for r in rows] == [legacy] and 'worktree_id' not in rows[0]
                    await call('pty.attach', {'session_id': legacy})
                for method, payload in [('attach', {}), ('history', {}), ('input', {'data': 'exit\n'}),
                                        ('resize', {'rows': 4, 'cols': 8}), ('close', {})]:
                    for scope in ({}, scopes[1]):
                        wrong = dict(scope, session_id=sessions[0]['session_id'], **payload)
                        denied('pty.' + method, wrong)
                        response = await web.call('pty.' + method, wrong)
                        assert 'not found' in response['error']['message'], response
                await rejected(web, 'pty.attach', dict(scopes[0], session_id=legacy))
                account = await web.result('users.create', {'display_name': 'Member', 'role': 'member'})
                member = account['user']['user_id']
                local('projects.member.add', {'id': project, 'user_id': member})
                ticket = local('gateway.ticket.create', {'user_id': member})['ticket']
                async with dual.panel(port, tls, 'pty-member', local_frames=[], bootstrap_ticket=ticket) as (guest, hello):
                    assert hello['user_id'] == member
                    await rejected(guest, 'pty.list', scopes[0], code=-32000)
                    await rejected(guest, 'pty.attach', sessions[0], code=-32000)
                    await rejected(guest, 'pty.input', dict(sessions[0], data='exit\n'), code=-32000)
                # Both pty.* RPCs and subscriptions require an operator. Only the
                # repository project's roster entry should change during the test.
                account = await web.result('users.create', {'display_name': 'Terminal QA', 'role': 'admin'})
                operator = account['user']['user_id']
                root_member = {'id': root_project, 'user_id': operator}
                local('projects.member.add', root_member)
                local('projects.member.add', {'id': project, 'user_id': operator})
                ticket = local('gateway.ticket.create', {'user_id': operator})['ticket']
                frames = []
                async with dual.panel(port, tls, 'pty-operator', remote_frames=frames, bootstrap_ticket=ticket) as (other, hello):
                    assert hello['user_id'] == operator
                    await other.result('events.subscribe', topics)
                    await rejected(other, 'pty.attach', sessions[0])
                    personal = await other.result('worktrees.create', {'project_id': project, 'operation_id': 'operator-pty',
                                                                       'title': 'Operator'})
                    scope = {'worktree_id': personal['id']}
                    created = await other.result('pty.spawn', dict(scope, command='/bin/sh'))
                    address = dict(scope, session_id=created['session_id'])
                    await check_revocation(other, frames, address,
                                           lambda: local('projects.member.remove', root_member),
                                           lambda: local('projects.member.add', root_member))
                await web.result('pty.close', {'session_id': legacy})
            # Reconnecting the same owner shares the Gateway's sliding rpc_default
            # window. Let it expire before issuing a fresh ticket or timing events.
            await asyncio.sleep(60)
            ticket = local('gateway.ticket.create', {})['ticket']
            web_frames = []
            async with dual.panel(port, tls, 'pty-reconnect', bootstrap_ticket=ticket, remote_frames=web_frames) as (web, _):
                await web.result('events.subscribe', topics)
                for i, address in enumerate(sessions):
                    assert f'marker-{i}' in str(await web.result('pty.attach', address))
                await web.result('pty.input', dict(sessions[0], data='exit\n'))
                async with asyncio.timeout(8):
                    while local('pty.list', scopes[0])['sessions']:
                        await asyncio.sleep(.05)
                await rejected(web, 'pty.attach', sessions[0])
                for call, frames in [(ipc, desktop_frames), (web.result, web_frames)]:
                    await wait_terminal(call, frames, sessions[0], 'pty.exit')
                    assert (await call('pty.list', scopes[0]))['exited']
                    assert 'exited' not in await call('pty.list', {})
                replacement = local('pty.spawn', dict(scopes[0], command='/bin/sh'))['session_id']
                assert replacement != sessions[0]['session_id']
                assert 'exited' not in await web.result('pty.list', scopes[0])
                await web.result('pty.close', dict(scopes[0], session_id=replacement))

                await check_revocation(web, web_frames, sessions[1],
                                       lambda: local('projects.bind_workspace', {'id': root_project, 'path': None}),
                                       lambda: local('projects.bind_workspace', {'id': root_project, 'path': str(root)}),
                                       desktop=True)
            never = local('worktrees.create', {'project_id': project, 'operation_id': 'pty-never',
                                               'title': 'No terminal'})
            untouched = {'worktree_id': never['id']}
            network(local, False, 'cwd')
        with start_desktop(binary, home, out, name='restart') as (local, _):
            for scope in [*scopes, untouched]:
                assert not local('pty.list', scope)['sessions']
            assert 'exited' not in local('pty.list', scopes[0])  # Replacement cleared the earlier natural exit.
            assert local('pty.list', scopes[1])['exited']
            assert 'exited' not in local('pty.list', untouched)
            assert 'exited' not in local('pty.list', {})
            denied('pty.attach', sessions[1])


async def preview(binary, out, provider=None):
    import ast
    import base64
    from contextlib import ExitStack
    from http.client import HTTPConnection
    from urllib.parse import urlsplit
    import io
    import os
    import shutil
    import socket
    import tomllib
    from PIL import Image
    from baseline import browser
    from types import SimpleNamespace

    def check_service(url, marker):
        origin = urlsplit(url)
        conn = HTTPConnection(origin.hostname, origin.port, timeout=3)
        try:
            conn.request('GET', origin.path)
            response = conn.getresponse()
            assert response.status == 200 and marker in response.read().decode(), url
        finally:
            conn.close()

    chrome = Path('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome') if sys.platform == 'darwin' else Path(shutil.which('chromium') or shutil.which('google-chrome') or 'missing')
    assert chrome.is_file(), 'Chrome or Chromium required'
    if not (binary.parent / 'aleph-providers/browser').is_dir():
        provider = provider or binary.parent / 'aleph-browser-provider'
        if not provider.is_file():
            provider = next(out.glob('**/aleph-browser-provider'), None)
        assert provider and provider.is_file(), 'stage the matching Browser Provider next to the server'
        staged = out / 'preview-server'
        staged.mkdir()
        providers = binary.parent / 'aleph-providers'
        binary = browser.stage(staged, SimpleNamespace(server=binary, provider=provider, require_epochs=False))
        if providers.is_dir():
            shutil.copytree(providers, staged / 'aleph-providers', dirs_exist_ok=True)

    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/项目 preview'
        run('git', 'init', '-q', '-b', 'main', str(root))
        shutil.copyfile(Path(__file__).with_name('preview_fixture.py'), root / 'serve.py')
        run('git', 'add', '.', cwd=root)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=root)
        config = home / 'config.toml'
        text = config.read_text() + f'\n[general.browser.runtime]\nbinary_path = {json.dumps(str(chrome))}\n'
        if 'browser' not in tomllib.loads(text).get('policies', {}):
            text += '\n[policies.browser]\nenabled = true\n'
        else:
            text = text.replace('[policies.browser]\nenabled = false', '[policies.browser]\nenabled = true')
        config.write_text(text)
        with start_desktop(binary, home, out) as (local, _), socket.socket() as external:
            external.bind(('127.0.0.1', 0))
            external.listen()
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            async with AsyncExitStack() as clients:
                web = await paired_owner(clients, local, port, tls, 'preview')

                async def ipc(method, args):
                    return await asyncio.to_thread(local, method, args)

                async def rejected(method, params, *, missing=False):
                    expected = (dict(code=-32009, data='not_found', message='worktree not found') if missing else
                                dict(code=-32031, data='conflict', message='worktree conflict'))
                    reply = await web.call(method, params)
                    assert reply.get('error') == expected, reply

                async def start(call, tree, op, mode, allow=True, *, occupy=False, fail=False):
                    command = dict(executable=sys.executable, argv=['serve.py'] + (['0'] if 'argument' in mode else []),
                                   port=mode, relative_cwd='.', readiness_path='/')
                    if fail:
                        command['argv'] = ['missing-preview-script.py']
                    request = dict(id=tree['id'], operation_id=op, command=command)
                    pending = await call('worktrees.preview.start', request)
                    assert pending['state'] == 'approval_required', pending
                    with ExitStack() as held:
                        if occupy:
                            choices = json.loads(pending['command'])['preview']
                            assert len(choices) == 3
                            for port in {item['port'] for item in choices}:
                                listener = held.enter_context(socket.socket())
                                listener.bind(('127.0.0.1', port))
                                listener.listen()
                        assert (await call('exec.approval.resolve', dict(id=pending['approval_id'], decision='allow-once' if allow else 'deny', idempotency_key=pending['approval_id'])))['ok']
                        async with asyncio.timeout(30):
                            while True:
                                result = await call('worktrees.preview.start', request)
                                if result['state'] != 'approval_required':
                                    return result
                                await asyncio.sleep(.05)

                project = local('projects.create', {'name': 'Preview'})['project']['id']
                local('projects.bind_workspace', {'id': project, 'path': str(root)})
                # A paired local member can decide their own card before any chat message exists.
                account = await web.result('users.create', {'display_name': 'Preview member', 'role': 'member'})
                member = account['user']['user_id']
                local('projects.member.add', {'id': project, 'user_id': member})
                ticket = local('gateway.ticket.create', {'user_id': member})['ticket']
                async with dual.panel(port, tls, 'preview-member', local_frames=[], bootstrap_ticket=ticket) as (guest, hello):
                    assert hello['user_id'] == member
                    fresh = await guest.result('worktrees.create', dict(project_id=project, title='Fresh', operation_id='fresh'))
                    assert fresh['creator_id'] == member
                    assert (await start(guest.result, fresh, 'fresh-deny', {'env': 'PORT'}, False))['state'] == 'denied'
                    fresh_path = Path(fresh['path'])
                    (fresh_path / 'marker.json').write_text(json.dumps(['MEMBER', [80, 80, 80]]))
                    (fresh_path / 'supervise').touch()
                    own = await start(guest.result, fresh, 'fresh-allow', {'env': 'PORT'})
                    assert own['state'] == 'ready' and own['tab'], own
                    assert own['url'] != f"http://127.0.0.1:{own['port']}/"
                    polls = fresh_path / 'poll.log'
                    async with asyncio.timeout(8):
                        while not polls.exists() or len(polls.read_text().splitlines()) < 2:
                            await asyncio.sleep(.02)
                    assert set(polls.read_text().splitlines()) == {'tree=MEMBER'}
                    (fresh_path / 'release').touch()
                    async with asyncio.timeout(5):
                        while not (fresh_path / 'released').exists():
                            await asyncio.sleep(.01)
                    with socket.socket() as replacement:
                        replacement.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                        replacement.bind(('127.0.0.1', own['port']))
                        replacement.listen()
                        replacement.setblocking(False)
                        # Leave the page alone during takeover. TCP handshakes may
                        # establish peer identity, but must never carry page bytes.
                        await asyncio.sleep(1.25)
                        for action in ['reload', 'navigate', 'frame']:
                            command = dict(action=action)
                            if action == 'navigate':
                                command['url'] = own['url'] + 'check'
                            op = dict(action='tab', tab=own['tab']['id'], generation=own['tab']['generation'], command=command)
                            answer = await guest.call('worktrees.preview.viewer', dict(id=fresh['id'], operation=op))
                            assert answer['error']['data'] == 'conflict', answer
                        assert not await guest.result('worktrees.preview.list', dict(worktree_id=fresh['id']))
                        listed = await guest.result('worktrees.preview.viewer', dict(id=fresh['id'], operation=dict(action='list')))
                        assert not listed['tabs'], listed
                        while True:
                            try:
                                peer, _ = replacement.accept()
                            except BlockingIOError:
                                break
                            with peer:
                                peer.setblocking(False)
                                async with asyncio.timeout(2):
                                    assert await asyncio.get_running_loop().sock_recv(peer, 1) == b''
                        with socket.create_connection(replacement.getsockname(), timeout=1):
                            pass
                colours = [[220, 30, 30], [30, 220, 30], [30, 30, 220], [230, 220, 20], [210, 30, 210]]
                trees, services = [], []
                for i, colour in enumerate(colours):
                    call = ipc if i % 2 else web.result
                    tree = await call('worktrees.create', dict(project_id=project, title=f'Preview {i}', operation_id=f'create-{i}'))
                    trees.append(tree)
                    path = Path(tree['path'])
                    (path / 'marker.json').write_text(json.dumps([f'TREE{i}', colour]))
                    if not i:
                        denied = await start(ipc, tree, 'deny', {'env': 'PORT'}, False)
                        assert denied['state'] == 'denied' and not (path / 'process.json').exists()
                        conflict = await start(web.result, tree, 'busy', {'fixed': external.getsockname()[1]})
                        assert conflict['reason'] == 'port_conflict' and conflict['attempts'] == 1
                        for index, mode in enumerate([{'env': 'PORT'}, {'argument': 1}]):
                            conflict = await start(ipc, tree, f'dynamic-{index}', mode, occupy=True)
                            assert conflict['reason'] == 'port_conflict' and conflict['attempts'] == 3
                        failed = await start(web.result, tree, 'failed', {'env': 'PORT'}, fail=True)
                        assert failed['reason'] == 'exited' and failed['attempts'] == 1
                        assert not (path / 'process.json').exists()
                        with socket.create_connection(external.getsockname(), timeout=1):
                            pass
                    result = await start(call, tree, f'start-{i}', {'argument': 1} if i % 2 else {'env': 'PORT'})
                    assert result['state'] == 'ready' and result.get('tab'), result
                    pid, cwd, bound = json.loads((path / 'process.json').read_text())
                    assert cwd == str(path) and bound == result['port']
                    os.kill(pid, 0)
                    services.append((result, pid))
                assert len({s['port'] for s, _ in services}) == 5
                # Close idle WSS during the shared 100-RPC window, as in the PTY case.
                await clients.aclose()
                await asyncio.sleep(60)
                web = await paired_owner(clients, local, port, tls, 'preview-reconnect')
                for i, (result, pid) in enumerate(services):
                    tab = result['tab']
                    frame = dict(action='tab', tab=tab['id'], generation=tab['generation'], command=dict(action='frame'))
                    params = dict(id=trees[i]['id'], operation=frame)
                    async def verify_frame(call):
                        async with asyncio.timeout(15):
                            while True:
                                reply = await call('worktrees.preview.viewer', params)
                                jpeg = base64.b64decode(''.join(reply['frame']['jpeg_base64_chunks']))
                                image = Image.open(io.BytesIO(jpeg)).convert('RGB')
                                pixel = image.getpixel((image.width // 2, image.height // 2))
                                if all(abs(a-b) < 8 for a, b in zip(pixel, colours[i])):
                                    return pixel
                                await asyncio.sleep(.3)
                    pixel, _ = await asyncio.gather(verify_frame(web.result), verify_frame(ipc))
                    path = Path(trees[i]['path'])
                    assert not (path / 'incoming.log').exists(), 'another tree supplied the first cookie'
                    # A permitted page cannot use its grant to fetch another preview.
                    other = services[i-1][0]
                    ports = dict(service=other['port'], proxy=urlsplit(other['url']).port)
                    assert ports['proxy'] and ports['service'] != ports['proxy']
                    (path / 'probe-ports.json').write_text(json.dumps(ports))
                    # Recheck after all five origins have written their cookie.
                    check = await ipc('worktrees.preview.viewer', dict(id=trees[i]['id'], operation={
                        **frame, 'command': dict(action='navigate', url=result['url'] + 'check')}))
                    assert check['tab']['id'] == tab['id'] and not check['tab']['warning']
                    result['tab'] = check['tab']
                    await rejected('worktrees.preview.viewer', params)
                    assert len((path / 'cookies.log').read_text().splitlines()) >= 2
                    assert set((path / 'cookies.log').read_text().splitlines()) == {f'tree=TREE{i}'}
                    frame['generation'] = check['tab']['generation']
                    assert (await web.result('worktrees.preview.viewer', params))['type'] == 'frame'
                    await rejected('worktrees.preview.viewer', dict(params, id=trees[i-1]['id']))
                    await rejected('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=dict(action='open', url=result['url'])))
                    await rejected('worktrees.preview.viewer', dict(id=trees[i]['id'], operation={
                        **frame, 'command': dict(action='navigate', url=services[i-1][0]['url'])}))
                    print('preview', i, 'frame', pixel, 'port', result['port'], 'pid', pid, 'cookie verified')
                async with asyncio.timeout(8):
                    while not all((Path(t['path']) / 'probed.log').exists() for t in trees):
                        await asyncio.sleep(.05)
                for t in trees:
                    for kind in ('service', 'proxy'):
                        hit = Path(t['path']) / f'foreign-{kind}.log'
                        assert not hit.exists(), hit
                for i, (result, pid) in enumerate(services):
                    request = dict(id=trees[i]['id'], operation_id=f'stop-{i}', process_id=result['process_id'])
                    await rejected('worktrees.preview.stop', dict(request, id=trees[i-1]['id']), missing=True)
                    if i == 1:
                        tab = result['tab']
                        close = dict(action='tab', tab=tab['id'], generation=tab['generation'], command=dict(action='close'))
                        assert (await ipc('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=close)))['type'] == 'closed'
                        service, = await web.result('worktrees.preview.list', dict(worktree_id=trees[i]['id']))
                        assert not service.get('tab') and service['url'] == result['url']
                        check_service(service['url'], f'TREE{i}')
                    if i == len(services) - 1:
                        # Use the paired owner's Gateway admin route for the live policy change.
                        applied = await web.result('config.patch', dict(
                            path='policies.browser', patch=dict(enabled=False),
                            idempotency_key='disable-active-preview-provider'))
                        assert applied['success'] and 'policies.browser' in applied['live_applied'], applied
                    if not i:
                        tab = result['tab']
                        reload = dict(action='tab', tab=tab['id'], generation=tab['generation'], command=dict(action='reload'))
                        advanced, stopped = await asyncio.gather(
                            web.call('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=reload)),
                            ipc('worktrees.preview.stop', request))
                        assert stopped['stopped'] and (advanced.get('result', {}).get('tab') or advanced['error']['data'] == 'conflict')
                        listed = await web.result('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=dict(action='list')))
                        assert not listed['tabs'], listed
                    else:
                        assert (await (ipc if i % 2 else web.result)('worktrees.preview.stop', request))['stopped']
                    assert (await (web.result if i % 2 else ipc)('worktrees.preview.stop', request))['stopped']
                    tab = result['tab']
                    old = dict(action='tab', tab=tab['id'], generation=tab['generation'], command=dict(action='frame'))
                    if i == len(services) - 1:
                        reply = await web.call('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=old))
                        assert reply['error']['data'] == 'isolation_unavailable', reply
                        async with asyncio.timeout(5):
                            while True:
                                with socket.socket() as released:
                                    released.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                                    try:
                                        released.bind(('127.0.0.1', urlsplit(result['url']).port))
                                        released.listen()
                                        break
                                    except OSError:
                                        await asyncio.sleep(.05)
                    else:
                        await rejected('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=old))
                    if i == 1:
                        tree_path = Path(trees[i]['path'])
                        landed = tree_path / 'unexpected.log'
                        assert not landed.exists(), landed
                        (tree_path / 'redirect').touch()
                        redirected = await start(ipc, trees[i], 'redirect', {'env': 'PORT'})
                        assert redirected['state'] == 'ready' and not redirected.get('tab'), redirected
                        assert redirected['warning'] == 'Automatic navigation unconfirmed. Check the address manually.', redirected
                        async with asyncio.timeout(8):
                            while not landed.exists():
                                await asyncio.sleep(.05)
                        listed = await web.result('worktrees.preview.viewer', dict(id=trees[i]['id'], operation=dict(action='list')))
                        assert not listed['tabs'], listed
                        check_service(redirected['url'], f'TREE{i}')
                        assert (await ipc('worktrees.preview.stop', dict(id=trees[i]['id'], operation_id='stop-redirect',
                                                                       process_id=redirected['process_id'])))['stopped']
                    try:
                        os.kill(pid, 0)
                    except ProcessLookupError:
                        pass
                    else:
                        raise AssertionError('managed process still running')
                with socket.create_connection(external.getsockname(), timeout=1):
                    pass
                network(local, False, 'cwd')
        # Restart from the policy persisted by config.patch.
        assert tomllib.loads(config.read_text())['policies']['browser']['enabled'] is False
        with start_desktop(binary, home, out, name='no-provider') as (local, _):
            try:
                local('worktrees.preview.viewer', dict(id=trees[0]['id'], operation=dict(action='open', url='http://127.0.0.1/')))
            except RuntimeError as error:
                expected = dict(code=-32603, data='isolation_unavailable', message='browser isolation unavailable')
                prefix = 'worktrees.preview.viewer failed: '
                assert str(error).startswith(prefix) and ast.literal_eval(str(error)[len(prefix):]) == expected, error
            else:
                raise AssertionError('disabled Provider must never open a shared browser')


async def lifecycle(binary, out):
    def mutation(tree, op, **fields):
        return dict(id=tree['id'], revision=tree['revision'], operation_id=op, **fields)

    def commit(directory, text):
        (directory / 'file').write_text(text)
        run('git', 'add', 'file', cwd=directory)
        run('git', 'commit', '-qm', text, cwd=directory)
        return run('git', 'rev-parse', 'HEAD', cwd=directory)

    def rejected(local, method, params, expected):
        import ast
        try:
            local(method, params)
        except RuntimeError as error:
            prefix = f'{method} failed: '
            assert str(error).startswith(prefix), error
            assert ast.literal_eval(str(error)[len(prefix):])['data'] == expected, error
        else:
            raise AssertionError(f'{method} unexpectedly succeeded')

    async with dual.profile(out, dual.Provider(out)) as (home, port):
        root = home.parent / 'workspaces/lifecycle 项目'
        run('git', 'init', '-q', '-b', 'main', str(root))
        run('git', 'config', 'user.email', 'qa@example.invalid', cwd=root)
        run('git', 'config', 'user.name', 'QA', cwd=root)
        initial = commit(root, 'fixture')
        with (home / 'config.toml').open('a') as config:
            config.write('\n[policies.terminal]\nenabled = true\n')
        with start_desktop(binary, home, out) as (local, _):
            network(local, True, 'cwd')
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            ticket = local('gateway.ticket.create', {})['ticket']
            async with dual.panel(port, tls, 'manager', bootstrap_ticket=ticket, remote_frames=[]) as (web, _):
                project = local('projects.create', {'name': 'Lifecycle'})['project']['id']
                local('projects.bind_workspace', {'id': project, 'path': str(root)})
                scope = {'project_id': project}
                tree = local('worktrees.create', dict(scope, title='First', operation_id='first'))
                path = Path(tree['path'])
                assert path.parent == root / '.worktrees'
                head = commit(path, 'first')
                key = {'worktree_id': tree['id']}
                shell = local('pty.spawn', dict(key, command='/bin/sh'))['session_id']
                proposed = local('worktrees.merge', mutation(tree, 'first-proposal'))
                assert proposed['source_commit'] == head and proposed['target_commit'] == initial
                assert proposed['target_branch'] == 'refs/heads/main' and 'file' in proposed['changes']
                assert run('git', 'rev-parse', 'HEAD', cwd=root) == initial
                confirm = mutation(tree, 'first-confirm', ticket=proposed['ticket'])
                result = await web.result('worktrees.merge', confirm)
                assert result['state'] == 'ready' and local('worktrees.merge', confirm) == result
                assert run('git', 'rev-parse', 'HEAD', cwd=root) == head and path.exists()
                assert shell not in str(local('pty.list', key)['sessions'])
                archived = await web.result('worktrees.archive', mutation(result, 'archive'))
                assert archived['state'] == 'archived' and path.exists()
                restored = local('worktrees.restore', mutation(archived, 'restore'))
                assert restored['state'] == 'ready' and (await web.result('worktrees.get', key))['resources'] == tree['resources']
                archived = local('worktrees.archive', mutation(restored, 'archive-again'))
                removal = await web.result('worktrees.remove', mutation(archived, 'remove-first'))
                ignored = path / 'only-copy'
                with (root / '.git/info/exclude').open('a') as exclude:
                    exclude.write('\nonly-copy\n')
                ignored.write_text('keep')
                rejected(local, 'worktrees.remove', mutation(archived, 'unsafe', ticket=removal['ticket']), 'conflict')
                assert ignored.read_text() == 'keep'
                failed = await web.result('worktrees.get', key)
                assert failed['state'] == 'needs_attention' and 'only-copy' in failed['diagnostic']
                failures = (await web.result('worktrees.reviews', scope))['failures']
                assert failures[0]['ticket'] == removal['ticket'] and 'ignored' in failures[0]['reason']
                assert 'only-copy' not in str(failures)
                ignored.unlink()
                archived = local('worktrees.reconcile', key)
                assert archived['state'] == 'archived'
                removal = await web.result('worktrees.remove', mutation(archived, 'review-again'))
                remove = mutation(archived, 'remove-clean', ticket=removal['ticket'])
                removed, replay = await asyncio.gather(
                    asyncio.to_thread(local, 'worktrees.remove', remove),
                    web.result('worktrees.remove', remove))
                assert removed['state'] == 'removed' and not path.exists()
                assert replay == removed
                assert local('worktrees.get', key)['resources'] == tree['resources']
                assert run('git', 'rev-parse', tree['branch'], cwd=root) == head

                member = (await web.result('users.create', {'display_name': 'Developer', 'role': 'member'}))['user']['user_id']
                roster = {'id': project, 'user_id': member}
                local('projects.member.add', roster)
                ticket = local('gateway.ticket.create', {'user_id': member})['ticket']
                # Loopback grants directory selection to the ordinary project member.
                async with dual.panel(port, tls, 'developer', local_frames=[], bootstrap_ticket=ticket) as (guest, _):
                    other = await guest.result('worktrees.create', dict(scope, title='Other', operation_id='other'))
                    private = {'worktree_id': other['id']}
                    checkout = Path(other['path'])
                    assert checkout.parent == root / '.worktrees'
                    (checkout / 'binary').write_bytes(b'\0binary')
                    (checkout / 'invalid').write_bytes(b'invalid:\xff\n')
                    large_line = 'x' * 1_100_000
                    (checkout / 'large').write_bytes(large_line.encode() + b'\nend-marker\n')
                    run('git', 'add', 'binary', 'invalid', 'large', cwd=checkout)
                    second = commit(checkout, 'second')
                    proposal = await guest.result('worktrees.merge', mutation(other, 'proposal'))
                    pending = local('worktrees.reviews', scope)
                    assert pending['pending'] == [proposal] and 'resources' not in str(pending)
                    detail = dict(scope, ticket=proposal['ticket'])
                    query, chunks = detail, []
                    while True:
                        page = await web.result('worktrees.reviews', query)
                        assert page == local('worktrees.reviews', query)
                        assert page['binary'] and page['lossy'] and not page['truncated']
                        chunks.append(page['patch'])
                        if 'next_cursor' not in page:
                            break
                        query = dict(detail, cursor=page['next_cursor'])
                    patch = ''.join(chunks)
                    assert len(chunks) > 1 and '+second' in patch
                    assert f'+{large_line}\n+end-marker\n' in patch
                    assert 'invalid:\ufffd' in patch
                    assert 'error' in await guest.call('worktrees.reviews', detail)
                    assert 'error' in await guest.call('worktrees.reviews', scope)
                    assert 'error' in await web.call('worktrees.get', private)
                    accept = mutation(other, 'accept', ticket=proposal['ticket'])
                    assert 'error' in await guest.call('worktrees.merge', accept)
                    merged = local('worktrees.merge', accept)
                    assert 'error' in await web.call('worktrees.reviews', detail)
                    assert merged['state'] == 'ready' and 'resources' not in merged
                    assert run('git', 'rev-parse', 'HEAD', cwd=root) == second
                    commit(checkout, 'revoked')
                    proposal = await guest.result('worktrees.merge', mutation(merged, 'before-revoke'))
                    local('projects.member.remove', roster)
                    assert 'error' in await guest.call('worktrees.archive', mutation(merged, 'after-revoke'))
                    rejected(local, 'worktrees.merge', mutation(merged, 'stale', ticket=proposal['ticket']), 'forbidden')
                    assert run('git', 'rev-parse', 'HEAD', cwd=root) == second and checkout.exists()
                    queue = await web.result('worktrees.reviews', scope)
                    assert queue['pending'] == [] and queue['departed'] == [merged]
                    archived = local('worktrees.archive', mutation(merged, 'departed'))
                    removal = local('worktrees.remove', mutation(archived, 'cleanup'))
                    result = await web.result('worktrees.remove', mutation(archived, 'confirm-cleanup', ticket=removal['ticket']))
                    assert result['state'] == 'removed' and not checkout.exists()
            network(local, False, 'cwd')
        with start_desktop(binary, home, out, name='restart') as (local, _):
            assert local('worktrees.remove', remove) == removed
            assert local('worktrees.get', key)['resources'] == tree['resources']
            assert run('git', 'rev-parse', 'HEAD', cwd=root) == second


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--case', required=True, choices=['create', 'runs', 'pty', 'changes', 'preview', 'lifecycle'])
    parser.add_argument('--server', type=Path, help='Use a preinstalled server with its providers')
    args = parser.parse_args()
    if not __debug__:
        parser.error('Assertions must be enabled')
    if sys.platform == 'darwin':
        tempfile.tempdir = '/private/tmp'
    with tempfile.TemporaryDirectory() as scratch:
        out = Path(scratch).resolve()
        binary, provider = (args.server, None) if args.server else build(ROOT, out, {}, with_subagents=args.case == 'runs')
        if args.case == 'preview':
            asyncio.run(preview(binary.resolve(), out, provider))
        else:
            asyncio.run({'create': create, 'runs': runs, 'pty': pty, 'changes': review_changes, 'lifecycle': lifecycle}[args.case](binary.resolve(), out))
    print(f'worktrees dual {args.case} passed')
