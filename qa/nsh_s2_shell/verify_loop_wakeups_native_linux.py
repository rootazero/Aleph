#!/usr/bin/env python3
"""Drive session wakeups in a real Linux NSH window through AT-SPI."""

import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import pyatspi

from verify_loop_wakeups import (
    HOST,
    WakeupModel,
    configure,
    gateway,
    read_model,
    socket_port,
    wait_until,
)


class NativePanel:
    def __init__(self, pid, evidence):
        self.pid = pid
        self.evidence = evidence
        self.desktop = pyatspi.Registry.getDesktop(0)

    def nodes(self, node):
        yield node
        for child in node:
            if child is not None:
                yield from self.nodes(child)

    def find(self, predicate, description, timeout=20):
        deadline = time.monotonic() + timeout
        seen = []
        while time.monotonic() < deadline:
            try:
                app = next((item for item in self.desktop if item.get_process_id() == self.pid), None)
                if app is not None:
                    seen = []
                    for node in self.nodes(app):
                        if predicate(node):
                            return node
                        if node.name:
                            seen.append((node.getRoleName(), node.name))
            except (RuntimeError, AttributeError, IndexError):
                pass
            time.sleep(0.15)
        raise AssertionError(f"Native {description} missing from PID {self.pid}: {seen[-65:]}")

    def window(self):
        window = self.find(lambda node: node.getRoleName() == "frame" and node.name == "Aleph", "Aleph window")
        return {"pid": self.pid, "title": window.name, "role": window.getRoleName()}

    def press(self, label):
        labels = label if isinstance(label, tuple) else (label,)

        def actionable(node):
            return (node.name in labels and "Action" in node.get_interfaces()
                    and node.getState().contains(pyatspi.STATE_SENSITIVE))

        node = self.find(actionable, repr(label))
        node_name = node.name
        action = node.queryAction()
        assert action.nActions and action.doAction(0), f"Native action failed: {label}"
        return node_name

    def replace(self, label, text):
        field = self.find(lambda item: item.name == label and any(
            "EditableText" in child.get_interfaces() for child in self.nodes(item)), repr(label))
        node = next(item for item in self.nodes(field) if "EditableText" in item.get_interfaces())
        assert node.queryEditableText().setTextContents(text), f"Native edit failed: {label}"
        assert node.queryText().getText(0, -1) == text, label

    def status(self, value):
        label = f"Status · {value}"
        self.find(lambda node: node.name == label, repr(label))

    def screenshot(self, name):
        if not (shutil.which("hyprctl") and shutil.which("grim") and os.environ.get("HYPRLAND_INSTANCE_SIGNATURE")):
            return None
        window = json.loads(subprocess.check_output(["hyprctl", "activewindow", "-j"], timeout=5))
        if window.get("pid") != self.pid or not window.get("mapped"):
            return None
        x, y = window["at"]
        width, height = window["size"]
        output = self.evidence / f"{name}.png"
        subprocess.run(["grim", "-g", f"{x},{y} {width}x{height}", str(output)], check=True, timeout=8)
        return output.name


async def open_scheduled_tasks(panel):
    await asyncio.to_thread(panel.press, ("More", "Chat tools and pages"))
    await asyncio.to_thread(panel.press, "More: Dashboard")
    choice = await asyncio.to_thread(panel.press, ("Open scheduled jobs", "Dashboard menu"))
    if choice == "Dashboard menu":
        await asyncio.to_thread(panel.press, "Open scheduled jobs")


async def exercise(panel, rpc, session, *, already_in_scheduled_tasks=False):
    async def press(label):
        await asyncio.to_thread(panel.press, label)

    async def replace(label, text):
        await asyncio.to_thread(panel.replace, label, text)

    async def row():
        return (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]

    async def confirm(predicate, label):
        return await wait_until(row, lambda value: value is not None and predicate(value), label)

    if not already_in_scheduled_tasks:
        await open_scheduled_tasks(panel)
    await press("Session wakeups tab")
    await press("New session wakeup")
    choice = await asyncio.to_thread(panel.find, lambda node: node.name.startswith("Wakeup session ")
                                     and "Action" in node.get_interfaces(), "owned session selector")
    await press(choice.name)
    await replace("Session wakeup prompt", "QA GTK wakeup initial")
    await press("Create session wakeup")
    created = await confirm(lambda value: value["prompt"] == "QA GTK wakeup initial", "Core creation")
    key = created["key"]
    assert key["session_id"] == session, created
    assert created["status"] == "active", created
    assert created["trigger"] == {"kind": "fixed", "interval_ms": 300_000}, created

    opener = await asyncio.to_thread(panel.find, lambda node: node.name.startswith("Open session wakeup ")
                                     and "Action" in node.get_interfaces(), "created wakeup")
    open_label = opener.name
    await press(open_label)
    await press("Edit session wakeup")
    await replace("Session wakeup prompt", "QA GTK wakeup edited")
    await press("Save session wakeup")
    try:
        await asyncio.to_thread(panel.find, lambda node: node.name == "Back to task list"
                                and node.getState().contains(pyatspi.STATE_SHOWING), "compact task navigation", 1)
    except AssertionError:
        pass
    else:
        await press("Back to task list")
    await press("Refresh session wakeups")
    await press(open_label)
    edited = await confirm(lambda value: value["prompt"] == "QA GTK wakeup edited", "Core edit")
    assert edited["key"] == key and edited["trigger"] == created["trigger"], edited
    await asyncio.to_thread(panel.find, lambda node: node.name == "QA GTK wakeup edited", "edited native prompt")

    snapshots = {"created": created, "edited": edited}
    for action, status in (("Pause", "paused"), ("Resume", "active"), ("Stop", "stopped")):
        await press(f"{action} session wakeup")
        result = await confirm(lambda value: value["status"] == status, f"Core {action.lower()}")
        assert result["key"] == key, result
        await asyncio.to_thread(panel.status, status)
        snapshots[action.lower()] = result
    return snapshots


