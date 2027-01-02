"""Cross archived hosts and Cores, then exercise explicit protocol grants separately."""
import ast
from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import sys
import time
from uuid import uuid4

import adaptive
from model_usage_gateway import Refused, paired_web_rpc, paired_web_session
from nsh_s2_shell import run as shell
from production_clients import CATALOG, build_client, check_apps, check_catalog, verify_clients
from workbench_dual import require_closed, require_live_peers, toggle, verify_withdrawal

IPC, WEB = 'desktop_ipc', 'gateway:network'
BASE = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1']
SESSION = adaptive.SHEET['session']


def create(key, body, instance):
    return dict(document=dict(key=key, revision='0', body=body), request_id=str(uuid4()), session_instance=instance)


def catalog_denied(call, method, params, version, ceiling):
    try:
        call(method, params)
    except Refused as error:
        detail = error.args[0]
    except RuntimeError as error:
        prefix = f'{method} failed: '
        assert str(error).startswith(prefix), error
        detail = ast.literal_eval(str(error)[len(prefix):])
    else:
        raise AssertionError(f'{method} unexpectedly succeeded')
    # The original Core validates unsupported versions after checking the v1 grant.
    expected = (-32602, 'invalid workbench request') if (
        method == 'workbench.create' and version == ceiling == 1
    ) else (-32009, 'session not found')
    assert (detail['code'], detail['message']) == expected, (method, version, ceiling, detail)


def gateway_shutdown(server, home, pid, port, ipc, web, query, saved):
    assert web('workbench.get', query) == saved
    server_id = toggle(server, home, pid, port, ipc, False)
    assert server_id == pid
    assert require_closed(web, 'workbench.get', query) == 'ConnectionClosed'
    assert ipc('workbench.get', query) == saved
    return dict(capability=WEB, server_id=server_id, web='closed', ipc='read_back')


