"""AT-SPI interaction with a real Linux NSH window and its Desktop IPC traffic."""

import asyncio
import json
import os
from pathlib import Path
import select
import shutil
import socket
import socketserver
import subprocess
from contextlib import contextmanager
from threading import Thread
import time

from desktop_ipc import desktop_rpc
from verify_loop_wakeups_native_linux import NativePanel


@contextmanager
def record_ipc(endpoint, out):
    """Observe the actual shell transport; forwarding never fabricates a reply."""
    relay = endpoint.with_name("diagnostics-relay.sock")
    frames = []

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as upstream:
                upstream.connect(str(endpoint))
                buffers = {self.request: bytearray(), upstream: bytearray()}
                while True:
                    ready, _, _ = select.select((self.request, upstream), (), ())
                    for source in ready:
                        chunk = source.recv(65536)
                        if not chunk:
                            return
                        pending = buffers[source]
                        pending.extend(chunk)
                        while len(pending) >= 4:
                            size = int.from_bytes(pending[:4], "big")
                            if not 0 < size <= 8 * 1024 * 1024:
                                raise RuntimeError("invalid Desktop IPC frame size")
                            if len(pending) < size + 4:
                                break
                            frame = json.loads(pending[4:size + 4])
                            del pending[:size + 4]
                            frames.append({"direction": "request" if source is self.request else "response",
                                           "time": time.monotonic(), "frame": frame})
                        (upstream if source is self.request else self.request).sendall(chunk)

    with socketserver.ThreadingUnixStreamServer(str(relay), Relay) as server:
        relay.chmod(0o600)
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        worker.start()
        try:
            yield relay, frames
        finally:
            server.shutdown()
            worker.join()
            relay.unlink()
            (out / "native-ipc.json").write_text(json.dumps(frames, indent=2) + "\n")


def sway_window(pid):
    tree = json.loads(subprocess.check_output(["swaymsg", "-t", "get_tree"]))

    def windows(node):
        yield node
        for child in node.get("nodes", []) + node.get("floating_nodes", []):
            yield from windows(child)

    return next(node for node in windows(tree) if node.get("pid") == pid and node.get("app_id"))


def resize(pid, width):
    if shutil.which("swaymsg") and os.environ.get("SWAYSOCK"):
        subprocess.run(["swaymsg", f"[pid={pid}] floating enable, border none, resize set width {width} px height 820 px"],
                       check=True, capture_output=True)
        actual = sway_window(pid)["rect"]["width"]
    elif shutil.which("hyprctl") and os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
        subprocess.run(["hyprctl", "dispatch", "setfloating", f"pid:{pid}"], check=True, capture_output=True)
        subprocess.run(["hyprctl", "dispatch", "resizewindowpixel", f"exact {width} 820,pid:{pid}"], check=True, capture_output=True)
        clients = json.loads(subprocess.check_output(["hyprctl", "clients", "-j"]))
        actual = next(row for row in clients if row["pid"] == pid)["size"][0]
    else:
        raise RuntimeError("native width verification requires a sway or Hyprland session")
    assert actual == width, ("compositor refused requested width", width, actual)
    return actual


def dump(panel, name):
    app = panel.find(lambda node: node.getRoleName() == "application", "application")
    rows = [{"role": node.getRoleName(), "name": node.name} for node in panel.nodes(app) if node.name]
    (panel.evidence / f"{name}.ax.json").write_text(json.dumps(rows, indent=2) + "\n")
    if shutil.which("grim") and os.environ.get("SWAYSOCK"):
        rect = sway_window(panel.pid)["rect"]
        geometry = f'{rect["x"]},{rect["y"]} {rect["width"]}x{rect["height"]}'
        subprocess.run(["grim", "-g", geometry, str(panel.evidence / f"{name}.png")], check=True, timeout=8)
    else:
        panel.screenshot(name)
    return rows


