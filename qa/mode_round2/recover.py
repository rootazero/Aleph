"""Interrupt a synthetic IPC turn, restart Core, and compare paired Web and IPC history."""

import asyncio
import json
import sqlite3
import sys
import threading
from pathlib import Path

import websockets
from auto_mode_gateway import (
    boot,
    desktop_rpc,
    fixture_port,
    install,
    native_endpoint,
    stop_core,
    wait_state,
    write_config,
)
from gateway_network_access import Rpc


def rows(home):
    with sqlite3.connect(home / "data/sessions.db") as db:
        return [
            (s, k, json.loads(v))
            for s, k, v in db.execute(
                "select session_id,seq,payload_json from session_events where event_type='run_started' order by seq"
            )
        ]


async def exercise(server, root, legacy):
    home = root / "home"
    home.mkdir(mode=0o700)
    port = fixture_port()
    write_config(home, port, None, tls_enabled=False)
    cfg = home / "config.toml"
    cfg.write_text(
        cfg.read_text().replace("[gateway]\n", "[gateway]\nnetwork_enabled = true\n")
        + "\n[resume]\nenabled = false\n"
    )
    gate = threading.Event()
    seen = threading.Event()
    events = []

    def reply(body):
        route = "Available modes:" in json.dumps(body["messages"])
        events.append((route, body.get("stream", False)))
        if route:
            return "work"
        print("request", body.get("stream"), len(body.get("tools") or []), flush=True)
        if body.get("stream") and body.get("tools") and not gate.is_set():
            seen.set()
            gate.wait(60)
            return None
        return "M2-recovery-complete"

    rel = root / "release"
    rel.touch()
    provider = install(
        home, root / "ready", rel, rel, root / "provider.log", reply_for=reply
    )

    def launch(tag):
        return boot(
            server,
            home,
            root,
            tag,
            "--desktop-ipc-auto",
            "--desktop-local",
            "--desktop-shutdown-stdin",
        )

    try:
        with launch("before") as (p, _):
            with desktop_rpc(native_endpoint(server, home, p)) as rpc:
                wait_state(rpc, "ready")
                sent = rpc(
                    "chat.send",
                    {
                        "message": "M2-recovery synthetic request",
                        "mode": "code",
                        "stream": True,
                    },
                )
                key = sent["session_key"]
                print("sent", key, sent["run_id"])
                assert seen.wait(25), events
                assert rows(home)[0][2]["run_id"] == sent["run_id"]
                p.kill()
                p.wait(timeout=8)
                print("injected-stop", p.returncode)
                assert p.returncode == -9
        gate.set()
        [(sid, seq, run)] = rows(home)
        print("before", seq, run["run_id"], run["envelope"].get("session_mode"))
        assert (
            run["run_id"] == sent["run_id"]
            and run["envelope"]["session_mode"] == "code"
        )
        if legacy:
            run["envelope"].pop("session_mode")
            run["envelope"].pop("mode_route_reason", None)
            with sqlite3.connect(home / "data/sessions.db") as db:
                assert (
                    db.execute(
                        "update session_events set payload_json=? where session_id=? and seq=?",
                        (json.dumps(run), sid, seq),
                    ).rowcount
                    == 1
                )
        cfg.write_text(
            cfg.read_text().replace(
                "[resume]\nenabled = false", "[resume]\nenabled = true"
            )
        )
        events.clear()
        with launch("after") as (p, _):
            with desktop_rpc(native_endpoint(server, home, p)) as rpc:
                wait_state(rpc, "ready")
                ticket = rpc("gateway.ticket.create", {})["ticket"]
                async with websockets.connect(
                    f"ws://127.0.0.1:{port}/ws", proxy=None
                ) as ws:
                    web = Rpc(ws).result
                    await web(
                        "connect",
                        {
                            "client_type": "panel",
                            "bootstrap_ticket": ticket,
                            "device_id": "mode2-recovery",
                            "device_name": "Mode2 QA",
                        },
                    )
                    params = {"session_key": key}
                    async with asyncio.timeout(45):
                        while True:
                            h = await web("chat.history", params)
                            if not h.get(
                                "active_run"
                            ) and "M2-recovery-complete" in str(h["messages"]):
                                break
                            await asyncio.sleep(0.2)
                    local = rpc("chat.history", params)
                    for hist in (h, local):
                        print(
                            "history",
                            [(m["role"], m.get("run_id")) for m in hist["messages"]],
                            hist["session"].get("mode"),
                            hist["session"].get("mode_route"),
                        )
                        assert sum(
                            m["role"] == "user" for m in hist["messages"]
                        ) == 1 and not hist["session"].get("mode_route")
                        assert hist["session"].get(
                            "mode"
                        ) == "code" and "M2-recovery-complete" in str(hist["messages"])
                    assert h["messages"] == local["messages"]
            stop_core(p)
            assert p.returncode == 0, p.returncode
        got = [
            (x["envelope"].get("session_mode"), x["envelope"].get("mode_route_reason"))
            for _, _, x in rows(home)
        ]
        print("post", got, events)
        assert got == (
            [(None, None), ("chat", "legacy")] if legacy else [("code", None)] * 2
        )
        with sqlite3.connect(home / "data/sessions.db") as db:
            types = [
                row[0]
                for row in db.execute(
                    "select event_type from session_events order by seq"
                )
            ]
            assert (
                types.count("resume_attempted")
                == types.count("assistant_message")
                == types.count("run_finished")
                == 1
            )
        assert (
            h["messages"][-1]["run_id"] == rows(home)[-1][2]["run_id"] != sent["run_id"]
        )
        assert not any(r for r, s in events) and sum(s for r, s in events) == 1
    finally:
        gate.set()
        provider.shutdown()
        provider.server_close()


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 4 or sys.argv[3] not in ("legacy", "control"):
        raise SystemExit("usage: recover.py SERVER NEW_PRIVATE_DIR legacy|control")
    root = Path(sys.argv[2]).resolve()
    root.mkdir(mode=0o700)
    asyncio.run(exercise(Path(sys.argv[1]).resolve(), root, sys.argv[3] == "legacy"))
