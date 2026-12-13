"""Change a Wasm tool while its old model request is in flight on Desktop IPC."""

import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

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


def build(folder):
    text = Path("src/extension/runtime/wasm/tests/guest_fixture.rs").read_text()
    code = text[
        text.index("fn guest_module_with_probe(") : text.index(
            "#[test]", text.index("fn guest_module_with_probe(")
        )
    ]
    code += """fn main(){for version in ["A","B"] {
 let msg=format!(r#"{{"success":true,"result":"mode2-guest-{}","error":null}}"#,version);
 std::fs::write(format!("{}.wasm",version), guest_module_with_probe("handler",&msg,None,&[])).unwrap();
 }}"""
    (folder / "guest.rs").write_text(code)
    subprocess.run(
        ["rustc", "--edition=2021", "guest.rs", "-o", "guest"], cwd=folder, check=True
    )
    subprocess.run([folder / "guest"], cwd=folder, check=True)


def run(server, root):
    root.mkdir(mode=0o700)
    home = root / "home"
    home.mkdir(mode=0o700)
    port = fixture_port()
    write_config(home, port, None, tls_enabled=False)
    cfg = home / "config.toml"
    cfg.write_text(
        cfg.read_text().replace("[gateway]\n", "[gateway]\nnetwork_enabled = false\n")
    )
    build(root)
    name = "lazy-wasm"
    folder = home / "plugins" / name
    folder.mkdir(parents=True)
    src = Path("src/extension/lifecycle.rs").read_text()
    start = src.index('[plugin]\nid = "lazy-wasm"')
    manifest = src[start : src.index('"#,', start)]

    def publish(v):
        wasm = (root / (v + ".wasm")).read_bytes()
        print(v, hashlib.sha256(wasm).hexdigest())
        (folder / "new").write_bytes(wasm)
        os.replace(folder / "new", folder / (name + ".wasm"))
        (folder / "aleph.plugin.toml").write_text(manifest)

    publish("A")
    attempts = []
    stage = ""

    def tool(messages, tools):
        if not tools or attempts:
            return
        attempts.append([x for x in tools if "lazy" in x])
        print("tools", attempts[-1])
        if stage == "stale":
            publish("B")
            for _ in range(60):
                text = "".join(
                    f.read_text() for f in (home / "logs").glob("aleph-server.log*")
                )
                _, mark, tail = text.partition("triggering full reload, kind=Plugin")
                if (
                    mark
                    and "unregistered, tool=lazy_tool" in tail
                    and ": registered, tool=lazy_tool" in tail
                ):
                    break
                time.sleep(0.1)
            else:
                raise TimeoutError("watcher")
        return ("qa_guest", "lazy_tool", {})

    def reply(body):
        return "Fixture response"

    release = root / "release"
    release.touch()
    provider = install(
        home,
        root / "ready",
        release,
        release,
        root / "provider.log",
        reply_for=reply,
        tool_turn=tool,
    )
    try:
        with boot(
            server,
            home,
            root,
            "gateway",
            "--desktop-ipc-auto",
            "--desktop-local",
            "--desktop-shutdown-stdin",
        ) as (p, _):
            with desktop_rpc(native_endpoint(server, home, p)) as rpc:
                print("pid", p.pid)
                wait_state(rpc, "disabled")

                def state():
                    rows = rpc("plugins.list", {})["plugins"]
                    row = next((r for r in rows if r["selector"] == "g:" + name), None)
                    assert row
                    print("state", row["status"], row["enabled"], row["usage"]["calls"])
                    return row

                def invoke(v):
                    nonlocal stage
                    stage = v
                    attempts.clear()
                    sent = rpc(
                        "chat.send",
                        {
                            "message": "Use the example fixture",
                            "stream": True,
                            "mode": "chat",
                        },
                    )
                    for _ in range(90):
                        time.sleep(0.15)
                        h = rpc("chat.history", {"session_key": sent["session_key"]})
                        if not h["active_run"] and len(h["messages"]) > 1:
                            break
                    else:
                        raise TimeoutError("history")
                    rows = [
                        m.get("content")
                        for m in h["messages"]
                        if m["role"] == "tool" and m.get("content")
                    ]
                    print("history", v, rows)
                    assert attempts == [["lazy_tool"]]
                    if v == "stale":
                        assert "generation changed" in str(
                            rows
                        ) and "not_dispatched" in str(h["messages"])
                    else:
                        assert rows == [json.dumps("mode2-guest-" + v)]

                assert state()["status"] == "loaded"
                invoke("A")
                invoke("stale")
                state()
                invoke("B")
                state()
                invoke("B")
                assert p.poll() is None
                assert state()["status"] == "loaded"
            stop_core(p)
            assert p.returncode == 0
    finally:
        provider.shutdown()
        provider.server_close()
    with sqlite3.connect(home / "data/sessions.db") as db:

        def payloads(t):
            return [
                json.loads(x[0])
                for x in db.execute(
                    "select payload_json from session_events where event_type=? order by created_at,seq",
                    (t,),
                )
            ]

        assert (
            len(payloads("tool_execution_admitted"))
            == len(payloads("tool_execution_settled"))
            == 3
        )
        assert len(payloads("tool_error")) == 1
        assert [r["output"]["value"] for r in payloads("tool_result")] == [
            "mode2-guest-A",
            "mode2-guest-B",
            "mode2-guest-B",
        ]
        rev = [r["identity"]["revision"] for r in payloads("tool_call_requested")]
        print("revisions", rev)
        # The request event is recorded after model output, including a stale response.
        assert len(rev) == 4 and rev[0] < rev[2] <= rev[3]
        stale = payloads("tool_error")[0]["turn_id"]
        assert stale == payloads("tool_call_requested")[1]["turn_id"]
        assert all(
            event["key"]["turn_id"] != stale
            for event in payloads("tool_execution_admitted")
        )


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 3:
        raise SystemExit("usage: reload.py SERVER NEW_PRIVATE_DIR")
    run(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