async def exercise_scheduled_tasks(panel, rpc, session):
    async def press(label):
        await asyncio.to_thread(panel.press, label)

    async def replace(label, text):
        await asyncio.to_thread(panel.replace, label, text)

    async def task(method, key, name):
        result = await rpc.result(method, {"include_disabled": True} if key == "jobs" else {})
        return next((entry for entry in result[key] if entry["name"] == name), None)

    async def confirm(method, key, name, predicate, label):
        return await wait_until(lambda: task(method, key, name), predicate, label)

    await open_scheduled_tasks(panel)
    await press("New scheduled job")
    await replace("Job name", "QA GTK Cron")
    await replace("Scheduled job prompt", "QA GTK Cron prompt")
    await press("One time")
    await replace("Schedule value", "2030-01-01T00:00:00Z")
    await press("Create scheduled job")
    cron = await confirm("cron.list", "jobs", "QA GTK Cron", bool, "Core Cron create")
    await press("Open scheduled job QA GTK Cron")
    await press("Edit scheduled job")
    await replace("Job name", "QA GTK Cron edited")
    await press("Save job changes")
    edited = await confirm("cron.list", "jobs", "QA GTK Cron edited", bool, "Core Cron edit")
    assert edited["id"] == cron["id"] and edited["schedule_kind"] == cron["schedule_kind"], edited
    await press("Enable scheduled job")
    await confirm("cron.list", "jobs", edited["name"], lambda row: row and row["enabled"], "Core Cron enable")
    await press("Disable scheduled job")
    await confirm("cron.list", "jobs", edited["name"], lambda row: row and not row["enabled"], "Core Cron disable")
    await press("Delete scheduled job")
    await press("Confirm job deletion")
    await confirm("cron.list", "jobs", edited["name"], lambda row: row is None, "Core Cron delete")

    await press("Heartbeat tab")
    await press("New task")
    await replace("Heartbeat task name", "QA GTK Heartbeat")
    await replace("Heartbeat interval", "5m")
    await replace("Heartbeat probe tool", "qa.unavailable_probe")
    await press("Save task")
    heartbeat = await confirm("heartbeat.list", "tasks", "QA GTK Heartbeat", bool, "Core Heartbeat create")
    assert heartbeat["agent_id"] == "main" and heartbeat["interval_ms"] == 300_000, heartbeat
    await press("Edit task")
    await replace("Heartbeat task name", "QA GTK Heartbeat edited")
    await press("Save task")
    updated = await confirm("heartbeat.list", "tasks", "QA GTK Heartbeat edited", bool, "Core Heartbeat edit")
    assert updated["id"] == heartbeat["id"] and updated["probe"] == heartbeat["probe"], updated
    await press("Disable task")
    await confirm("heartbeat.list", "tasks", updated["name"], lambda row: row and not row["enabled"],
                  "Core Heartbeat disable")
    await press("Delete task")
    await press("Confirm delete")
    await confirm("heartbeat.list", "tasks", updated["name"], lambda row: row is None, "Core Heartbeat delete")

    wakeup = await exercise(panel, rpc, session, already_in_scheduled_tasks=True)
    return {"cron": {"created": cron, "edited": edited, "deleted": True},
            "heartbeat": {"created": heartbeat, "edited": updated, "deleted": True}, "session_wakeup": wakeup}


async def exercise_workspace(panel, _rpc, _session):
    async def press(label):
        await asyncio.to_thread(panel.press, label)

    async def visible(role, label):
        await asyncio.to_thread(panel.find, lambda node: node.getRoleName() == role and node.name == label, label)

    await press("Open chat Session wakeup QA reply")
    await press("Open workspace")
    await press("Files")
    await visible("button", "Refresh conversation files")
    await visible("text", "Message")
    await press("Close workspace")
    await press("Open workspace")
    await press("Canvas")
    await visible("button", "New canvas")
    await visible("text", "Message")
    await press("Close workspace")
    await press("Open workspace")
    await press("Tray")
    await visible("button", "Pin a file")
    await visible("label", "No pinned files")
    await press("Close workspace")
    return {"files": True, "canvas": True, "tray": True, "adjacent_composer": True}


