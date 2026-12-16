"""通过独立 tmux 和仅监听回环的转发器验证真实客户端按键与退出边界。"""

import json
import os
import shlex
import subprocess
import time
from pathlib import Path
from threading import Thread

from thinking_dual import configure, desktop_profile, launch, mocks, new, toggle
from websockets.exceptions import ConnectionClosed
from websockets.sync.client import connect
from websockets.sync.server import serve


def exercise_tui(binary, output):
    output.mkdir(exist_ok=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", output.parent.parent / "targets"))
    executable = target / "debug/aleph-tui"
    assert executable.is_file(), executable
    with (
        desktop_profile(output, lambda _: "local") as (home, port),
        mocks(output) as (_, endpoints),
    ):
        configure(home, port, endpoints)
        conf = home / "config.toml"
        conf.write_text(
            conf.read_text()
            .replace("[gateway.tls]\nenabled = true", "[gateway.tls]\nenabled = false")
            .replace('default_provider = "chat"', 'default_provider = "claude"')
            .replace('chain = ["claude"]', "chain = []")
        )
        with launch(binary, home, output, "desktop") as local:
            toggle(local, port, True)
            methods = []
            dispatched = []

            def trace_fixture(method, params):
                dispatched.append((method, params))
                if method == "trace.tool_output" and params["tool_call_id"] == "call-1":
                    return dict(
                        tool_call_id="call-1",
                        offset=0,
                        text="PTY-output",
                        total_bytes=10,
                        truncated=False,
                        source="inline",
                    )
                if method == "trace.get" and params["task_id"] == "abc":
                    return dict(
                        task=dict(
                            task_id="abc",
                            session_id="s-1",
                            agent_id="test",
                            status="completed",
                            prompt_preview="Test",
                            created_at=1,
                            updated_at=2,
                            trace_count=1,
                        ),
                        traces=[
                            dict(
                                step=0,
                                event=dict(
                                    kind="text_emitted",
                                    iteration=1,
                                    stream="final",
                                    text="PTY-replay",
                                ),
                            )
                        ],
                    )
                return None

            def bridge(ws):
                with connect(f"ws://127.0.0.1:{port}/ws", proxy=None) as remote:

                    def recv():
                        try:
                            for data in remote:
                                ws.send(data)
                        except ConnectionClosed:
                            pass

                    Thread(target=recv, daemon=True).start()
                    try:
                        for data in ws:
                            msg = json.loads(data)
                            methods.append(msg.get("method"))
                            if msg.get("method") in {"trace.tool_output", "trace.get"}:
                                result = trace_fixture(msg["method"], msg["params"])
                                response = {"jsonrpc": "2.0", "id": msg["id"]}
                                if result is None:
                                    response["error"] = {
                                        "code": -32001,
                                        "message": "fixture denied",
                                    }
                                else:
                                    response["result"] = result
                                ws.send(json.dumps(response))
                                continue
                            if msg.get("method") == "connect":
                                msg["params"].update(
                                    bootstrap_ticket=local("gateway.ticket.create", {})[
                                        "ticket"
                                    ],
                                    device_id="action-pty",
                                )
                            remote.send(json.dumps(msg))
                    except ConnectionClosed:
                        pass

            proxy = serve(bridge, "127.0.0.1", 0)
            Thread(target=proxy.serve_forever, daemon=True).start()

            def tm(*args):
                return subprocess.check_output(
                    ["tmux", "-S", str(home.parent / "tmux.sock"), *args], text=True
                )

            def send(*keys):
                tm("send-keys", "-t", "test", *keys)

            def screen(label, expected):
                for _ in range(60):
                    time.sleep(0.1)
                    text = tm("capture-pane", "-p", "-t", "test")
                    if expected in text:
                        break
                (output / f"{label}.txt").write_text(text)
                assert expected in text, (label, expected, text[-500:])

            env = f"HOME={shlex.quote(str(home))} ALEPH_HOME={shlex.quote(str(home))}"
            session = new(local)
            cmd = f"{env} {shlex.quote(str(executable))} --session {shlex.quote(session)} --server ws://127.0.0.1:{proxy.socket.getsockname()[1]}/ws 2>>{shlex.quote(str(output / 'stderr'))}; echo EXITED-$?; sleep 10"
            try:
                for word in ["quit", "exit", "q"]:
                    tm("new-session", "-d", "-x", "130", "-y", "40", "-s", "test", cmd)
                    time.sleep(2)
                    if word == "quit":
                        send("unsaved", "C-d")
                        screen("protected", "Save or clear the draft")
                        send("C-c", "/replays", "Enter")
                        time.sleep(1)
                        assert "trace.list" in methods, methods
                        send("/tool-output", "Enter")
                        screen("output-error", "Usage: /tool-output")
                        send("/tool-output call-1", "Enter")
                        screen("output-success", "PTY-output")
                        method, params = dispatched[-1]
                        assert (
                            method == "trace.tool_output"
                            and params["session_key"] == session
                        )
                        assert params["offset"] == 0 and params["limit"] > 0
                        send("Escape")
                        time.sleep(0.3)
                        send("/tool-output denied", "Enter")
                        screen("output-denied", "Tool output unavailable")
                        send("Escape")
                        time.sleep(0.3)
                        send("/replay abc", "Enter")
                        screen("replay-success", "PTY-replay")
                        send("/replay denied", "Enter")
                        screen("replay-denied", "Replay could not be loaded")
                        assert (
                            "PTY-replay" in (output / "replay-denied.txt").read_text()
                        )
                        send("/resume", "Enter")
                        time.sleep(1)
                        assert "sessions.list" in methods
                        send("Escape")
                        time.sleep(0.3)
                    send("/" + word, "Enter")
                    screen(word, "EXITED-0")
                    assert new(local)
                    tm("kill-session", "-t", "test")
                assert not set(methods) & {"chat.abort", "agent.run", "chat.send"}
            finally:
                (output / "trace-requests.json").write_text(json.dumps(dispatched))
                (output / "methods.json").write_text(json.dumps(methods))
                subprocess.run(
                    ["tmux", "-S", str(home.parent / "tmux.sock"), "kill-server"],
                    stderr=subprocess.DEVNULL,
                )
                proxy.shutdown()
