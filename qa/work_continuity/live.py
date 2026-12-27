"""Exercise recovery against independent local Gateway processes and a controlled model."""

import asyncio
import json
import os
import select
import shutil
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

from probe import REPO
from websockets.asyncio.client import connect

sys.path.insert(0, str(REPO / "qa"))
from standalone_desktop_ipc import CONFIG, await_socket, desktop_rpc, launch  # noqa: E402
from gateway_authorization import TlsGateway, tls_material, rpc as web_rpc  # noqa: E402
from nsh_panel_gateway import free_port  # noqa: E402
from subagents.provider_lifecycle import Model, select_default, stage  # noqa: E402


# Delegation policy requires a model with known tool capabilities.
CHILD_MODEL = "gpt-4.1"


class ControlledModel(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        state = self.server.state
        model = body["model"]
        interactive = (
            "subagent" in [t["name"] for t in body.get("tools", [])]
            or model == CHILD_MODEL
        )
        print("dial", model, len(body.get("tools", [])), flush=True)
        if interactive:
            state.requests.append(
                dict(
                    provider=self.server.provider,
                    model=model,
                    max_tokens=body["max_tokens"],
                    thinking=body.get("thinking"),
                    effort=body.get("output_config", {}).get("effort"),
                    stream=body.get("stream"),
                )
            )
            state.models.append(model)
        fixture = state.fixture
        fixture.turns.append(model)
        if not interactive:
            data = fixture.sse(body, "calibration")
        elif state.boot == 0 and len(state.models) == 1:
            data = fixture.tool_call(
                body,
                dict(
                    action="run",
                    agent_type="explore",
                    task="Check the local calibration",
                    run_in_background=True,
                    model=f"qa-child/{CHILD_MODEL}",
                ),
            )
            # A signed-protocol tool turn requires its original signature on replay.
            start, remaining = data.split(b"event: content_block_start", 1)
            proof = [
                (
                    "content_block_start",
                    {"content_block": {"type": "thinking", "thinking": ""}},
                ),
                (
                    "content_block_delta",
                    {"delta": {"type": "thinking_delta", "thinking": "fixture"}},
                ),
                (
                    "content_block_delta",
                    {
                        "delta": {
                            "type": "signature_delta",
                            "signature": "fixture-signature",
                        }
                    },
                ),
                ("content_block_stop", {}),
            ]
            blocks = "".join(
                f"event: {kind}\ndata: {json.dumps(dict(fields, type=kind, index=0))}\n\n"
                for kind, fields in proof
            )
            data = (
                start
                + blocks.encode()
                + b"event: content_block_start"
                + remaining.replace(b'"index": 0', b'"index": 1')
            )
        elif state.approval:
            state.approval = False
            assert any(tool["name"] == "context_plugin" for tool in body["tools"])
            data = fixture.tool_call(body, dict(action="set_mode", mode="off")).replace(
                b'"name": "subagent"', b'"name": "context_plugin"'
            )
        elif state.boot == 0 or state.hold:
            state.release.wait(60)
            return
        else:
            data = fixture.sse(body, "RESUMED-OK")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def config(ports, backend, boot, gateway_port):
    settings = CONFIG.format(port=gateway_port)
    settings += f'''\n[general]
session_store_backend = "{backend}"
default_provider = "{"qa-parent" if boot == 0 else "qa-other"}"
[execution]
subagents_enabled = {str(boot == 0).lower()}
[resume]
enabled = false
replica_enabled = true
'''
    if boot == 3:
        return settings.replace('default_provider = "qa-other"', "")
    for name in ("other",) if boot == 1 else ("parent", "child", "other"):
        model = CHILD_MODEL if name == "child" else f"{name}-model"
        settings += f'''\n[providers.qa-{name}]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{ports[name]}"
api_key = "qa-local-placeholder"
models = ["{model}"]
timeout_seconds = 60
'''
    return settings


def wait_for(predicate):
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.1)
    raise RuntimeError("Gateway did not reach expected state")