def protocol(connect, home, pid, version, result, server, port):
    with ExitStack() as stack:
        peers = {}
        for offered in ([], CATALOG[1:], CATALOG[:1], CATALOG):
            pair = []
            for side in (IPC, WEB):
                events = []
                call = stack.enter_context(connect(side, offered, events.append))
                hello = call.hello
                grants = [f for f in hello['features'] if f.startswith('workspace_catalog_v')]
                ceiling = check_catalog(offered, grants, version)
                pair.append(dict(channel=side, server_id=pid, connection_id=hello['connection_id'], subject=hello['subject']))
                row = dict(channel=side, offered=offered, granted=grants)
                peers[side, tuple(offered)] = (call, ceiling, events, row)
                views = call('panel.capabilities.snapshot', {})['declarations']
                assert sum(row['descriptor'].get('view_id') == 'catalog' for row in views) == int(ceiling > 0)
                result['protocol'].append(row)
            require_live_peers(pair, lambda side: peers[side, tuple(offered)][0]('workspace.list', {}))

        ipc, web = (peers[side, tuple(CATALOG)][0] for side in (IPC, WEB))
        directory = dict(session=SESSION, presentation='editor')
        instance = ipc('workbench.list', directory)['session_instance']
        for number in (1, 2, 92):
            key = dict(session=SESSION, kind='surface', id=f'catalog-{number}')
            body = dict(kind='surface', surface_kind='form', catalog_version=number, complete=False,
                        components=[dict(id='name', type='input', label='Name')], layout=[dict(id='name')],
                        inputs={}, references=[])
            for call, ceiling, _, _ in peers.values():
                if number > ceiling:
                    catalog_denied(call, 'workbench.create', create(key, body, instance), version, ceiling)
            if number > version:
                continue
            writer, reader = (ipc, web) if number == 1 else (web, ipc)
            assert writer('workbench.create', create(key, body, instance))['revision'] == '1'
            edit = dict(key=key, base_revision='1', request_id=str(uuid4()), ops=[dict(op='finish_surface')])
            apply = dict(edit=edit, session_instance=instance)
            done = writer('workbench.apply', apply)
            assert done['revision'] == '2'
            receipt = dict(key=key, request_id=edit['request_id'])
            query = dict(key=key, presentation='editor')
            saved = reader('workbench.get', query)
            assert saved['document']['body'] == dict(body, complete=True)
            for call, ceiling, _, row in peers.values():
                visible = number <= ceiling
                assert (key in call('workbench.list', dict(session=SESSION))) == visible
                assert (key in call('workbench.list', directory)['keys']) == visible
                if visible:
                    assert call('workbench.get', query) == saved
                    assert call('workbench.receipt', receipt) == done
                    assert call('workbench.apply', apply) == done
                else:
                    catalog_denied(call, 'workbench.get', query, version, ceiling)
                    catalog_denied(call, 'workbench.get', dict(key=key), version, ceiling)
                    catalog_denied(call, 'workbench.receipt', receipt, version, ceiling)
                    catalog_denied(call, 'workbench.apply', apply, version, ceiling)
                    write = dict(edit, base_revision='2', request_id=str(uuid4()),
                                 ops=[dict(op='set_input', id='name', value='hidden')])
                    catalog_denied(call, 'workbench.apply', dict(apply, edit=write), version, ceiling)
                row.setdefault('list_get_receipt_retry', {})[number] = 'allowed' if visible else 'denied'
            verify_withdrawal(ipc, connect, home, {}, 'catalog', 'workbench.get', query,
                              lambda peer: peer('workbench.get', query), saved)
            assert writer('workbench.get', query) == saved
            result.setdefault('revoked_web_read_denied', []).append(number)

        v1_ipc, v1_web = (peers[side, tuple(CATALOG[:1])][0] for side in (IPC, WEB))
        key = dict(session=SESSION, kind='surface', id='catalog-1')
        query = dict(key=key, presentation='editor')
        result['v1_writes'] = []
        for base, side, writer, reader in ((2, IPC, v1_ipc, v1_web), (3, WEB, v1_web, v1_ipc)):
            request = str(uuid4())
            edit = dict(key=key, base_revision=str(base), request_id=request,
                        ops=[dict(op='set_input', id='name', value=side)])
            done = writer('workbench.apply', dict(edit=edit, session_instance=instance))
            assert done['revision'] == str(base + 1)
            assert reader('workbench.receipt', dict(key=key, request_id=request)) == done
            saved = reader('workbench.get', query)
            assert saved['document']['revision'] == done['revision']
            assert saved['document']['body']['inputs'] == {'name': side}
            result['v1_writes'].append(dict(writer=side, revision=done['revision'], request_id=request))

        # Drain through a later event visible even to peers with no catalog access.
        marker = dict(session=SESSION, kind='sheet', id='matrix-end')
        sheet = dict(kind='sheet', rows=['r'], columns=['c'], cells={})
        assert ipc('workbench.create', create(marker, sheet, instance))['revision'] == '1'
        for call, ceiling, events, row in peers.values():
            row['events'] = drain_events(call, ceiling, events)
        result['gateway_shutdown'] = gateway_shutdown(server, home, pid, port, v1_ipc, v1_web, query, saved)


def drain_events(call, ceiling, events):
    deadline = time.monotonic() + 10
    seen = set()
    while ('matrix-end', '1') not in seen:
        assert time.monotonic() < deadline, 'missing sheet event'
        call('workbench.list', dict(session=SESSION, presentation='editor'))
        for frame in events:
            params = frame.get('params', {})
            if params.get('topic') == 'workbench.changed':
                data = params['data']
                assert all('catalog_version' not in item for item in (frame, params, data))
                assert data['session_key'] == SESSION
                assert data['kind'] == ('sheet' if data['id'] == 'matrix-end' else 'surface')
                seen.add((data['id'], data['revision']))
        events.clear()
        if ('matrix-end', '1') not in seen:
            time.sleep(.05)
    expected = {('matrix-end', '1')}
    for version in range(1, ceiling + 1):
        revisions = ('1', '2', '3', '4') if version == 1 else ('1', '2')
        expected.update((f'catalog-{version}', revision) for revision in revisions)
    assert seen == expected, (seen, expected)
    return sorted(seen)


def status(servers, *, apps=False, before=None, after=None, after_server=None):
    if apps:
        if after_server is None:
            after_server = after
        assert all(isinstance(ref, str) and ref.strip() for ref in (before, after, after_server))
        assert before not in (after, after_server), 'expected distinct old and new archives'
    assert len(servers) == 2 and all(len(server['clients']) == 2 for server in servers)
    for core, server in enumerate(servers, 1):
        if apps:
            expected = before if core == 1 else after_server
            assert server.get('revision') == expected, ('server', core, server.get('revision'), expected)
        for client, result in enumerate(server['clients'], 1):
            if apps:
                expected = before if client == 1 else after
                assert result.get('revision') == expected, ('client', core, client, result.get('revision'), expected)
            for side in (IPC, WEB):
                row = result[side]
                if apps:
                    check_apps(row, client == 2, core == 2)
                elif row.get('pending') or row['catalog_version'] != min(core, client):
                    return 'pending-production-v2'
    return 'passed'