async def exercise_native(shell, env, endpoint, out, variant, data):
    selectors = json.loads(subprocess.check_output(["node", "-e",
        "const s=require(process.argv[1])[process.argv[2]]; s.subagent=s.subagent(process.argv[3]); console.log(JSON.stringify(s))",
        str(Path(__file__).with_name("diagnostics_selectors.cjs")), variant, data["child_task"]], text=True))
    receipts = []
    with desktop_rpc(endpoint, name="diagnostics-native-preflight") as call:
        trace = call("trace.get", {"task_id": data["task_id"]})
        assert len(trace["traces"]) == data["steps_per_task"]
        tree = call("subagent.tree", {})
        assert tree["count"] >= 2, "populated sibling runs must exist before native validation"
        (out / "native-core.json").write_text(json.dumps({"trace": trace, "tree": tree}, indent=2) + "\n")
    with record_ipc(endpoint, out) as (relay, frames), (out / "native-shell.log").open("wb") as log:
        shell_env = dict(os.environ) | env | {"ALEPH_SHELL_PANEL": "tsx", "ALEPH_SHELL_PANEL_IPC": str(relay),
                                             "ALEPH_SHELL_HOTKEY": "disabled"}
        process = await asyncio.create_subprocess_exec(str(shell), env=shell_env, stdout=log, stderr=log)
        panel = NativePanel(process.pid, out)
        async def press(name):
            await asyncio.to_thread(panel.press, name)
        try:
            await asyncio.to_thread(panel.window)
            for width in (1100, 390):
                await asyncio.to_thread(resize, process.pid, width)
                # The global destination is exposed directly at wide sizes, through More at compact sizes.
                names = await asyncio.to_thread(dump, panel, f"native-{width}-entry")
                labels = {row["name"] for row in names}
                if labels.intersection({"Back to Dashboard menu", "Dashboard menu", "Open Agent Trace", "Open subagents"}):
                    pass
                elif "Open Dashboard" in labels:
                    await press("Open Dashboard")
                elif "Chat tools and pages" in labels:
                    await press("Chat tools and pages")
                    await press("More: Dashboard")
                elif "Dashboard" in labels:
                    await press("Dashboard")
                if width == 390:
                    names = await asyncio.to_thread(dump, panel, f"native-{width}-dashboard")
                    labels = {row["name"] for row in names}
                    if "Dashboard menu" in labels:
                        await press("Dashboard menu")
                    elif "Back to Dashboard menu" in labels:
                        await press("Back to Dashboard menu")
                await press("Open Agent Trace")
                await asyncio.to_thread(panel.replace, selectors["traceInput"], data["task_id"])
                await press(selectors["loadReplay"])
                await asyncio.to_thread(panel.find, lambda node: data["latest_text"] in node.name, "recorded trace text")
                detail_field = None
                if selectors["traceRow"]:
                    await press(selectors["traceRow"])
                    detail = await asyncio.to_thread(panel.find, lambda node: node.name in {"Step · 7", "Step · 7 / 8"}, "trace detail fields")
                    detail_field = detail.name
                await asyncio.to_thread(dump, panel, f"native-{width}-trace")
                if selectors["back"] and width == 390:
                    await press(selectors["back"])
                if width == 390:
                    await press("Back to Dashboard menu")
                await press("Open subagents")
                await press(selectors["subagent"])
                if selectors["transcript"]:
                    await press(selectors["transcript"])
                await asyncio.to_thread(panel.find, lambda node: node.name == "assistant", "loaded transcript role")
                await asyncio.to_thread(panel.find, lambda node: node.name == data["transcript_text"], "child transcript")
                tree_names = await asyncio.to_thread(dump, panel, f"native-{width}-subagents")
                if variant == "final":
                    assert all(row["name"] != "Thinking…" for row in tree_names), "completed nodes have no current activity"
                receipts.append({"width": width, "principal": "local operator", "trace": True, "transcript": True,
                                 "trace_detail_field": detail_field})
        finally:
            try:
                await asyncio.to_thread(dump, panel, "native-last-state")
            except (AssertionError, RuntimeError):
                pass
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()
            (out / "native-report.json").write_text(json.dumps(receipts, indent=2) + "\n")
    requests = [row["frame"] for row in frames if row["direction"] == "request"]
    responses = {row["frame"].get("id"): row["frame"] for row in frames
                 if row["direction"] == "response" and "id" in row["frame"]}
    for method in ("trace.get", "chat.history"):
        calls = [request for request in requests if request.get("method") == method]
        assert len(calls) == 2, (method, "expected one request per width", calls)
        for request in calls:
            reply = responses[request["id"]]
            assert "error" not in reply, reply
            if method == "chat.history":
                assert request["params"]["limit"] == 50
                assert any(message["role"] == "assistant" for message in reply["result"]["messages"])