async def paired_sessions(gateway, rpc, key):
    token = rpc("gateway.token.current", {})["token"]
    member = await gateway.classic(
        "users.create",
        {"display_name": "recovery fixture", "role": "member"},
        token=token,
    )
    identities = []
    for user in ("u-owner", member["user"]["user_id"]):
        ticket = rpc("gateway.ticket.create", {"user_id": user})["ticket"]
        cookie = gateway.exchange({"bootstrap_ticket": ticket})
        async with connect(
            gateway.address + "/v1/ws",
            ssl=gateway.tls,
            origin=gateway.origin,
            subprotocols=["aleph.protocol.v1"],
            proxy=None,
            open_timeout=5,
            additional_headers={**gateway.forwarded, "Cookie": cookie},
        ) as connection:
            hello = await web_rpc(
                connection,
                "system.hello",
                {
                    "protocol": {"major": 1, "minor": 0},
                    "features": ["live_events"],
                    "client": {
                        "name": "recovery",
                        "version": "1",
                        "platform": "web",
                        "ui_runtime": "test",
                    },
                },
                framed=True,
            )
            identities.append(hello["subject"])
            rows = await web_rpc(connection, "sessions.list", {}, framed=True)
            assert any(row["key"] == key for row in rows["sessions"]) == (
                user == "u-owner"
            )
    assert len(set(identities)) == 2
    print("paired_owner_and_member passed", flush=True)


class GatewayRelay(socketserver.BaseRequestHandler):
    # Web Panel uses same-origin WSS. Switch only new TCP connections, forwarding TLS intact.
    def handle(self):
        with socket.create_connection(
            ("127.0.0.1", self.server.port), timeout=10
        ) as upstream:
            streams = (self.request, upstream)
            while True:
                ready, _, _ = select.select(streams, [], [], 60)
                if not ready:
                    return
                for source in ready:
                    data = source.recv(65536)
                    if not data:
                        return
                    (upstream if source == self.request else self.request).sendall(data)