def exercise(server, clients, version, out, result, *, apps: bool | None = None):
    with adaptive.capture_paths(out, 'matrix') as (root, pipe):
        port = shell.fixture_port()
        home = root / 'profile'
        # The archived Web host is loaded by Node. Only TLS session and WS routes are needed.
        env = adaptive.profile_for_capture(root, port, None)
        config = home / 'config.toml'
        text = config.read_text().replace('[gateway.tls]\nenabled = false', '[gateway.tls]\nenabled = true')
        config.write_text(text + '\n[gateway.rate_limit.auth]\nmax_requests = 50\n')
        args = [server, '--config', config, '--bundled-content-only', '--desktop-ipc', pipe,
                '--bind', '127.0.0.1', '--port', str(port), '--desktop-shutdown-stdin', 'start']
        child = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 120
            while not Path(pipe).is_socket() or not (home / 'data/tls/cert.pem').is_file():
                if child.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('隔离 Gateway 未就绪')
                time.sleep(.05)

            def connect(side, offered=CATALOG, observe=None):
                options = dict(features=BASE + offered, observe_event=observe)
                if side == IPC:
                    return shell.desktop_rpc(pipe, child=child, **options)
                return paired_web_rpc(server, root, env, home, port, 'u-owner', **options)

            with connect(IPC) as control:
                for client in clients:
                    run = dict(new_core=True, new_client=True, order=[IPC, WEB], allow_pending=apps is None,
                               sheet_client=True, report_client=True, design_client=True, trade_client=True,
                               catalog_client=True)
                    session = paired_web_session(server, root, env, home, port, 'u-owner')
                    verify_clients(client, run, pipe, *session, catalog_version=version, env=env, apps=apps)
                    result['clients'].append(run['production'])
                control('workspace.list', {})
            protocol(connect, home, child.pid, version, result, server, port)
        finally:
            shell.stop(child)


def run_matrix(before, after, out, *, apps=False, after_server=None):
    if after_server is not None and (not apps or after_server == before):
        raise ValueError('--after-server 仅用于应用矩阵，且须与旧服务不同')
    if not __debug__ or sys.platform != 'darwin' or before == after:
        raise ValueError('矩阵需要 macOS、启用断言及两个不同的提交')
    out.mkdir(parents=True, exist_ok=True)
    builds = out / 'builds'
    builds.mkdir()
    report = dict(status='failed', before=before, after=after, servers=[], scope='debug Core, production hosts + model, no GUI')
    try:
        if apps:
            report.update(apps=True, after_server=after_server or after)
        versions = (2, 2) if apps else (1, 2)
        support = (False, True) if apps else (None, None)
        clients = [build_client(builds, ref, True, catalog_version=v, apps=enabled)
                   for ref, v, enabled in zip((before, after), versions, support)]
        for index, ref in enumerate((before, after_server or after)):
            version = versions[index]
            folder = builds / f'server-{index + 1}'
            folder.mkdir()
            source = adaptive.archive(ref, folder)
            env = dict(os.environ, CARGO_TARGET_DIR=str(source / 'target'), RUSTC_WRAPPER='', CARGO_BUILD_JOBS='2',
                       CARGO_PROFILE_TEST_DEBUG='0', CARGO_PROFILE_DEV_DEBUG='0', CARGO_INCREMENTAL='0')
            subprocess.run(['cargo', 'build', '--locked', '-p', 'alephcore', '--bin', 'aleph-server'],
                           cwd=source, env=env, check=True)
            result = dict(revision=ref, clients=[], protocol=[])
            report['servers'].append(result)
            exercise(source / 'target/debug/aleph-server', clients, version, out, result, apps=support[index])
        report['status'] = status(report['servers'], apps=apps, before=before, after=after,
                                  after_server=after_server)
        return 0 if report['status'] == 'passed' else 2
    finally:
        adaptive.save(out / 'matrix.json', report)
