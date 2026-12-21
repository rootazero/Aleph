"""Build the production hosts and PanelModel in disposable source archives."""
import json
import os
from pathlib import Path
import subprocess

BASELINE = 'dac5ae9c90707ab4e707da640d9a9a0949d17ebd'
PRE_SHEET = '4d913dc951cccf91595257e7e374ec7b5b2b6751'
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


def build_client(output, revision, modern):
    source = output / ('new' if modern else 'old') / revision
    source.mkdir(parents=True, exist_ok=True)
    with subprocess.Popen(['git', 'archive', revision], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xf', '-', '-C', source], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    # The baseline PanelModel predates the connection argument.
    connection = ', input["connection"].clone()' if modern else ''
    for path, test in [('desktop/nsh-shell/src/panel_host.rs', DESKTOP),
                       ('interfaces/panel/src/lib.rs', MODEL.replace('{connection}', connection))]:
        with (source / path).open('a') as file:
            file.write(test)
    env = dict(os.environ, CARGO_TARGET_DIR=str(source / 'target'), CARGO_PROFILE_TEST_DEBUG='0', CARGO_BUILD_JOBS='2')
    cmd = ['cargo', 'test', '--locked', '-p', 'aleph-nsh-shell', '-p', 'aleph-panel-ui', '--lib', '--no-run', '--message-format=json']
    with (source / 'build.jsonl').open('w') as log:
        subprocess.run(cmd, cwd=source, env=env, stdout=log, check=True)
    with (source / 'build.jsonl').open() as log:
        bins = {item['target']['name']: item['executable'] for item in map(json.loads, log) if item.get('executable')}
    return dict(source=str(source), revision=revision, modern=modern, desktop=bins['aleph_nsh_shell'], model=bins['aleph_panel_ui'])


def verify_clients(client, run, endpoint, origin, certificate, cookie):
    result = run['production'] = {'revision': client['revision']}
    expected = {'files', 'canvas', 'research', 'browser', 'design', 'tray', 'activity', 'approvals'}
    if run['sheet_client'] and run['new_core']:
        expected.add('sheet')
    if run.get('design_client') and run['new_core']:
        expected.add('design_draft')
    if run.get('report_client') and run['new_core']:
        expected.add('document')
    if run.get('trade_client') and run['new_core']:
        expected.add('trade')
    for channel in run['order']:
        desktop = channel == 'desktop_ipc'
        transport = dict(endpoint=str(endpoint)) if desktop else dict(origin=origin, certificate=str(certificate), cookie=cookie)
        probe = subprocess.run(['node', Path(__file__).with_name('production_client.mjs')],
                               input=json.dumps(dict(client=client, **transport)), text=True,
                               stdout=subprocess.PIPE, check=True, timeout=60)
        row = result[channel] = json.loads(probe.stdout)
        assert row['state'] == 'connected' and row['error'] is None, row
        modern = client['modern']
        assert modern == run['new_client']
        negotiated = modern and run['new_core']
        assert row.get('negotiated') is (negotiated if modern else None), row
        assert len(set(row['wire'])) == len(row['wire']), row
        assert set(row['wire']) == (expected if negotiated else set()), row
        assert set(row['workspace']) == (expected if modern else set()), row
        if 'sheet' in expected:
            assert set(row['sheetPermissions']) == {'workbench.create', 'workbench.apply', 'workbench.import', 'workbench.export'}, row
        if modern:
            assert row.get('tray') and bool(row.get('native')) == desktop, row
            for key in expected:
                disabled = not desktop and key in ('browser', 'design')
                assert row['workspace'][key] == ('disabled' if disabled else 'enabled'), row
