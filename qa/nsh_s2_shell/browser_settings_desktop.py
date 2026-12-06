#!/usr/bin/env python3
"""Exercise Browser settings through the real NSH Desktop shell and Gateway."""

import argparse
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import time
import tomllib

from desktop_ipc import desktop_rpc
from plugin_settings_desktop import observe_ipc, prefs
from run import Desktop, Gateway, fixture_port, require, sha256, write_config


TIMEOUT = 'Navigation timeout'


def until(check, description):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.025)
    raise AssertionError(description)


def exercise(args, pid, calls, gateway):
    def ax(operation, *values):
        return subprocess.run([str(args.ax), operation, str(pid), *values], check=True,
                              capture_output=True, text=True, timeout=10).stdout

    def rows():
        return json.loads(ax('list'))

    def has(label):
        return any(label in row['labels'] for row in rows())

    def press(label):
        def press_when_actionable():
            try:
                ax('press', label)
            except subprocess.CalledProcessError as error:
                if f'No actionable accessibility element labeled {label}' in error.stderr:
                    return False
                raise RuntimeError(error.stderr.strip()) from error
            return True

        try:
            until(press_when_actionable, f'Could not press {label!r} in the AX tree')
        except AssertionError:
            (args.out / 'accessibility-failure.json').write_text(json.dumps(rows(), ensure_ascii=False, indent=2))
            raise

    def ready(offset):
        if args.baseline:
            press('Load browser settings')
        until(lambda: has(TIMEOUT), 'Browser timeout field never appeared')
        until(lambda: any(row['method'] == 'runtimes.list' and 'result' in row.get('reply', {})
                          for row in calls[offset:]), 'No runtime inventory reply')
        reads = [row for row in calls[offset:] if row['method'] == 'browser_config.get']
        require(len(reads) == 1, f'Expected a single read, received {reads}')
        return reads[0]['reply']['result']

    def updates():
        return [row for row in calls if row['method'] == 'browser_config.update']

    def submit_field():
        if args.baseline:
            press('Save browser settings')
        else:
            prefs.system_events(pid, 'key code 48')

    def save(value):
        offset = len(updates())
        ax('replace-text', TIMEOUT, str(value))
        start = time.perf_counter()
        submit_field()
        row = until(lambda: next((row for row in updates()[offset:] if 'reply_time' in row), None),
                    'No reply to the edited timeout')
        reply = row['reply'].get('result', {})
        require(reply.get('success') and reply['provider']['persisted'], row['reply'])
        impact = reply['reload_impact']['kind']
        require(impact in ('live', 'restart'), row['reply'])
        require(len(updates()) == offset + 1, 'A single edit emitted multiple writes')
        params = row['params']
        if args.baseline:
            require(params['nav_timeout_secs'] == value, params)
        else:
            key = params.get('idempotency_key', '')
            require(re.fullmatch(r'[0-9a-f-]{36}', key), params)
            require(all(previous['params'].get('idempotency_key') != key for previous in updates()[:offset]),
                    'Separate edits reused an idempotency key')
            require({name: field for name, field in params.items() if name != 'idempotency_key'}
                    == {'patch': {'nav_timeout_secs': value}}, params)
        return {'ms': (row['reply_time'] - start) * 1000,
                'rpcMs': (row['reply_time'] - row['sent_time']) * 1000,
                'payloadBytes': len(json.dumps(params, separators=(',', ':')).encode()),
                'rpc': 1, 'reloadImpact': impact}

    def route(section):
        press(f'Settings page: {section}')

    prefs.system_events(pid, f'key code {prefs.KEY_COMMA} using command down')
    route('Browser')
    before = ready(0)
    require(not updates(), 'Loading the form triggered a write')
    ax('replace-text', TIMEOUT, '0')
    submit_field()
    with desktop_rpc(gateway.endpoint) as call:
        require(call('browser_config.get', {}) == before, 'An invalid timeout changed the configuration')
    require(not updates(), 'The invalid edit emitted a write')

    timings = []
    for sample in range(args.samples):
        route('General')
        until(lambda: not has(TIMEOUT), 'Browser form did not leave the tree')
        offset = len(calls)
        start = time.perf_counter()
        route('Browser')
        ready(offset)
        load = {'ms': (time.perf_counter() - start) * 1000,
                'rpc': [row['method'] for row in calls[offset:]]}
        timings.append({'load': load, 'write': save(44 + sample % 2)})

    last_write = save(43)
    route('General')
    until(lambda: not has(TIMEOUT), 'Browser form did not leave the tree before reopening')
    offset = len(calls)
    route('Browser')
    require(ready(offset) == {**before, 'nav_timeout_secs': 43}, 'Readback changed unrelated settings')
    with desktop_rpc(gateway.endpoint) as call:
        require(call('browser_config.get', {}) == {**before, 'nav_timeout_secs': 43}, 'Core readback differed')
    require(len(updates()) == len(timings) + 1, 'Unexpected update outside the valid edits')
    (args.out / 'accessibility.json').write_text(json.dumps(rows(), ensure_ascii=False, indent=2))
    return {'timings': timings, 'lastWrite': last_write, 'navigationTimeout': 43,
            'invalidRejected': True, 'reloadImpact': last_write['reloadImpact'], 'policyPreserved': True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ('server', 'shell', 'web', 'ax', 'winlist', 'out'):
        parser.add_argument(f'--{option}', required=True, type=lambda value: Path(value).resolve())
    parser.add_argument('--baseline', action='store_true')
    parser.add_argument('--samples', type=int, choices=range(31), metavar='0..30', default=0)
    args = parser.parse_args()
    args.out.mkdir(mode=0o700, parents=True)
    report = {'baseline': args.baseline, 'server_sha256': sha256(args.server), 'shell_sha256': sha256(args.shell)}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-bqa-', dir='/tmp') as temporary:
            root = Path(temporary)
            home = root / 'home'
            aleph = home / '.aleph'
            aleph.mkdir(mode=0o700, parents=True)
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': 'localhost,127.0.0.1'}
            port = fixture_port()
            write_config(aleph, port, args.web)
            config = aleph / 'config.toml'
            config.write_text(config.read_text() + '\n[general]\nlanguage = "en"\n')
            with (args.out / 'gateway.log').open('w') as log:
                gateway = Gateway(args.server, root, env, port, log)
                try:
                    gateway.start('core.sock')
                    desktop = Desktop(args.shell, args.winlist, root, env, args.out)
                    calls = []
                    inspect = root / 'inspect.sock'
                    with observe_ipc(inspect, gateway.endpoint, [], [],
                                     prefixes=('browser_config.', 'runtimes.list'), calls=calls):
                        report['window'] = desktop.run('browser', {
                            'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled',
                            'ALEPH_SHELL_PANEL_IPC': str(inspect),
                        }, 0, lambda pid: report.update(result=exercise(args, pid, calls, gateway)))
                    with config.open('rb') as saved:
                        engine = tomllib.load(saved)['general']['browser']['playwright_cli']
                        require(engine['nav_timeout_secs'] == 43, 'The edit did not reach disk')
                finally:
                    if gateway.child is not None:
                        report['gateway_exit'] = gateway.stop()
                require(report['gateway_exit'] == 0, 'Gateway failed to stop cleanly')
    finally:
        (args.out / 'desktop.json').write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')


if __name__ == '__main__':
    main()
