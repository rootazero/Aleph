"""Loopback model endpoint, scripted MCP service and local receipt process."""

import asyncio
import hashlib
import io
import json
import sys
import time
from contextlib import suppress
from pathlib import Path

from baseline_evidence import MESSAGE, check, pr_arguments
from baseline_fixture import answer, anthropic, request_role


LOGS = ('model', 'phases', 'clock', 'service', 'core', 'sink')
ROLES = ('planner', 'mode', 'title', 'decision', 'unknown', 'retry')


def append(root, name, **row):
    with (root / f'{name}.jsonl').open('a') as stream:
        stream.write(json.dumps(dict(ns=time.monotonic_ns(), **row)) + '\n')


class Ledger:
    def __init__(self, root: Path, instance: str, phases: dict, *, respond=None, message=MESSAGE):
        self.root = root
        self.instance = instance
        self.phases = dict(phases)
        self.respond = respond
        self.message = message
        self.roles = dict.fromkeys(ROLES, 0)
        self.seen = set()
        self.connections = self.wire = self.parsed = self.ticks = 0
        self.active = set()
        self.idle = asyncio.Event()
        self.idle.set()
        for name in LOGS:
            (root / f'{name}.jsonl').touch(exist_ok=False)
        self.start = time.monotonic_ns()

    @property
    def phase(self):
        return next(iter(self.phases), 'closed')

    async def advance(self, completed: asyncio.Event, auxiliary: asyncio.Event):
        from drive import digest

        async with asyncio.timeout(45):
            await completed.wait()
            await auxiliary.wait()
            ready = time.monotonic_ns()
            while not self.idle.is_set():
                await self.idle.wait()
        phase = self.phase
        append(self.root, 'phases', phase=phase, start=self.start, ready=ready,
               expected=self.phases.pop(phase), connections=self.connections, wire=self.wire,
               parsed=self.parsed, roles=self.roles)
        self.start = time.monotonic_ns()
        if not self.phases:
            files = {name: digest(self.root / f'{name}.jsonl') for name in LOGS}
            with (self.root / 'seal.json').open('x') as stream:
                json.dump(dict(instance=self.instance, files=files), stream)

    def tick(self, now: int, snapshot: dict, *, read=True, receive=False, manual=0,
             service='reply', sink='accepted', delay_ms=0):
        self.ticks += 1
        append(self.root, 'clock', tick=self.ticks, now=now, snapshot=snapshot, phase=self.phase,
               read=read, receive=receive, manual=manual, service=service, sink=sink, delay_ms=delay_ms)
        temp = self.root / 'clock.next'
        temp.write_text(str(now))
        temp.replace(self.root / 'clock')

    def record(self, view: dict, *, manual=()):
        append(self.root, 'core', tick=self.ticks, view=view, manual=manual)


async def capture(reader, writer, ledger):
    ledger.connections += 1
    connection = ledger.connections
    ledger.active.add(connection)
    ledger.idle.clear()

    def log(event, **fields):
        append(ledger.root, 'model', event=event, connection=connection, phase=ledger.phase, **fields)

    log('open')
    try:
        async with asyncio.timeout(40):
            first = True
            # Drain pipelined requests even though the fixture only serves one response.
            while initial := await reader.read(1):
                ledger.wire += 1
                seq = ledger.wire
                log('request', seq=seq)
                headers = initial + await reader.readuntil(b'\r\n\r\n')
                request, *lines = headers.split(b'\r\n')
                method, target, version = request.split()
                check(method == b'POST' and target.startswith(b'/') and version in (b'HTTP/1.0', b'HTTP/1.1'),
                      'invalid request line')
                lines = [line.lower() for line in lines if line]
                size, = [int(line.partition(b':')[2]) for line in lines if line.startswith(b'content-length:')]
                check(0 <= size <= 16 * 1024 * 1024 and not any(
                    line.startswith(b'transfer-encoding:') for line in lines), 'bad HTTP framing')
                raw = await reader.readexactly(size)
                body = json.loads(raw)
                ledger.parsed += 1
                role = request_role(body, ledger.message) if isinstance(body, dict) else 'unknown'
                fingerprint = hashlib.sha256(raw).hexdigest()
                ledger.roles[role] += 1
                ledger.roles['retry'] += int(fingerprint in ledger.seen)
                ledger.seen.add(fingerprint)
                log('parsed', seq=seq, role=role, fingerprint=fingerprint)
                if first:
                    block = await ledger.respond(body) if ledger.respond else None
                    mime, data = anthropic(body, block)
                    writer.write(f'HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {len(data)}\r\n'
                                 'Connection: close\r\n\r\n'.encode() + data)
                    await writer.drain()
                    writer.write_eof()
                    first = False
                log('end', seq=seq)
    except Exception as exc:
        log('error', reason=type(exc).__name__)
    finally:
        writer.close()
        with suppress(ConnectionError):
            await writer.wait_closed()
        log('close')
        ledger.active.remove(connection)
        if not ledger.active:
            ledger.idle.set()


def script(root):
    lines = (root / 'clock.jsonl').read_text().splitlines()
    return json.loads(lines[-1]) if lines else None


def serve_service(root):
    for line in sys.stdin:
        request = json.loads(line)
        method = request['method']
        if method == 'tools/call':
            current = script(root)
            if current is None:
                append(root, 'service', method=method, params=request.get('params'), tick=0)
                return
            params = request['params']
            mode = current['service']
            if params['name'] == 'pr_checks' and pr_arguments(params['arguments']) and mode != 'error':
                result = {'content': [{'type': 'text', 'text': json.dumps(current['snapshot'])}]}
            else:
                result = {'isError': True, 'content': [{'type': 'text', 'text': 'denied'}]}
            append(root, 'service', method=method, params=params, tick=current['tick'],
                   result=None if mode == 'disconnect' else result)
            if mode == 'disconnect':
                return
            if mode == 'delay':
                time.sleep(current['delay_ms'] / 1000)
            response = {'jsonrpc': '2.0', 'id': request['id'], 'result': result}
        else:
            append(root, 'service', method=method)
            response = answer(request, io.StringIO())
            if method == 'tools/list':
                tools = response['result']['tools']
                response['result']['tools'] = [t for t in tools if t['name'] == 'pr_checks']
        if response is not None:
            print(json.dumps(response), flush=True)


def serve_sink():
    root = Path.cwd()
    for line in sys.stdin:
        request = json.loads(line)
        current = script(root)
        append(root, 'sink', tick=current['tick'] if current else 0, request=request)
        if not current or current['sink'] == 'disconnect':
            return
        mode = current['sink']
        time.sleep(current['delay_ms'] / 1000)
        reply = {key: request[key] for key in ('delegation_id', 'attempt_id', 'instance', 'location')}
        if mode == 'mismatch':
            reply['attempt_id'] += '-stale'
        reply['result'] = 'rejected' if mode == 'rejected' else 'accepted'
        for _ in range(2 if mode == 'duplicate' else 1):
            append(root, 'sink', tick=current['tick'], reply=reply)
            print(json.dumps(reply), flush=True)


if __name__ == '__main__':
    if sys.argv[1] == 'service':
        serve_service(Path(sys.argv[2]) if len(sys.argv) > 2 else Path.cwd())
    elif sys.argv[1] == 'sink':
        serve_sink()
    else:
        raise SystemExit('expected service or sink')