def check_remote_switch(browser, gateway, binary, env, root, endpoint, owner_ticket):
    home = root.parent / "remote"
    home.mkdir(mode=0o700)
    port = free_port()
    tls, extra = tls_material(home)
    remote = TlsGateway(port, tls)
    settings = (
        config({}, "sqlite", 3, port)
        + extra
        + '\n[gateway.trusted_proxy]\nenabled=true\ntrusted_ips=["127.0.0.1"]\n'
    )
    (home / "config.toml").write_text(settings)
    endpoint = endpoint.with_name("remote.sock")
    env = dict(env, HOME=str(home), ALEPH_HOME=str(home), TMPDIR=str(home))
    log = root.parent / "remote.log"
    with (
        launch(binary, endpoint, env, log, ipc_only=False) as (server, _),
        socketserver.ThreadingTCPServer(("127.0.0.1", 0), GatewayRelay) as relay,
    ):
        if not await_socket(server, endpoint, log):
            raise RuntimeError(f"Remote Gateway failed: {log}")
        with (
            desktop_rpc(endpoint) as rpc,
            ThreadPoolExecutor(max_workers=1) as executor,
        ):
            member = executor.submit(
                asyncio.run,
                remote.classic(
                    "users.create",
                    {"display_name": "remote fixture", "role": "member"},
                    token=rpc("gateway.token.current", {})["token"],
                ),
            ).result()
            new_user = member["user"]["user_id"]
            ticket = rpc("gateway.ticket.create", {"user_id": new_user})["ticket"]

        relay.daemon_threads = True
        relay.port = int(gateway.origin.rsplit(":", 1)[1])
        threading.Thread(target=relay.serve_forever, daemon=True).start()
        origin = f"https://127.0.0.1:{relay.server_address[1]}"
        context = browser.new_context(
            ignore_https_errors=True,
            viewport={"width": 1300, "height": 900},
            locale="en-US",
        )

        def cookie(key, token):
            context.add_cookies(
                [
                    dict(
                        name=key,
                        value=token,
                        url=origin,
                        secure=True,
                        httpOnly=True,
                        sameSite="Strict",
                    )
                ]
            )

        cookie(
            *TlsGateway(relay.server_address[1], gateway.tls)
            .exchange({"bootstrap_ticket": owner_ticket})
            .split("=", 1)
        )
        page = context.new_page()
        page.set_default_timeout(25000)
        # Hold the actual history callback requested by Continue until the new subject is connected.
        page.add_init_script("""
        window.audit = {subjects:[], resume:0, late:0, lists:[]};
        window.WebSocket = class extends WebSocket {
          constructor(...args) {
            super(...args);
            if (!this.url.endsWith('/v1/ws')) return;
            window.currentSocket = this;
            const methods = new Map();
            const parse = data => JSON.parse(new TextDecoder().decode(new Uint8Array(data).slice(4)));
            const send = this.send.bind(this);
            this.send = data => {
              const msg = parse(data);
              methods.set(msg.id, msg.method);
              if (audit.hold && msg.method === 'chat.history') audit.heldRequest = msg.id;
              if (msg.method === 'agent.resume') audit.resume++;
              send(data);
            };
            this.addEventListener('message', ev => {
              const msg = parse(ev.data), method = methods.get(msg.id);
              if (method === 'system.hello' && msg.result) audit.subjects.push(msg.result.subject);
              if (method === 'sessions.list' && msg.result) audit.lists.push([audit.subjects.length,msg.result.sessions.length]);
              if (msg.id === audit.heldRequest && method === 'chat.history' && msg.result?.session?.recovery?.actions.includes('continue')) {
                audit.hold = false;
                audit.heldRequest = null;
                ev.stopImmediatePropagation();
                const deliver = this.onmessage.bind(this);
                window.releaseHistory = () => { deliver(ev); audit.late++; };
              }
            },true);
          }
        };
        """)
        try:
            page.goto(origin + "/v1/panel/#/chat", wait_until="domcontentloaded")
            page.get_by_label("Message", exact=True).last.click()
            page.keyboard.type("/resume")
            page.keyboard.press("Enter")
            page.locator('[aria-label^="Open chat "]').first.click()
            page.get_by_role("button", name="Inspect recovery", exact=True).click()
            page.get_by_text(CHILD_MODEL, exact=False).first.wait_for()
            resume = page.get_by_role(
                "button", name="Continue interrupted run", exact=True
            )
            resume.click(trial=True)
            page.evaluate("audit.hold = true")
            resume.click()
            page.wait_for_function("() => !!window.releaseHistory")
            assert page.evaluate("audit.resume") == 0
            page.screenshot(path=root / "remote-before.png")
            relay.port = port
            context.clear_cookies()
            cookie(
                *TlsGateway(relay.server_address[1], remote.tls)
                .exchange({"bootstrap_ticket": ticket})
                .split("=", 1)
            )
            page.evaluate("currentSocket.close()")
            page.get_by_text("Reconnect", exact=True).first.click()
            page.wait_for_function("() => audit.subjects.length === 2")
            page.get_by_text("Sessions", exact=True).first.click()
            page.evaluate("releaseHistory()")
            page.wait_for_function(
                "() => audit.lists.some(([n,count]) => n === 2 && count === 0)"
            )
            page.screenshot(path=root / "remote-after.png")
            audit = page.evaluate("audit")
            assert len(set(audit["subjects"])) == 2 and all(audit["subjects"]), audit
            assert audit["late"] == 1 and not audit["resume"] and not resume.count(), (
                audit
            )
            assert CHILD_MODEL not in page.locator("body").inner_text()
            (root.parent / "remote-switch.json").write_text(
                json.dumps(
                    {
                        "from": gateway.origin,
                        "to": remote.origin,
                        "old_subject": audit["subjects"][0],
                        "new_subject": audit["subjects"][1],
                        "late_history": audit["late"],
                        "resume_calls": audit["resume"],
                        "new_sessions": audit["lists"][-1][1],
                        "old_controls": resume.count(),
                    }
                )
            )
        finally:
            print("remote audit", page.evaluate("audit"), flush=True)
            context.close()
            relay.shutdown()


