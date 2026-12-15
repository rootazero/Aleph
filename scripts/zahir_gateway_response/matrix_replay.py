"""Replay the stock service matrix without starting a server or writing a config."""
import asyncio
from collections import Counter
from contextlib import redirect_stdout
import gzip
from hashlib import sha256
import io
from pathlib import Path
import sys

from live import Gateway, encode, inventory, matrix
from records import parse, require


def ordered(stream, pid):
    pending, ends, expected = {}, {}, 10000
    for line in stream:
        row = parse(line)
        k = parse(row['request'])['id']
        raw = row['raw'].encode()
        require(type(k) is int and expected <= k < expected+5 and k not in pending, 'gap or duplicate')
        require(row['pid'] == pid and row['length'] == len(raw) and
                row['sha'] == sha256(raw).hexdigest(), 'identity or frame')
        pending[k] = row
        while expected in pending:
            item = pending.pop(expected)
            client = item['client']
            require(ends.get(client, 0) <= item['start'] <= item['end'], 'connection clock')
            ends[client] = item['end']
            yield item
            expected += 1
    require(not pending, 'gap')


class Replay(Gateway):
    def __init__(self, stream, pid):
        super().__init__(None, None, pid)
        self.frames = ordered(stream, pid)
        self.methods = Counter()
        self.length = 0

    async def call(self, client, method, params, error=False):
        k = next(self.ids)
        row = next(self.frames, None)
        require(row is not None, 'missing request')
        require((client,self.tag,self.index) == (row['client'],row['tag'],row['index']), 'plan')
        require(row['request'] == encode(dict(id=k,jsonrpc='2.0',method=method,params=params)), 'request')
        obj = parse(row['raw'])
        require(obj['id'] == k and type(obj['id']) is int and obj['jsonrpc'] == '2.0', 'response')
        require(('error' in obj) == error and ('result' in obj) != error, 'outcome')
        if self.tag == 'adjacent' and error:
            code = -32601 if method == 'z8.missing' else -32008
            require(obj['error']['code'] == code, 'adjacent error')
        self.methods[method] += 1
        self.length += row['length']
        return obj


class Durable:
    def __init__(self, observations):
        self.rows = iter(observations.splitlines())

    def read_text(self):
        row = next(self.rows)
        if row.endswith(' ok'):
            row = next(self.rows)
        return ''.join(f'[search.backends.{k}]\nmin_request_interval_ms={v}\n'
                       for k,v in parse(row)['actual'].items())


def joint_receipts(records, pid):
    lines = records.splitlines(keepends=True)
    require(lines[0].strip() == f'joint {pid}' and lines[3].strip() == '0 ok', 'joint process')
    return ''.join(lines[1:4])


async def replay_joint(root):
    folder = root/'qa/combined9'
    pid = parse((folder/'report.json').read_bytes())['pid']
    rows = joint_receipts((root/'combined9.out').read_text(), pid)
    with gzip.open(folder/'search.gz','rt') as stream:
        g = Replay(stream,pid)
        await inventory(g,0,1000,1)
        with redirect_stdout(io.StringIO()) as out:
            await matrix(g,1,Durable(rows))
        require(out.getvalue()==rows, 'joint receipts')
        g.tag = 'team'
        response = await g.call(0,'sessions.directory',dict(session_key='invalid', action='inspect'),True)
        require(response['error']==dict(code=-32602,message='Invalid session key'), 'directory')
        require(next(g.frames,None) is None, 'joint extra frames')
        return dict(pid=pid,cursor=g.cursor,calls=g.methods,bytes=g.length)


async def replay(root, binary):
    result = {}
    for size,count in [(0,0),(1,0),(100,0),(1000,0),(1000,1),(1000,16),(1000,128)]:
        key = f'{size}-{count}'
        directory = root/'matrixA'/key if size else root/'empty35'
        identity = parse((directory/'identity.json').read_text())
        pid = identity['pid']
        require((size,count,35,binary) == tuple(identity[k] for k in ('size','count','rounds','binary')), 'group')
        require(f' pid={pid} ' in (directory/'server.log').read_text(errors='replace').splitlines()[0], 'boot')
        require((directory/'server-exit').read_text() == '0', 'server exit')
        with gzip.open(directory/'frames.jsonl.gz','rt') as stream:
            g = Replay(stream, pid)
            await inventory(g,count,size,35)
            if key == '1000-0':
                rows = directory.with_suffix('.out').read_text()
                with redirect_stdout(io.StringIO()) as out:
                    await matrix(g,35,Durable(rows))
                require(out.getvalue() == rows, 'commit observations')
            require(next(g.frames,None) is None, 'extra frames')
            result[key] = dict(pid=pid, cursor=g.cursor, calls=g.methods, bytes=g.length)
    return result


if __name__ == '__main__':
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]/'qa/channels'))
    if sys.argv[1]=='--joint':
        print(encode(asyncio.run(replay_joint(Path(sys.argv[2])))))
    else:
        print(encode(asyncio.run(replay(Path(sys.argv[1]),sys.argv[2]))))
