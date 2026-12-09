#!/usr/bin/env python3
"""Verify the Teams workspace in a Linux NSH window over Desktop IPC."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import subprocess
import tempfile

from run import seed_observation
from verify_loop_wakeups import configure, desktop_peer, gateway, socket_port, wait_until
from verify_loop_wakeups_native_linux import NativePanel, sha256


async def exercise(panel, call):
    async def press(label):
        await asyncio.to_thread(panel.press, label)

    async def visible(label):
        await asyncio.to_thread(panel.find, lambda node: node.name == label, repr(label))

    async def task_status():
        tasks = (await call("teams.list_tasks", {"team_id": "s4-owned"}))["tasks"]
        return next(task["status"] for task in tasks if task["id"] == "s4-visible-task")

    launcher = await asyncio.to_thread(
        panel.find,
        lambda node: node.name in ("Open Teams", "Chat tools and pages") and "Action" in node.get_interfaces(),
        "Teams or compact page launcher",
    )
    if launcher.name == "Chat tools and pages":
        await press("Chat tools and pages")
        await press("More: Teams")
    else:
        await press("Open Teams")
    await press("Details for S4 Release")
    await visible("Task summary")
    await press("Open team S4 Release")
    await press("Open task S4 publish notes")
    await visible("Release checklist approved")
    for action, target in (("Pause task", "paused"), ("Resume task", "pending")):
        await press(action)
        await wait_until(task_status, lambda status: status == target, action)
    await press("Back to tasks")

    board = await asyncio.to_thread(panel.find, lambda node: node.name == "Search tasks", "team board")
    # A compact window puts the same five destination buttons behind Team pages.
    compact = any(node.name == "Team pages" and node.getRoleName() == "button"
                  for node in panel.nodes(board.getApplication()))

    async def open_page(label):
        if compact:
            await press("Team pages")
        await press(label)

    await open_page("Plan")
    await visible("Open plan task S4 publish notes")
    await open_page("Replay")
    await visible("Audit Trail")
    await press("Replay task S4 publish notes")
    await visible("Ready for the release review")
    await open_page("ACP Workers")
    await visible("Refresh ACP workers")
    await visible("Inspect and manage ACP sessions launched by agents.")
    await visible("Sessions appear here after an agent delegates work with acp_delegate.")
    return {"pages": ["Overview", "Kanban", "Plan", "Replay", "ACP Workers"],
            "pause": "paused", "resume": "pending", "compact": compact, "acp_workers": "empty"}


async def scenario(server, shell, evidence, endpoint):
    port = socket_port()
    config, env = configure(evidence, port, 9)
    config.write_text(config.read_text(encoding="utf-8")
                      .replace('[general]\n', '[general]\nlanguage = "en"\n', 1)
                      .replace('[memory]\nenabled = true', '[memory]\nenabled = false')
                      .replace('[skills]\nenabled = false\n', '')
                      .replace('[acp]\nenabled = false', '[acp]\nenabled = true'), encoding="utf-8")
    shell_env = dict(os.environ) | env | {
        "ALEPH_SHELL_PANEL": "tsx",
        "ALEPH_SHELL_PANEL_IPC": str(endpoint),
        "ALEPH_SHELL_HOTKEY": "disabled",
    }
    async with gateway(server, evidence, env, port, "gateway-native", desktop_endpoint=endpoint):
        seed_observation(Path(env["ALEPH_HOME"]), task_activity=True)
        async with desktop_peer(endpoint) as (call, _):
            teams = (await call("teams.list", {}))["teams"]
            assert any(row["id"] == "s4-owned" for row in teams), teams
            assert await call("acp.sessions.list", {}) == []
            with (evidence / "panel-native.log").open("wb") as log:
                process = await asyncio.create_subprocess_exec(str(shell), env=shell_env, stdout=log, stderr=log)
                panel = NativePanel(process.pid, evidence)
                try:
                    window = await asyncio.to_thread(panel.window)
                    result = await exercise(panel, call)
                    try:
                        screenshot = await asyncio.to_thread(panel.screenshot, "teams-workers")
                    except (OSError, subprocess.SubprocessError) as error:
                        screenshot = None
                        print(f"Native screenshot unavailable: {error}")
                finally:
                    if process.returncode is None:
                        process.terminate()
                        try:
                            await asyncio.wait_for(process.wait(), timeout=10)
                        except TimeoutError:
                            process.kill()
                            await process.wait()
    return {"window": window, "transport": "Desktop IPC over Unix socket", **result, "screenshot": screenshot}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("server", "shell", "out"):
        parser.add_argument(f"--{arg}", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.out.resolve()
    evidence.mkdir(parents=True)
    server = args.server.resolve(strict=True)
    shell = args.shell.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="aleph-native-teams-") as socket_dir:
        report = asyncio.run(scenario(server, shell, evidence, Path(socket_dir) / "gw.sock"))
    report.update(server_sha256=sha256(server), shell_sha256=sha256(shell))
    (evidence / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print("PASS Linux NSH Teams workspace and task writes over Desktop IPC")


if __name__ == "__main__":
    main()