def web_resume(gateway, rpc, root, params, binary, env, endpoint):
    from playwright.sync_api import sync_playwright

    ticket = rpc("gateway.ticket.create", {"user_id": "u-owner"})["ticket"]
    name, value = gateway.exchange({"bootstrap_ticket": ticket}).split("=", 1)
    sent, receipts = [], []

    def observe(ws):
        def request(data):
            item = json.loads(data[4:])
            if item.get("method") == "agent.resume":
                sent.append(item)

        def response(data):
            item = json.loads(data[4:])
            if sent and item.get("id") == sent[-1]["id"]:
                receipts.append(item["result"])

        ws.on("framesent", request)
        ws.on("framereceived", response)

    with sync_playwright() as runtime:
        browser = runtime.chromium.launch(
            executable_path=os.environ.get("CONTINUITY_CHROME"),
            env=dict(os.environ, HOME=str(root), TMPDIR=str(root)),
            args=[
                "--disable-background-networking",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            ],
        )
        context = browser.new_context(
            ignore_https_errors=True,
            viewport={"width": 1300, "height": 900},
            locale="en-US",
        )
        context.add_cookies(
            [
                dict(
                    name=name,
                    value=value,
                    url=gateway.origin,
                    secure=True,
                    httpOnly=True,
                    sameSite="Strict",
                )
            ]
        )
        check_remote_switch(
            browser,
            gateway,
            binary,
            env,
            root,
            endpoint,
            rpc("gateway.ticket.create", {"user_id": "u-owner"})["ticket"],
        )
        page = context.new_page()
        page.set_default_timeout(20000)
        page.on("websocket", observe)
        page.goto(gateway.origin + "/v1/panel/#/chat", wait_until="domcontentloaded")
        page.get_by_label("Message", exact=True).last.click()
        page.keyboard.type("/resume")
        page.keyboard.press("Enter")
        chat = page.locator('[aria-label^="Open chat "]').first
        chat.wait_for()
        page.screenshot(path=root / "picker.png")
        chat.click()
        page.get_by_role("button", name="Inspect recovery", exact=True).click()
        page.get_by_text(CHILD_MODEL, exact=False).first.wait_for()
        assert "parent-model" in page.locator("body").inner_text()
        assert not sent
        page.screenshot(path=root / "models.png")
        page.get_by_role("button", name="Continue interrupted run", exact=True).click()
        page.get_by_text("RESUMED-OK", exact=False).first.wait_for()
        page.screenshot(path=root / "resumed.png")
        browser.close()
    assert [request["params"] for request in sent] == [params]
    (receipt,) = receipts
    return receipt


def rejected(rpc, params):
    try:
        rpc("agent.resume", params)
    except RuntimeError as error:
        if "recovery_state_changed" not in str(error):
            raise
    else:
        raise AssertionError("stale or unavailable recovery was accepted")


def check_approval(rpc):
    key = rpc(
        "chat.send",
        {
            "message": "Disable context mode for this fixture.",
            "mode": "work",
            "exec_tier": "ask",
        },
    )["session_key"]

    def pending():
        return [
            item["record"]
            for item in rpc("exec.approvals.pending", {})["pending"]
            if item["record"].get("session_key") == key
        ]

    wait_for(pending)
    (record,) = pending()
    assert (
        record["command"].startswith("context_plugin: ")
        and "mode=off" in record["command"]
    )
    decision = dict(id=record["id"], decision="allow-once")
    assert rpc("exec.approval.resolve", decision)["ok"]
    try:
        rpc("exec.approval.resolve", decision)
    except RuntimeError as error:
        if "Approval not found or already resolved" not in str(error):
            raise
    else:
        raise AssertionError("duplicate approval acknowledged")
    wait_for(lambda: not rpc("chat.history", {"session_key": key})["active_run"])
    assert not pending()
    print("repeated approval rejected", flush=True)


