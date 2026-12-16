"""本地双端动作回归。基线从归档读取，服务只连接回环地址。"""

import argparse
import json
import os
import re
import sqlite3
import subprocess
from contextlib import closing
import tarfile
from copy import deepcopy
from pathlib import Path

from chat_action_panel import exercise_panel
from chat_action_routes import (
    check_parser, command_tree, identity, local_calls, normalized, observe, receiver_routes,
)


def live_effects(binary, home, port, output, local, web):
    from thinking_dual import Refused, fixture_env, new, paired_web_rpc

    key = new(web)
    observed = []
    for writer, reader, mode in [(web, local, "off"), (local, web, "on"), (web, local, None)]:
        writer("sessions.patch", {"session_key": key, "metadata": {"memory_mode": mode}})
        history = reader("chat.history", {"session_key": key, "limit": 1})
        assert history["session"].get("memory_mode") == mode, history.get("session")
        observed.append(history["session"].get("memory_mode", "default"))
    refresh = []
    for call in (web, local):
        # The fixture has no credentials. Its per-provider failure must never
        # trigger a refresh of every provider or contact an external model.
        row = call("providers.modelsRefresh", {"provider": "fixture"})["providers"]
        assert len(row) == 1 and row[0]["provider"] == "fixture" and not row[0]["ok"], row
        assert call("providers.catalog", {"view": "all"})["items"]
        refresh.append(row[0]["kind"])
    assert refresh == ["missing_credential", "missing_credential"], refresh
    with closing(sqlite3.connect(home / "data" / "security.db")) as db, db:
        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) VALUES ('u-member', 'QA', 'member', 'active', 1700000000)")
    with paired_web_rpc(binary, home.parent, fixture_env(home), home, port, "u-member") as member:
        catalogs = [member("commands.list", {"interface": client}) for client in ("panel", "tui")]
        assert catalogs[0]["actions"] == catalogs[1]["actions"]
        (output / 'member.json').write_text(json.dumps(catalogs[0]))
        denied = {}
        for method, params in [
            ("sessions.patch", {"session_key": key, "metadata": {"memory_mode": "on"}}),
            ("providers.modelsRefresh", {"provider": "fixture"}),
            ("browser.viewer.grant.issue", {"resource_id": "res_live_1", "permissions": ["frames"]}),
        ]:
            try:
                member(method, params)
            except Refused as error:
                denied[method] = error.args[0]["code"]
                if method == "providers.modelsRefresh":
                    assert "requires operator privileges" in error.args[0]["message"]
                    print("成员刷新拒绝", error.args[0]["message"], flush=True)
            else:
                raise AssertionError(method)
        assert web("chat.history", {"session_key": key, "limit": 1})["session"].get("memory_mode") is None
        effects = dict(memory=observed, refresh=refresh, denied=denied, member_actions=len(catalogs[0]["actions"]))
        (output / "effects.json").write_text(json.dumps(effects, indent=2))
        print(effects, flush=True)
    assert denied["sessions.patch"] == -32009 and denied["browser.viewer.grant.issue"] == -32008, denied
    assert denied["providers.modelsRefresh"] == -32000, denied
    for method, params, code in [
        ("browser.viewer.grant.issue", {"resource_id": "res_live_1", "permissions": ["frames"]}, -32008),
        ("browser.viewer.grant.issue", {"resource_id": "res_live_1", "permissions": ["frames", "navigate"]}, -32601),
        ("browser.viewer.grant.revoke", {"grant_id": "fixture"}, -32008),
    ]:
        try:
            web(method, params)
        except Refused as error:
            assert error.args[0]["code"] == code, error
        else:
            raise AssertionError(method)


def compare(args):
    from thinking_dual import (
        configure, desktop_profile, fixture_env, fixture_server, launch, mocks, new, paired_web_rpc, toggle,
    )

    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if args.sources:
        with tarfile.open(args.sources) as archive:
            slash = (
                archive.extractfile("interfaces/tui/src/tui/slash.rs").read().decode()
            )
            shell = (
                archive.extractfile("interfaces/panel/shell/commands.ts")
                .read()
                .decode()
            )
            inventory = {
                "local": sorted(
                    set(
                        re.findall(
                            r'"/([\w-]+)"',
                            slash.split("const LOCAL_COMMAND_CATALOG")[1].split("\n];")[
                                0
                            ],
                        )
                    )
                ),
                "aliases": re.findall(
                    r'\| "/(compact|abort|resume|q|exit)"',
                    slash.split("pub fn parse_input")[1].split("pub fn local_commands")[
                        0
                    ],
                ),
                "shell": re.findall(r'id: "(shell\.[\w.]+)"', shell),
            }
            (output / "baseline.json").write_text(json.dumps(inventory, indent=2))
    with (
        desktop_profile(output, lambda _: "unused") as (home, port),
        mocks(output) as (requests, endpoints),
    ):
        configure(home, port, endpoints)
        binary = fixture_server(args.server, home, endpoints)
        with launch(binary, home, output, "action") as local:
            toggle(local, port, True)
            with paired_web_rpc(
                binary, home.parent, fixture_env(home), home, port, "u-owner"
            ) as web:
                snapshots = {
                    name: call("commands.list", {"interface": name})
                    for name, call in [("panel", local), ("tui", web)]
                }
                (output / "catalog.json").write_text(json.dumps(snapshots, indent=2))
                if args.sources:
                    print(inventory, flush=True)
                    print(
                        "保留名称冲突",
                        set(inventory["local"] + inventory["aliases"])
                        & {c["name"] for c in snapshots["panel"]["commands"]},
                    )
                assert all(data.get("actions") for data in snapshots.values()), (
                    "缺少双端可分派动作目录"
                )
                assert new(web) and new(local)
                if not args.sources:
                    live_effects(binary, home, port, output, local, web)
        if not args.sources:
            dispatch(output, binary, snapshots)


