"""本地双端动作回归。基线从归档读取，服务只连接回环地址。"""

import argparse
import json
import os
import re
import shlex
import subprocess
import sys
import tarfile
from pathlib import Path

from chat_action_panel import SPEC, exercise_panel
from chat_action_routes import observe
from chat_action_pty import exercise_tui
from thinking_dual import (
    configure,
    desktop_profile,
    fixture_env,
    launch,
    mocks,
    new,
    paired_web_rpc,
    toggle,
)


def compare(args):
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
        binary = home.parent / "fixture-server"
        policy = '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))'
        sandbox = (
            f"/usr/bin/sandbox-exec -p {shlex.quote(policy)} "
            if sys.platform == "darwin"
            else ""
        )
        binary.write_text(
            f'#!/bin/sh\nexport HTTP_PROXY={endpoints["chat"]}\nexec {sandbox}{shlex.quote(str(args.server.resolve()))} "$@"\n'
        )
        binary.chmod(0o700)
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
            dispatch(output, binary, snapshots)


def run(output, log, command, env):
    with (output / log).open("w") as stream:
        subprocess.run(
            command, env=env, stdout=stream, stderr=subprocess.STDOUT, check=True
        )
    return (output / log).read_text()


def dispatch(output, binary, snapshots):
    def index(snapshot):
        actions = snapshot["actions"]
        ids = {a["id"]: a for a in actions}
        assert len(actions) == len(ids)
        names = [name.lower() for a in actions for name in a["names"]]
        assert len(set(names)) == len(names)
        return ids

    panel_ids, tui_ids = (index(snapshots[name]) for name in ("panel", "tui"))
    assert panel_ids == tui_ids, panel_ids.keys() ^ tui_ids.keys()
    print("相同授权目录", len(panel_ids), flush=True)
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
    assert "action_parity_palette_dispatches_every_local_alias ..." in tui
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
    assert "action_parity_local_success_and_state ... ok" in tui
    assert "action_parity_local_calls_and_rejections ... ok" in tui
    run(output, "tui-build.log", ["cargo", "build", "-p", "aleph-tui"], env)
    exercise_tui(binary, output / "pty")
    panel = run(
        output,
        "panel-actions.log",
        ["nsh", "test", "interfaces/panel/App.test.tsx", "--filter", "action_parity"],
        {k: v for k, v in env.items() if k != "CARGO_TARGET_DIR"},
    )
    assert "0 failed" in panel and "disconnects only the local client" in panel
    scenarios = {
        "agents context": "opens the session view",
        "requests help": "request and help invoke",
        "sessions resume": "opens session search",
        "pick-model": "model refresh retains",
        "jump-user retry": "local failures keep",
        "new": "closes the named session",
        "tool-output": "inspects exactly the requested call",
        "todo": "follows plan navigation",
        "browser": "lists native tabs",
        "providers": "filters the authorized catalogue",
        "detail verbose": "independent visible state",
        "clear diff tools": "presentation commands clear",
        "memory-mode compress compact usage replays replay": "local aliases invoke",
        "undo": "undo uses server ordinals",
        "stop abort": "targets only the live reply",
        "quit q exit": "disconnects only the local client",
    }
    proven = {"cwd", "tier", "mode", "theme", "config"}
    for words, test in scenarios.items():
        assert any(
            line.startswith("✓") and test in line for line in panel.splitlines()
        ), test
        proven.update(words.split())
    names = {word for _, word in local}
    assert names == proven, names ^ proven
    verified = exercise_panel(snapshots["panel"], output)
    generated = (output / "panel-dispatch.log").read_text()
    routes = observe(panel_ids, tui, panel, generated, SPEC)
    (output / "keyboard-dispatch.json").write_text(json.dumps(routes, indent=2))
    print("本地事件分派验证（含自定义键，不含 Panel 菜单和宿主截获验证）", len(routes))
    (output / "local-dispatch.json").write_text(json.dumps(sorted(local), indent=2))
    tui_dispatch = set(re.findall(r"TUI_DISPATCH (\S+) ([^\n]+)", tui))
    assert verified == tui_dispatch, verified ^ tui_dispatch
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
    parser.add_argument("server", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sources", type=Path)
    compare(parser.parse_args())