async def scenario(server, shell, evidence, endpoint, *, chat_workspace=False, scheduled_tasks=False):
    model = WakeupModel()
    async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
        port = socket_port()
        config, env = configure(evidence, port, model_server.sockets[0].getsockname()[1])
        text = config.read_text().replace("[memory]\nenabled = true", "[memory]\nenabled = false")
        text = text.replace("[skills]\nenabled = false\n", "")
        if "[general]\n" in text:
            text = text.replace("[general]\n", '[general]\nlanguage = "en"\n', 1)
        else:
            text += '\n[general]\nlanguage = "en"\n'
        if scheduled_tasks:
            text = text.replace("[cron]\nenabled = false", "[cron]\nenabled = true")
            text = text.replace("[heartbeat]\nenabled = false", "[heartbeat]\nenabled = true\ntick_interval_secs = 1")
        config.write_text(text, encoding="utf-8")
        connection_env = dict(os.environ) | env | {
            "ALEPH_SHELL_PANEL": "tsx",
            "ALEPH_SHELL_PANEL_IPC": str(endpoint),
            "ALEPH_SHELL_HOTKEY": "disabled",
        }
        async with gateway(server, evidence, env, port, "gateway-native", desktop_endpoint=endpoint) as rpc:
            seeded = await rpc.result("chat.send", {"message": "QA native GTK seed", "channel": "gui:loop-native"})
            await wait_until(read_model(model), lambda requests: any(
                "QA native GTK seed" in json.dumps(messages) for messages in requests
            ), "GTK fixture session did not reach the model")
            health = await asyncio.create_subprocess_exec(
                str(shell), "--desktop-ipc-status", str(endpoint), env=connection_env,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
            )
            try:
                output, errors = await asyncio.wait_for(health.communicate(), timeout=15)
            finally:
                if health.returncode is None:
                    health.kill()
                    await health.wait()
            assert health.returncode == 0, errors.decode(errors="replace")
            ipc_health = json.loads(output)
            assert ipc_health["status"] == "healthy", ipc_health
            with (evidence / "panel-native.log").open("wb") as log:
                process = await asyncio.create_subprocess_exec(str(shell), env=connection_env, stdout=log, stderr=log)
                panel = NativePanel(process.pid, evidence)
                try:
                    window = await asyncio.to_thread(panel.window)
                    if chat_workspace:
                        snapshots = await exercise_workspace(panel, rpc, seeded["session_key"])
                    elif scheduled_tasks:
                        snapshots = await exercise_scheduled_tasks(panel, rpc, seeded["session_key"])
                    else:
                        snapshots = await exercise(panel, rpc, seeded["session_key"])
                    screenshot_name = "chat-workspace" if chat_workspace else "session-wakeup-stopped"
                    screenshot = await asyncio.to_thread(panel.screenshot, screenshot_name)
                finally:
                    if process.returncode is None:
                        process.terminate()
                        try:
                            await asyncio.wait_for(process.wait(), timeout=10)
                        except TimeoutError:
                            process.kill()
                            await process.wait()
        return {"window": window, "transport": "Desktop IPC over Unix socket", "ipc_health": ipc_health,
                "snapshots": snapshots, "screenshot": screenshot}


def sha256(path):
    with path.open("rb") as binary:
        return hashlib.file_digest(binary, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--shell", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--chat-workspace", action="store_true", help="verify Files, Canvas and tray over Desktop IPC")
    mode.add_argument("--scheduled-tasks", action="store_true", help="also exercise Cron and Heartbeat over Desktop IPC")
    args = parser.parse_args()
    evidence = args.out.resolve()
    evidence.mkdir(parents=True, exist_ok=False)
    server = args.server.resolve(strict=True)
    shell = args.shell.resolve(strict=True)
    print(f"Evidence directory: {evidence}", flush=True)
    with tempfile.TemporaryDirectory(prefix="aleph-native-wakeup-") as socket_dir:
        report = asyncio.run(scenario(server, shell, evidence, Path(socket_dir) / "gw.sock",
                                      chat_workspace=args.chat_workspace, scheduled_tasks=args.scheduled_tasks))
    report.update(server_sha256=sha256(server), shell_sha256=sha256(shell))
    (evidence / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.chat_workspace:
        print("PASS real Linux NSH Chat workspace and adjacent composer over Desktop IPC")
    elif args.scheduled_tasks:
        print("PASS real Linux NSH Cron, Heartbeat and Session Wakeups over Desktop IPC")
    else:
        print("PASS real Linux NSH window create, edit, refresh, pause, resume and stop over Desktop IPC")


if __name__ == "__main__":
    main()