def exercise(binary, backend, root, model):
    home = root / backend
    home.mkdir(mode=0o700)
    env = {
        "HOME": str(home),
        "ALEPH_HOME": str(home),
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "TMPDIR": str(home),
        "NO_PROXY": "127.0.0.1,localhost",
    }
    model.hold = False
    model.approval = False
    model.models = []
    model.requests = []
    model.release = threading.Event()
    with tempfile.TemporaryDirectory(prefix="t17-", dir="/tmp") as tmp:
        for boot in range(4):
            before_boot = len(model.fixture.turns)
            model.boot = boot
            port = free_port()
            settings = config(model.ports, backend, boot, port)
            if boot == 2:
                tls, extra = tls_material(home)
                if backend == "file":
                    web = Path(
                        os.environ.get(
                            "CONTINUITY_PANEL_WEB", root / "web" / "Aleph Panel"
                        )
                    ).resolve(strict=True)
                    settings = settings.replace(
                        "[gateway]", "[gateway]\npanel_web_dir=" + json.dumps(str(web))
                    )
                settings += (
                    extra
                    + '\n[gateway.trusted_proxy]\nenabled=true\ntrusted_ips=["127.0.0.1"]\n'
                )
            (home / "config.toml").write_text(settings)
            endpoint = Path(tmp) / f"{boot}.sock"
            log = root / f"{backend}-{boot}.log"
            with launch(binary, endpoint, env, log, ipc_only=boot != 2) as (server, _):
                if not await_socket(server, endpoint, log):
                    raise RuntimeError(f"Gateway failed: {log}")
                with desktop_rpc(endpoint) as rpc:
                    if boot == 0:
                        policy = rpc("providers.model_policy.get", {})
                        child = {"provider": "qa-child", "model": CHILD_MODEL}
                        granted = rpc(
                            "providers.model_policy.update",
                            dict(
                                policy,
                                delegation_grants=[child],
                                idempotency_key=str(uuid4()),
                            ),
                        )
                        assert granted["delegation_grants"] == [child], granted
                        key = rpc(
                            "chat.send",
                            {
                                "message": "Check a calibration with a background agent.",
                                "mode": "work",
                            },
                        )["session_key"]
                        wait_for(lambda: len(model.models) >= 3)
                        assert model.models.count(CHILD_MODEL) == 1, model.models
                        server.kill()
                        server.wait(timeout=10)
                        model.release.set()
                        continue
                    listing = rpc("sessions.list", {})
                    row = next(r for r in listing["sessions"] if r["key"] == key)
                    history = rpc("chat.history", {"session_key": key})
                    view = history["session"]["recovery"]
                    if boot == 3:
                        children = view["children"]
                        assert (
                            children == row["recovery"]["children"]
                            and len(children) == 1
                        )
                        assert children[0]["phase"] == "interrupted_by_restart", (
                            children
                        )
                        assert children[0]["model"] == CHILD_MODEL
                        assert children[0]["model_provider"] == "qa-child"
                        (root / f"{backend}-providerless.json").write_text(
                            json.dumps(children)
                        )
                        assert any(
                            m["content"] == "RESUMED-OK" for m in history["messages"]
                        )
                        assert len(model.fixture.turns) == before_boot
                        print(f"{backend} providerless IPC history passed", flush=True)
                        continue
                    print(json.dumps(view), flush=True)
                    assert (
                        view["run"]["model"] == "parent-model"
                        and view["run"]["model_provider"] == "qa-parent"
                    )
                    assert row["recovery"]["run"] == view["run"]
                    assert (
                        len(view["children"]) == 1
                        and view["children"][0]["model"] == CHILD_MODEL
                    )
                    assert view["children"][0]["model_provider"] == "qa-child"
                    params = dict(
                        session_key=key,
                        incarnation=view["incarnation"],
                        revision=view["revision"],
                    )
                    assert len(model.models) == 3
                    if boot == 1:
                        assert (
                            view["reason"] == "model_unavailable"
                            and "continue" not in view["actions"]
                        )
                        rejected(rpc, params)
                        assert len(model.fixture.turns) == before_boot
                        assert len(model.models) == 3
                        continue
                    asyncio.run(paired_sessions(TlsGateway(port, tls), rpc, key))
                    receipt = (
                        web_resume(
                            TlsGateway(port, tls),
                            rpc,
                            home,
                            params,
                            binary,
                            env,
                            endpoint,
                        )
                        if backend == "file"
                        else rpc("agent.resume", params)
                    )
                    print(receipt, flush=True)
                    wait_for(lambda: len(model.models) > 3)
                    assert model.models[3:] == ["parent-model"], model.models
                    wait_for(
                        lambda: any(
                            m["content"] == "RESUMED-OK"
                            for m in rpc("chat.history", {"session_key": key})[
                                "messages"
                            ]
                        )
                    )
                    assert model.models[3:] == ["parent-model"]
                    assert receipt["status"] == "resumed"
                    rejected(rpc, params)
                    assert view["children"][0]["phase"] == "interrupted_by_restart"
                    assert view["children"][0]["parent_run_id"] == view["run"]["run_id"]
                    assert view["run"]["memory_mode"] == "off"
                    assert view["run"]["session_mode"] == "work"
                    assert view["children"][0]["session_mode"] == "work"
                    assert model.models[3:] == ["parent-model"]
                    expected_providers = {
                        "parent-model": "qa-parent",
                        CHILD_MODEL: "qa-child",
                    }
                    assert [r["provider"] for r in model.requests] == [
                        expected_providers[name] for name in model.models
                    ], model.requests
                    assert (
                        model.requests[0] == model.requests[-1]
                        and model.requests[-1]["stream"] is True
                    ), model.requests
                    (root / f"{backend}.json").write_text(
                        json.dumps(
                            dict(
                                view=view,
                                receipt=receipt,
                                requests=model.models,
                                calls=model.requests,
                            )
                        )
                    )
                    model.hold = True
                    model.release.clear()
                    sent = rpc(
                        "chat.send", {"message": "Hold for user stop", "mode": "work"}
                    )
                    wait_for(lambda: len(model.models) > 4)
                    result = rpc(
                        "chat.abort",
                        {"run_id": sent["run_id"], "session_key": sent["session_key"]},
                    )
                    assert result["aborted"]
                    model.release.set()
                    wait_for(
                        lambda: (
                            not rpc(
                                "chat.history", {"session_key": sent["session_key"]}
                            )["active_run"]
                        )
                    )
                    assert (
                        "continue"
                        not in rpc(
                            "chat.history", {"session_key": sent["session_key"]}
                        )["session"]["recovery"]["actions"]
                    )
                    model.hold = False
                    model.approval = True
                    check_approval(rpc)
                    print(
                        f"{backend} restart, model binding, repeated confirmation and stop passed",
                        flush=True,
                    )