def run(output, log, command, env):
    with (output / log).open("w") as stream:
        subprocess.run(
            command, env=env, stdout=stream, stderr=subprocess.STDOUT, check=True
        )
    return (output / log).read_text()


def verify_receiver(output, received):
    env = dict(os.environ, ALEPH_RECEIVER_DIR=str(output))
    env.pop('CARGO_TARGET_DIR', None)
    run(output, 'parser.log', ['cargo', 'test', '--offline', '-p', 'alephcore', '--test',
                              'chat_action_receiver', '--', '--ignored'], env)
    parsed = json.loads((output / 'parser.json').read_text())
    check_parser(received, parsed)
    print('生产解析器逐端核对工具目标', len(parsed['TUI']), flush=True)


def index(snapshot):
    actions = snapshot["actions"]
    ids = {a["id"]: a for a in actions}
    assert len(actions) == len(ids)
    names = [name.lower() for a in actions for name in a["names"]]
    assert len(set(names)) == len(names)
    tree = command_tree(snapshot)
    owners = {}
    for action in actions:
        for key in action['default_keys']:
            chord = normalized(key.lower())
            for context in action['contexts']:
                for other in owners.get(chord, []):
                    if context == other or 'global' in (context, other):
                        raise AssertionError(f'同键冲突 {chord}')
                owners.setdefault(chord, []).append(context)
        if action['id'].startswith('rpc:plugin:'):
            for word in action['names']:
                if identity(tree.get(word)) != ('plugin', action['target']['authorized']['internal_id']):
                    raise AssertionError(f'插件残留 {word}')
    return ids


def check_catalogs(snapshots):
    panel, tui = (index(snapshots[name]) for name in ('panel', 'tui'))
    if panel.keys() != tui.keys():
        raise AssertionError(f'缺失动作 {panel.keys() ^ tui.keys()}')
    assert panel == tui, '两端动作定义不一致'
    return panel


def self_test():
    actions = [dict(id='chat.help', names=['help'], contexts=['chat'], default_keys=['ctrl+h']),
               dict(id='chat.quit', names=['quit'], contexts=['chat'], default_keys=['ctrl+d'])]
    clean = {face: dict(commands=[], actions=deepcopy(actions)) for face in ('panel', 'tui')}
    for expected in ('缺失动作', '同键冲突', '插件残留'):
        broken = deepcopy(clean)
        rows = broken['tui']['actions']
        if expected == '缺失动作':
            rows.pop()
        elif expected == '同键冲突':
            rows[1]['default_keys'] = ['mod+h']
        else:
            for snapshot in broken.values():
                snapshot['actions'].append(dict(id='rpc:plugin:removed', names=['stale-alias'],
                    contexts=['chat'], default_keys=['ctrl+r'],
                    target=dict(authorized=dict(source='plugin', internal_id='removed'))))
        try:
            check_catalogs(broken)
        except AssertionError as error:
            if not str(error).startswith(expected):
                raise
            print('已拒绝', error)
        else:
            raise AssertionError(f'漏检 {expected}')
    check_catalogs(clean)
    print('移除负例后双端目录通过')


