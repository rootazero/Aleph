#!/usr/bin/env python3
"""Real-machine driver for the MCP server face (spec §3.7, QA §6).

    drive.py <stage> <gateway_port> <expose-csv> [lan_ip]

Every assertion reads a WIRE effect — a status code, a header, a JSON-RPC body,
an SSE frame — never "the call returned". `Ledger` prints PASS/FAIL as it goes
so a run that dies half-way still shows what was settled.

`list_changed`, `cold_wasm` and `auth` open a WebSocket only for the RPCs
that have no HTTP face (plugin toggling, fetching the shared token). `deny` opens
none on purpose: a loopback WS client is an operator surface, and the claim is
about what happens when there is none.
"""
import asyncio
import csv
import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from queue import Empty, Queue

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "browser_managed"))
from qa_rpc import Ledger  # noqa: E402

import websockets  # noqa: E402

STAGE = sys.argv[1]
PORT = int(sys.argv[2])
EXPOSE = [n for n in sys.argv[3].split(",") if n]
LAN_IP = sys.argv[4] if len(sys.argv) > 4 else ""
LOCAL = f"http://127.0.0.1:{PORT}"
WS = f"ws://127.0.0.1:{PORT}/ws"
SUPPORTED = ["2025-11-25", "2025-06-18", "2025-03-26"]
L = Ledger()