def gateway(root):
    if "CONTINUITY_PANEL_WEB" not in os.environ:
        subprocess.run(
            [
                "nsh",
                "package",
                "--target",
                "web",
                "-o",
                root / "web",
                "interfaces/panel",
            ],
            cwd=REPO,
            check=True,
            timeout=1800,
        )
    with tempfile.TemporaryDirectory(prefix="aleph-recovery-test-") as directory:
        installed(root, Path(directory).resolve())


def installed(root, bundle):
    target = REPO / "target"
    binary = Path(shutil.copy2(target / "debug" / "aleph-server", bundle))
    worker = Path(
        os.environ.get(
            "CONTINUITY_COMPANION", target / "debug" / "aleph-subagents-provider"
        )
    )
    provider = stage(bundle, worker, "qa-v1")
    select_default(provider.parent.parent, "qa-v1")
    model = SimpleNamespace(fixture=Model(), ports={})
    with ExitStack() as servers:
        for name in ("parent", "child", "other"):
            endpoint = servers.enter_context(
                ThreadingHTTPServer(("127.0.0.1", 0), ControlledModel)
            )
            endpoint.state, endpoint.provider = model, f"qa-{name}"
            model.ports[name] = endpoint.server_port
            threading.Thread(target=endpoint.serve_forever, daemon=True).start()
            servers.callback(endpoint.shutdown)
        for backend in ("file", "sqlite"):
            exercise(binary, backend, root, model)
