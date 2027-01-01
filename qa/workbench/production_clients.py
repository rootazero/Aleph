"""Build the production hosts and PanelModel in disposable source archives."""
import json
import os
from pathlib import Path
import subprocess

BASELINE = '13fe52357f17e7e4bd8ccf78ece04aaeb48c0e11'
PRE_SHEET = '1524d428859334a4e55db601c9a94d08eabca6d6'
DESKTOP = '''
#[test]
fn workbench_desktop_probe() {
    let target = Target::Local(std::env::var_os("QA_IPC").unwrap().into());
    let handle = Handle::start(HostChannel::default(), target, true, true, Arc::default(), || {}).unwrap();
    let shared = &handle.shared;
    let start = std::time::Instant::now();
    while shared.connection()["state"] != "connected" {
        assert!(start.elapsed().as_secs() < 20, "{:?}", shared.connection());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let state = shared.connection();
    let request = json!({"method": "panel.capabilities.snapshot", "params": {}});
    let reply = shared.runtime.block_on(shared.rpc(request));
    assert!(reply.get("result").is_some(), "{reply}");
    println!("PROBE {}", json!({"state":state, "snapshot":reply["result"]}));
}
'''
MODEL = '''
#[test]
fn workbench_model_probe() {
    let input: JsonValue = serde_json::from_reader(std::io::stdin()).unwrap();
    let view = PanelModel::view(input["snapshot"].clone(), None{connection});
    println!("PROBE {}", view);
}
'''


CATALOG = ['workspace_catalog_v1', 'workspace_catalog_v2']


def check_catalog(offered, granted, catalog_version):
    assert catalog_version in (1, 2)
    assert set(offered) <= set(CATALOG)
    expected = set(offered).intersection(CATALOG[:catalog_version]) if CATALOG[0] in offered else set()
    assert sorted(granted) == sorted(expected), (offered, granted, catalog_version)
    return len(expected)


def check_apps(row, client: bool, server: bool):
    assert type(client) is bool and type(server) is bool
    assert 'pending' not in row and row.get('catalog_version') == 2
    dependencies = ['live_events', 'workspace_v1', *CATALOG]
    for field, expected in [('apps_offer', client), ('apps_grant', client and server)]:
        observed = row.get(field)
        assert isinstance(observed, list) and sorted(observed) == sorted(
            dependencies + (['workspace_apps_v1'] if expected else [])
        ), (field, observed, expected)
    assert sorted(row['offered']) == sorted(row['granted']) == CATALOG
    assert row.get('workspace_apps_v1') is (client and server), row


def build_client(output, revision, modern, *, catalog_version: int | None = None, apps: bool | None = None):
    source = output / ('new' if modern else 'old') / revision
    source.mkdir(parents=True, exist_ok=True)
    with subprocess.Popen(['git', 'archive', revision], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xf', '-', '-C', source], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    if catalog_version is not None:
        # Observe the accepted local handshake in the disposable client only.
        path = source / 'shared/client/src/connection.rs'
        text = path.read_text()
        anchor = 'let live_events = result.features.contains(&Feature::LiveEvents);'
        assert text.count(anchor) == 1
        trace = 'println!("CATALOG {}", serde_json::json!([hello.features, result.features]));'
        path.write_text(text.replace(anchor, trace + '\n        ' + anchor))
    # The baseline PanelModel predates the connection argument.
    connection = ', input["connection"].clone()' if modern else ''
    for path, test in [('desktop/nsh-shell/src/panel_host.rs', DESKTOP),
                       ('interfaces/panel/src/lib.rs', MODEL.replace('{connection}', connection))]:
        with (source / path).open('a') as file:
            file.write(test)
    env = dict(os.environ, CARGO_TARGET_DIR=str(source / 'target'), CARGO_PROFILE_TEST_DEBUG='0', CARGO_BUILD_JOBS='2')
    if catalog_version is not None:
        env.update(RUSTC_WRAPPER='', CARGO_PROFILE_DEV_DEBUG='0', CARGO_INCREMENTAL='0')
    cmd = ['cargo', 'test', '--locked', '-p', 'aleph-nsh-shell', '-p', 'aleph-panel-ui', '--lib', '--no-run', '--message-format=json']
    with (source / 'build.jsonl').open('w') as log:
        subprocess.run(cmd, cwd=source, env=env, stdout=log, check=True)
    with (source / 'build.jsonl').open() as log:
        bins = {item['target']['name']: item['executable'] for item in map(json.loads, log) if item.get('executable')}
    client = dict(source=str(source), revision=revision, modern=modern, desktop=bins['aleph_nsh_shell'], model=bins['aleph_panel_ui'])
    if catalog_version is not None:
        client['catalog_version'] = catalog_version
    if apps is not None:
        assert catalog_version == 2 and type(apps) is bool
        client['apps'] = apps
    return client


def expected_views(run):
    if not run['new_client']:
        return []
    views = ['files', 'canvas', 'research', 'browser', 'design', 'tray', 'activity', 'approvals']
    if run['new_core']:
        for flag, view in [('sheet_client', 'sheet'), ('design_client', 'design_draft'),
                           ('report_client', 'document'), ('trade_client', 'trade'), ('catalog_client', 'catalog')]:
            if run.get(flag):
                views.append(view)
    return views


def verify_clients(client, run, endpoint, origin, certificate, cookie, *,
                   catalog_version: int | None = None, env=None, apps: bool | None = None):
    assert ('apps' in client) == (apps is not None), 'incomplete apps expectations'
    result = run['production'] = {'revision': client['revision']}
    expected = expected_views(run)
    for channel in run['order']:
        desktop = channel == 'desktop_ipc'
        transport = dict(endpoint=str(endpoint)) if desktop else dict(origin=origin, certificate=str(certificate), cookie=cookie)
        probe = subprocess.run(['node', Path(__file__).with_name('production_client.mjs')],
                               input=json.dumps(dict(client=client, **transport)), text=True,
                               stdout=subprocess.PIPE, check=True, timeout=60, env=env,
                               stderr=subprocess.DEVNULL if catalog_version is not None else None)
        row = result[channel] = json.loads(probe.stdout)
        assert row['state'] == 'connected' and row['error'] is None, row
        if catalog_version is not None:
            offered = row['offered']
            target = client['catalog_version']
            if run.get('allow_pending') and target == 2 and offered == CATALOG[:1]:
                row['pending'] = 'production client only requested catalog v1'
            else:
                assert sorted(offered) == CATALOG[:target], offered
            row['catalog_version'] = check_catalog(offered, row['granted'], catalog_version)
        if apps is not None:
            assert catalog_version == client['catalog_version'] == 2
            check_apps(row, client['apps'], apps)
        modern = client['modern']
        assert modern == run['new_client']
        negotiated = modern and run['new_core']
        assert row.get('negotiated') is (negotiated if modern else None), row
        assert row['wire'] == (expected if negotiated else []), row
        assert list(row['workspace']) == expected, row
        if 'sheet' in expected:
            assert set(row['sheetPermissions']) == {'workbench.create', 'workbench.apply', 'workbench.import', 'workbench.export'}, row
        if modern:
            assert row.get('tray') and bool(row.get('native')) == desktop, row
            for key in expected:
                disabled = not desktop and key in ('browser', 'design')
                assert row['workspace'][key] == ('disabled' if disabled else 'enabled'), row