class Mcp:
    """One MCP client over Streamable HTTP. Holds the session id once
    `initialize` mints it and sends it on every later request."""

    def __init__(self, base, bearer=None):
        self.base, self.bearer, self.session, self.n = base, bearer, None, 0
        # Set by every `request()` so callers can read the most recent
        # response's headers / status / body — `initialize()` only returns
        # the session id, but the auth stage needs the response headers
        # (e.g. WWW-Authenticate on a 401) to make its assertions.
        self.last_headers = {}

    def _headers(self, extra=None):
        h = {"content-type": "application/json", "accept": "application/json, text/event-stream"}
        if self.bearer:
            h["authorization"] = f"Bearer {self.bearer}"
        if self.session:
            h["mcp-session-id"] = self.session
        h.update(extra or {})
        return h

    def request(self, method, body=None, headers=None, timeout=45):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.base + "/mcp", data=data, method=method, headers=self._headers(headers))
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                raw = r.read()
                self.last_headers = {k.lower(): v for k, v in r.headers.items()}
                return r.status, self.last_headers, (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                parsed = json.loads(raw) if raw else None
            except ValueError:
                parsed = raw.decode(errors="replace")
            self.last_headers = {k.lower(): v for k, v in e.headers.items()}
            return e.code, self.last_headers, parsed

    def call(self, method, params=None, id=None):
        self.n += 1
        msg = {"jsonrpc": "2.0", "id": self.n if id is None else id, "method": method}
        if params is not None:
            msg["params"] = params
        return self.request("POST", msg)

    def notify(self, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        return self.request("POST", msg)

    def initialize(self, version="2025-03-26", client="qa-mcp-face"):
        st, hd, body = self.call("initialize", {
            "protocolVersion": version, "capabilities": {},
            "clientInfo": {"name": client, "version": "0"}})
        sid = hd.get("mcp-session-id")
        if st == 200 and sid:
            self.session = sid
        return st, sid, body

    def tools(self):
        st, _, body = self.call("tools/list", {})
        return st, body, {t["name"]: t for t in (body or {}).get("result", {}).get("tools", [])}

    def sse(self):
        """Read list_changed frames on a thread and timestamp their receipt."""
        notifications, eof, stop = Queue(), threading.Event(), threading.Event()
        req = urllib.request.Request(self.base + "/mcp", method="GET", headers=self._headers({"accept": "text/event-stream"}))
        resp = urllib.request.urlopen(req, timeout=120)
        status = resp.status

        def pump():
            try:
                while not stop.is_set():
                    line = resp.readline()
                    received_ns = time.perf_counter_ns()
                    if not line:
                        eof.set()
                        break
                    if line.startswith(b"data:"):
                        frame = json.loads(line[5:])
                        if (frame.get("jsonrpc") == "2.0" and "id" not in frame
                                and frame.get("method") == "notifications/tools/list_changed"):
                            notifications.put(received_ns)
            except (OSError, ValueError) as e:
                print(f"SSE reader: {e}", file=sys.stderr, flush=True)

        t = threading.Thread(target=pump, daemon=True)
        t.start()

        def close():
            stop.set()
            try:
                resp.close()
            except Exception:  # noqa: BLE001
                pass

        return status, notifications, eof, close


def check_list_changes(label, notifications, expected, started_ns=None):
    receipts = []
    timed_out = False
    if expected:
        try:
            receipts.append(notifications.get(timeout=10))
        except Empty:
            timed_out = True

    quiet_deadline = time.perf_counter() + 0.3
    while (remaining := quiet_deadline - time.perf_counter()) > 0:
        try:
            receipts.append(notifications.get(timeout=remaining))
        except Empty:
            break

    metrics = {"notifications": len(receipts),
               "timeouts": int(timed_out),
               "extra": max(0, len(receipts) - expected)}
    if started_ns is not None and receipts:
        metrics["latency_ms"] = round((receipts[0] - started_ns) / 1_000_000, 3)
    L.check(label, not timed_out and len(receipts) == expected
            and metrics.get("latency_ms", 0) >= 0, json.dumps(metrics))


async def ws_rpc(method, params):
    async with websockets.connect(WS, max_size=None, ping_interval=None) as ws:
        n = 0

        async def call(m, p):
            nonlocal n
            n += 1
            await ws.send(json.dumps({"jsonrpc": "2.0", "id": n, "method": m, "params": p}))
            while True:
                msg = json.loads(await ws.recv())
                if msg.get("id") == n:
                    return msg

        await call("connect", {"client": "qa-mcp-face", "version": "1"})
        return await call(method, params)


def rpc(method, params):
    return asyncio.run(ws_rpc(method, params))


def text_of(body):
    try:
        return body["result"]["content"][0]["text"]
    except (KeyError, IndexError, TypeError):
        return json.dumps(body)[:400]


# ── stages ─────────────────────────────────────────────────────────────────

def stage_handshake():
    for v in SUPPORTED:
        c = Mcp(LOCAL)
        st, sid, body = c.initialize(v)
        r = (body or {}).get("result", {})
        L.check(f"initialize {v}: 200 with a session id", st == 200 and bool(sid), f"status={st} sid={sid}")
        L.check(f"initialize {v}: protocolVersion echoed", r.get("protocolVersion") == v, json.dumps(r)[:200])
        L.check(f"initialize {v}: capabilities is exactly tools.listChanged",
                r.get("capabilities") == {"tools": {"listChanged": True}}, json.dumps(r.get("capabilities")))
        L.check(f"initialize {v}: serverInfo.name == aleph", r.get("serverInfo", {}).get("name") == "aleph")
        st, _, _ = c.notify("notifications/initialized")
        L.check(f"{v}: notifications/initialized is 202", st == 202, f"status={st}")
        st, _, body = c.call("ping", {}, id="ping-1")
        L.check(f"{v}: ping answers {{}} and echoes the string id",
                st == 200 and body.get("result") == {} and body.get("id") == "ping-1", json.dumps(body)[:200])
        st, _, _ = c.request("DELETE")
        L.check(f"{v}: DELETE ends the session", st == 200, f"status={st}")

    c = Mcp(LOCAL)
    st, sid, body = c.initialize("1999-01-01")
    L.check("an unsupported version is answered with 2025-11-25",
            st == 200 and body["result"]["protocolVersion"] == "2025-11-25", json.dumps(body)[:200])
    st, _, body = Mcp(LOCAL).call("tools/list", {})
    L.check("a request without a session is 400", st == 400, f"status={st}")
    c2 = Mcp(LOCAL)
    c2.session = "00000000-0000-0000-0000-000000000000"
    st, _, _ = c2.call("tools/list", {})
    L.check("an unknown session is 404", st == 404, f"status={st}")


def stage_tools():
    c = Mcp(LOCAL)
    st, _, _ = c.initialize("2025-06-18")
    L.check("initialize", st == 200)
    st, body, tools = c.tools()
    L.check("tools/list is 200", st == 200, f"status={st}")
    strangers = sorted(set(tools) - set(EXPOSE))
    L.check("tools/list ⊆ expose", not strangers, f"not in expose: {strangers}")
    for name in ("grep", "file_read", "agent_list"):
        L.check(f"{name} is listed with an object inputSchema",
                tools.get(name, {}).get("inputSchema", {}).get("type") == "object",
                json.dumps(tools.get(name))[:200])
    L.check("bash is NOT listed", "bash" not in tools)
    st, _, body = c.call("tools/call", {"name": "agent_list", "arguments": {}})
    r = (body or {}).get("result", {})
    L.check("agent_list returns a text content block, isError false",
            st == 200 and r.get("isError") is False and r.get("content", [{}])[0].get("type") == "text",
            json.dumps(body)[:300])
    L.check("the text names the main agent", "main" in text_of(body), text_of(body)[:200])


def stage_exposure():
    name = "code_worker_status"
    c = Mcp(LOCAL)
    status, session, _ = c.initialize()
    L.check("initialize returns an MCP session", status == 200 and bool(session))
    config = rpc("config.get", {"section": "mcp_server"}).get("result", {})
    defaults = config.get("expose", [])
    status, _, tools = c.tools()
    L.check("default tools/list stays within the effective allowlist",
            status == 200 and "agent_list" in tools and tools.keys() <= set(defaults), sorted(tools))
    L.check("worker status is absent from default config and discovery",
            name not in defaults and name not in tools, sorted(defaults))

    args = {"name": name, "arguments": {"operation_id": "qa-mcp-exposure"}}
    status, _, body = c.call("tools/call", args)
    L.check("default worker call is rejected at the exposure boundary",
            status == 200 and (body or {}).get("error", {}).get("code") == -32602, body)

    reply = rpc("config.patch", {"path": "mcp_server", "patch": {"expose": sorted(set(defaults) | {name})}})
    L.check("config.patch applies explicit exposure live",
            "mcp_server.expose" in reply.get("result", {}).get("live_applied", []), reply)
    status, _, explicit = c.tools()
    L.check("explicit exposure adds only worker status",
            status == 200 and explicit.keys() == tools.keys() | {name}, sorted(explicit))

    status, _, body = c.call("tools/call", {"name": "agent_list", "arguments": {}})
    L.check("an ordinary default tool remains callable",
            status == 200 and (body or {}).get("result", {}).get("isError") is False, body)
    status, _, body = c.call("tools/call", args)
    L.check("explicit exposure still requires an admitted Code turn",
            status == 200 and (body or {}).get("result", {}).get("isError") is True
            and "Code Mode requires an admitted Code session turn" in text_of(body), body)


def stage_auth():
    if not LAN_IP:
        print("SKIP  auth: no non-loopback address on this host (every remote assertion is UNRUN, not PASS)")
        return
    remote = f"http://{LAN_IP}:{PORT}"
    # Pre-flight: a host with a non-loopback address can still be unable to
    # reach it from itself (macOS application firewall refuses inbound
    # connections to the unsigned debug binary; dual-NIC hosts route the
    # self-connection out a dead interface, so the TCP handshake succeeds but
    # the HTTP request hangs). In that case every remote assertion is UNRUN,
    # not PASS — SKIP rather than fail.
    try:
        with urllib.request.urlopen(f"{remote}/health", timeout=5) as r:
            r.read()
    except urllib.error.HTTPError:
        pass  # the server answered (reachable); the real assertions follow
    except (urllib.error.URLError, TimeoutError, OSError) as e:
        print(f"SKIP  auth: cannot reach {remote} ({e.__class__.__name__}); "
              "every remote assertion is UNRUN, not PASS")
        return
    c_no_bearer = Mcp(remote)
    st, _, _ = c_no_bearer.initialize()
    L.check("remote without a bearer is 401", st == 401, f"status={st}")
    L.check("…with WWW-Authenticate: Bearer",
            c_no_bearer.last_headers.get("www-authenticate", "").startswith("Bearer"),
            str(c_no_bearer.last_headers.get("www-authenticate")))
    c_bad = Mcp(remote, bearer="aleph-not-a-token")
    st, _, _ = c_bad.initialize()
    L.check("remote with a wrong bearer is 401", st == 401, f"status={st}")

    cur = rpc("gateway.token.current", {})
    token = (cur.get("result") or {}).get("token")
    if not token:
        token = rpc("gateway.token.rotate", {})["result"]["token"]
    L.check("a shared gateway token exists", bool(token))
    c = Mcp(remote, bearer=token)
    st, sid, body = c.initialize()
    L.check("remote with the shared token is admitted with a session", st == 200 and bool(sid), f"status={st} body={json.dumps(body)[:200]}")
    st, _, tools = c.tools()
    L.check("…and can list tools", st == 200 and bool(tools), f"status={st} n={len(tools)}")
    st, sid, _ = Mcp(LOCAL).initialize()
    L.check("loopback still needs nothing", st == 200 and bool(sid), f"status={st}")


def stage_list_changed():
    c = Mcp(LOCAL)
    st, _, _ = c.initialize("2025-11-25")
    L.check("initialize", st == 200)
    st, _, tools = c.tools()
    L.check("tools/list includes the exposed plugin tool only",
            st == 200 and "qa_mcp_probe" in tools and "qa_mcp_hidden" not in tools, sorted(tools))
    sse_status, notifications, eof, close = c.sse()
    L.check("GET /mcp opens an event stream", sse_status == 200, f"status={sse_status}")

    def toggle(action, plugin, changed):
        started_ns = time.perf_counter_ns()
        reply = rpc("tools.invoke", {"tool_name": "plugin_manage",
                                     "arguments": {"action": action, "name": plugin}})
        data = reply.get("result", {}).get("result", {}).get("data", {})
        L.check(f"plugin_manage {action} {plugin} reports changed={changed}",
                data.get("ok") is True and data.get("changed") is changed
                and data.get("enabled") is (action == "enable"), json.dumps(data)[:300])
        return started_ns

    def apply_expose(names):
        started_ns = time.perf_counter_ns()
        reply = rpc("config.patch", {"path": "mcp_server", "patch": {"expose": names}})
        applied = reply.get("result", {}).get("live_applied", [])
        L.check("config.patch applies the MCP allowlist live",
                "mcp_server.expose" in applied, json.dumps(reply)[:300])
        return started_ns

    try:
        check_list_changes("initial snapshot stays quiet", notifications, 0)
        for action, enabled in (("disable", False), ("enable", True)):
            started_ns = toggle(action, "qa-mcp-probe", changed=True)
            check_list_changes(f"visible {action} sends one list_changed frame",
                               notifications, 1, started_ns)
            st, _, tools = c.tools()
            L.check(f"tools/list reflects {action}",
                    st == 200 and ("qa_mcp_probe" in tools) is enabled, sorted(tools))

        toggle("enable", "qa-mcp-probe", changed=False)
        check_list_changes("repeated enable stays quiet", notifications, 0)
        toggle("disable", "qa-mcp-hidden", changed=True)
        check_list_changes("unexposed transition stays quiet", notifications, 0)
        st, _, after_hidden = c.tools()
        L.check("unexposed transition leaves tools/list unchanged",
                st == 200 and after_hidden == tools, sorted(after_hidden))

        started_ns = toggle("disable", "qa-mcp-probe", changed=True)
        expose = [name for name in EXPOSE if name != "qa_mcp_probe"]
        apply_expose(expose)
        check_list_changes("plugin and allowlist removal send one list_changed frame",
                           notifications, 1, started_ns)
        st, _, tools = c.tools()
        L.check("tools/list reflects both removals",
                st == 200 and "qa_mcp_probe" not in tools, sorted(tools))

        started_ns = apply_expose([name for name in expose if name != "grep"])
        check_list_changes("subsequent allowlist change sends one list_changed frame",
                           notifications, 1, started_ns)
        st, _, tools = c.tools()
        L.check("tools/list reflects the subsequent allowlist change",
                st == 200 and "grep" not in tools, sorted(tools))
    finally:
        try:
            st, _, _ = c.request("DELETE")
            L.check("DELETE ends the SSE session", st == 200, f"status={st}")
            L.check("cancelled session closes the SSE stream", eof.wait(timeout=2))
        finally:
            close()


def stage_deny():
    c = Mcp(LOCAL)
    st, _, _ = c.initialize()
    L.check("initialize", st == 200)
    st, _, body = c.call("tools/call", {"name": "bash", "arguments": {"command": "id"}})
    err = (body or {}).get("error") or {}
    L.check("an unexposed tool is JSON-RPC -32602, not executed", st == 200 and err.get("code") == -32602, json.dumps(body)[:300])
    st, _, tools = c.tools()
    L.check("precondition: agent_delete is exposed AND registered on this host", "agent_delete" in tools, sorted(tools)[:30])
    t0 = time.time()
    st, _, body = c.call("tools/call", {"name": "agent_delete", "arguments": {"agent_id": "qa-no-such-agent"}})
    took = time.time() - t0
    r = (body or {}).get("result") or {}
    L.check("a confirmation-gated tool with no operator surface is isError:true", st == 200 and r.get("isError") is True, json.dumps(body)[:400])
    L.check("…and answered at once, not after a parked card", took < 5, f"took {took:.1f}s")
    L.check("…the reason says nobody was asked", "(Unavailable)" in text_of(body), text_of(body)[:300])
    L.check("…and names the Aleph Panel as where to grant it", "Aleph Panel" in text_of(body), text_of(body)[:300])


def stage_cold_wasm():
    visible = "qa_cold_probe"
    hidden = "qa_cold_hidden"
    c = Mcp(LOCAL)
    st, sid, _ = c.initialize("2025-11-25")
    L.check("initialize returns 200 with a session id", st == 200 and bool(sid), f"status={st}")
    st, _, _ = c.notify("notifications/initialized")
    L.check("notifications/initialized returns 202", st == 202, f"status={st}")

    def check_catalog(phase, exposed):
        st, _, tools = c.tools()
        L.check(f"{phase}: tools/list returns 200", st == 200, f"status={st}")
        L.check(f"{phase}: {visible} {'listed' if exposed else 'withdrawn'}",
                st == 200 and (visible in tools) is exposed, sorted(tools))
        L.check(f"{phase}: {hidden} excluded by the allowlist",
                st == 200 and hidden not in tools, sorted(tools))

    def check_refusal(name, reason):
        st, _, body = c.call("tools/call", {"name": name, "arguments": {}})
        error = (body or {}).get("error") or {}
        L.check(f"{reason}: tools/call returns JSON-RPC -32602",
                st == 200 and error.get("code") == -32602 and "result" not in body,
                f"status={st} body={body}")

    check_catalog("before first admitted call", exposed=True)
    check_refusal(hidden, "unexposed tool")
    call = {"name": visible, "arguments": {}}
    expected_content = [{"type": "text", "text": "cold-probe-ok"}]
    st, _, body = c.call("tools/call", call)
    result = (body or {}).get("result", {})
    L.check("first admitted call returns the real WASM guest's text with isError false",
            st == 200 and result.get("isError") is False
            and result.get("content") == expected_content,
            f"status={st} body={body}")
    check_catalog("after first admitted call", exposed=True)

    if timing_csv := os.environ.get("MCP_QA_TIMING_CSV"):
        warmup, sample_count = 15, 75
        samples = []
        for sample in range(warmup + sample_count):
            start = time.perf_counter_ns()
            st, _, body = c.call("tools/call", call)
            elapsed = time.perf_counter_ns() - start
            result = (body or {}).get("result", {})
            if st != 200 or result.get("isError") is not False or result.get("content") != expected_content:
                L.check("warmed tool call returns the real guest's text", False, f"status={st} body={body}")
                break
            if sample >= warmup:
                samples.append(elapsed)
        if len(samples) == sample_count:
            with open(timing_csv, "w", newline="") as file:
                writer = csv.writer(file)
                writer.writerow(["sample", "duration_ns"])
                writer.writerows(enumerate(samples, 1))

    reply = rpc("tools.invoke", {"tool_name": "plugin_manage",
                                 "arguments": {"action": "disable", "name": "qa-cold-probe"}})
    data = reply.get("result", {}).get("result", {}).get("data", {})
    L.check("plugin_manage disable reports changed=true and enabled=false",
            data.get("ok") is True and data.get("changed") is True and data.get("enabled") is False,
            json.dumps(data)[:300])
    check_catalog("after disable", exposed=False)
    check_refusal(visible, "disabled tool")


STAGES = {
    "handshake": stage_handshake,
    "tools": stage_tools,
    "exposure": stage_exposure,
    "auth": stage_auth,
    "list_changed": stage_list_changed,
    "deny": stage_deny,
    "cold_wasm": stage_cold_wasm,
}
STAGES[STAGE]()
sys.exit(len(L.failures))