def dispatch(output, binary, snapshots):
    from chat_action_pty import exercise_tui

    panel_ids = check_catalogs(snapshots)
    print("相同授权目录", len(panel_ids), flush=True)
    # These additional rows are confined to scripted clients. Never install or
    # execute a plugin on the operator's machine, or mix them into catalog.json.
    snapshots = deepcopy(snapshots)
    for snapshot in snapshots.values():
        names = ["fixture-report", "report-alias"]
        snapshot["commands"].extend(dict(name=name, is_namespace=False, source_type="plugin", internal_id="fixture.report", hint="fixture", param_hint="<report-id>") for name in names)
        snapshot["actions"].append(dict(id="rpc:plugin:fixture.report", names=names, contexts=["chat"], argument_hint="<report-id>", default_keys=[], target=dict(authorized=dict(source="plugin", internal_id="fixture.report"))))
        index(snapshot)
    env = dict(os.environ)
    env.setdefault("CARGO_TARGET_DIR", str(output.parent / "targets"))
    env["ALEPH_ACTION_FIXTURE"] = str(output / "tui.json")
    home = output / "isolated-tui-home"
    home.mkdir(exist_ok=True)
    env["ALEPH_HOME"] = env["ALEPH_PARITY_ISOLATED_HOME"] = str(home.resolve())
    env.pop("ALEPH_TUI_KEYBINDINGS", None)
    (output / "tui.json").write_text(json.dumps(snapshots["tui"]))
    tui = run(
        output,
        "tui-actions.log",
        [
            "cargo",
            "test",
            "-p",
            "aleph-tui",
            "action_parity",
            "--",
            "--nocapture",
            "--test-threads=1",
        ],
        env,
    )
    local = {
        (a["id"], word)
        for a in panel_ids.values()
        if a["target"] == "local"
        for word in a["names"]
    }
    received = {
        ("chat." + key, word) for key, word in re.findall(r"TUI_LOCAL (\S+) (\S+)", tui)
    }
    assert local == received, local ^ received
    assert "TUI_REFRESH " in tui and "TUI_CALL " in tui and "0 failed" in tui
    run(output, "tui-build.log", ["cargo", "build", "-p", "aleph-tui"], env)
    exercise_tui(binary, output / "pty")
    panel = run(
        output,
        "panel-actions.log",
        ["nsh", "test", "interfaces/panel/App.test.tsx", "--filter", "action_parity"],
        {k: v for k, v in env.items() if k != "CARGO_TARGET_DIR"},
    )
    assert "0 failed" in panel
    baseline_path = Path(__file__).with_name('chat_action_baseline.json')
    baseline = json.loads(baseline_path.read_text())
    canonical = {a["names"][0] for a in panel_ids.values() if a["target"] == "local" and a["names"]}
    aliases = {name for a in panel_ids.values() if a["target"] == "local" for name in a["names"][1:]}
    assert len(baseline["local"]) == 32 and len(baseline["aliases"]) == 5
    assert canonical | {"think"} == set(baseline["local"])
    assert aliases == set(baseline["aliases"])
    assert set(panel_ids["rpc:builtin:thinking.select"]["names"]) == {"think", "thinking"}
    assert set(baseline["shell"]) <= panel_ids.keys()
    verified = exercise_panel(snapshots["panel"], output)
    generated = (output / "panel-dispatch.log").read_text()
    calls = local_calls(tui, generated)
    (output / "local-effects.json").write_text(json.dumps(calls, indent=2))
    routes = observe(panel_ids, tui, generated)
    member = json.loads((output / 'member.json').read_text())
    received = receiver_routes(snapshots['panel'], member, tui, generated)
    (output / 'receiver.json').write_text(json.dumps(received, indent=2))
    verify_receiver(output, received)
    (output / "keyboard-dispatch.json").write_text(json.dumps(routes, indent=2))
    print("本地事件分派验证（含自定义键，不含 Panel 菜单和宿主截获验证）", len(routes))
    (output / "local-dispatch.json").write_text(json.dumps(sorted(local), indent=2))
    tui_dispatch = set(re.findall(r"TUI_DISPATCH (\S+) ([^\n]+)", tui))
    assert verified == tui_dispatch, verified ^ tui_dispatch
    observed = {}
    for client, log in [("TUI", tui), ("PANEL", generated)]:
        rows = [json.loads(value) for value in re.findall(client + r"_EFFECT (\[.*\])", log)]
        assert len(rows) == len(verified) and {(a, w) for a, w, *_ in rows} == verified, (client, len(rows))
        observed[client] = sorted(rows)
    assert observed["PANEL"] == observed["TUI"]
    (output / "dispatch-effects.json").write_text(json.dumps(observed, indent=2))
    (output / "dispatch.json").write_text(json.dumps(sorted(verified), indent=2))
    print("按授权目录逐项执行的动态名称", len(verified))
    run(
        output,
        "negative.log",
        ["python3", "qa/chat_action_negative.py", str(output)],
        {k: v for k, v in env.items() if k != "CARGO_TARGET_DIR"},
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path, nargs='?')
    parser.add_argument('output', type=Path, nargs='?')
    parser.add_argument('--sources', type=Path)
    parser.add_argument('--self-test', action='store_true')
    args = parser.parse_args()
    if args.self_test:
        self_test()
    elif args.server and args.output:
        compare(args)
    else:
        parser.error('请指定服务文件和输出目录，或使用 --self-test')
