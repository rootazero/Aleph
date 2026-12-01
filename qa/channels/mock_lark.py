#!/usr/bin/env python3
"""Stand-in for the Feishu/Lark Open Platform, for real-machine channel QA.

`FeishuConfig.domain` accepts an arbitrary URL (`base_url()`'s `custom` arm),
so the channel can be pointed here and `start()` runs its *real* code path:
fetch an app access token, fetch bot info, latch the bot's open_id, spawn the
refresher, bring up the webhook server. Nothing about the channel is stubbed —
only the far end of the socket is.

That matters because the alternative evidence for "feishu is wired" is a boot
line saying a channel was constructed, and construction is exactly the half
that was never broken. What had never run was `start()`.

Every request is appended to an observations file, one JSON object per line,
so the fixture can assert on what the channel actually *sent* rather than on
what its logs say it did.

# Error injection

`POST /__inject` queues canned failures for a path, so the fixture can drive
the paths a happy-path mock structurally cannot reach: a throttle, a refusal, a
gateway page where JSON was expected. Those were the last uncovered half of
this channel — the note in `feishu_inbound/crypto.rs` says so in as many words
("what this still does not cover, and cannot without an app credential: how the
client behaves against a live 429 or a live permission error") — and they are
exactly the paths where the client used to be wrong: a throttle that Lark
reports on its legacy 400 shape never became `FeishuSendError::RateLimited`, so
`ChannelRegistry` never retried it and the reply was dropped in silence.

    POST /__inject {"path": "/open-apis/im/v1/messages", "times": 2,
                    "status": 400, "headers": {"x-ogw-ratelimit-reset": "1"},
                    "body": {"code": 99991400, "msg": "request trigger frequency limit"}}

Directives are consumed one per matching request, oldest first; when the queue
for a path empties the mock goes back to answering normally. That is what lets
one assertion span "rejected twice, then accepted" — a fixed failure could only
ever prove the client gives up.

`POST /__ws_events` queues base64-encoded protobuf frames for the next binary
WebSocket session. Endpoint, WebSocket heartbeat/ack, and REST effects appear
in the same observations file. The mock never records application credentials.

Usage:  mock_lark.py <port> <observations-path>
"""
import base64
import hashlib
import json
import struct
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

_lock = threading.Lock()

# path -> [directive, ...], consumed oldest-first.
_injected = {}
_ws_events = []
_WS_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
_WS_CONFIG = {"PingInterval": 1, "ReconnectCount": 4, "ReconnectInterval": 1, "ReconnectNonce": 0}


def read_varint(iterator):
    value = 0
    for shift in range(0, 70, 7):
        byte = next(iterator)
        value |= (byte & 127) << shift
        if byte < 128:
            return value
    raise ValueError("oversized protobuf varint")


def protobuf_fields(payload):
    iterator = iter(payload)
    while True:
        try:
            key = read_varint(iterator)
        except StopIteration:
            return
        tag, wire = key >> 3, key & 7
        if wire == 0:
            yield tag, read_varint(iterator)
        elif wire == 2:
            length = read_varint(iterator)
            if length > 1048576:
                raise ValueError("oversized protobuf field")
            yield tag, bytes(next(iterator) for _ in range(length))
        else:
            raise ValueError("unexpected protobuf wire type")


def varint(value):
    data = bytearray()
    while value > 127:
        data.append((value & 127) | 128)
        value >>= 7
    data.append(value)
    return bytes(data)


def field(tag, payload):
    return varint((tag << 3) | 2) + varint(len(payload)) + payload


def binary_pong():
    return bytes((8, 0, 16, 0, 24, 47, 32, 0)) + field(5, field(1, b"type") + field(2, b"pong")) + field(8, json.dumps(_WS_CONFIG).encode())


def record(method, path, body, injected=None):
    """Append one observation.

    `injected` carries the status this request was *answered* with when a
    directive fired. The assertions need it because the request itself looks
    identical either way — without it "the client retried after a throttle" and
    "the client sent three unrelated messages" are the same observation.
    """
    entry = {"method": method, "path": path, "body": body}
    if injected is not None:
        entry["injected_status"] = injected
    with _lock, open(OBS_PATH, "a") as fh:
        fh.write(json.dumps(entry) + "\n")


def take_injection(path, body):
    """Pop the next queued failure for `path`, if any."""
    with _lock:
        queue = _injected.get(path)
        if not queue:
            return None
        for index, directive in enumerate(queue):
            message_type = directive.get("message_type")
            if message_type is None or isinstance(body, dict) and body.get("msg_type") == message_type:
                return queue.pop(index)
    return None


def queue_injection(directive):
    times = int(directive.get("times", 1))
    path = directive["path"]
    with _lock:
        _injected.setdefault(path, []).extend([directive] * times)


def pending_injections():
    with _lock:
        return {k: len(v) for k, v in _injected.items() if v}


def reset_injections():
    """Drop every queued directive and report what was dropped.

    Cases must not inherit each other's leftovers. A case that ends with
    directives still queued has already failed; carrying them forward makes the
    *next* case answer a throttle it never asked for, so one regression prints
    as several unrelated ones and the first real cause is buried.
    """
    with _lock:
        left = {k: len(v) for k, v in _injected.items() if v}
        _injected.clear()
    return left


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_a):  # keep the fixture's stdout readable
        pass

    def _reply(self, payload, status=200, headers=None, raw_body=None):
        raw = raw_body.encode() if raw_body is not None else json.dumps(payload).encode()
        self.send_response(status)
        ctype = "application/json; charset=utf-8" if raw_body is None else "text/html"
        self.send_header("Content-Type", ctype)
        for k, v in (headers or {}).items():
            self.send_header(k, str(v))
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _serve_injection(self, path, method, body):
        """Answer with a queued failure if one is due. Returns True if it fired."""
        directive = take_injection(path, body)
        if directive is None:
            return False
        status = int(directive.get("status", 500))
        record(method, path, body, injected=status)
        time.sleep(directive.get("delay_seconds", 0))
        self._reply(
            directive.get("body"),
            status=status,
            headers=directive.get("headers"),
            raw_body=directive.get("raw_body"),
        )
        return True

    def _read_body(self):
        n = int(self.headers.get("Content-Length") or 0)
        if not n:
            return None
        raw = self.rfile.read(n)
        try:
            return json.loads(raw)
        except Exception:
            return {"_raw": raw.decode("utf-8", "replace")}

    def _write_ws(self, opcode, payload):
        size = len(payload)
        length = bytes((size,)) if size < 126 else (b"\x7e" + struct.pack("!H", size) if size < 65536 else b"\x7f" + struct.pack("!Q", size))
        self.wfile.write(bytes((0x80 | opcode,)) + length + payload)
        self.wfile.flush()
    def _read_ws(self):
        header = self.rfile.read(2)
        if len(header) != 2 or not header[1] & 128:
            raise EOFError()
        size = header[1] & 127
        if size in (126, 127):
            size = struct.unpack("!H" if size == 126 else "!Q", self.rfile.read(2 if size == 126 else 8))[0]
        if size > 1048576:
            raise ValueError("oversized WebSocket frame")
        mask = self.rfile.read(4)
        payload = self.rfile.read(size)
        if len(mask) != 4 or len(payload) != size:
            raise EOFError()
        return header[0] & 15, bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    def _serve_ws(self):
        key = self.headers.get("Sec-WebSocket-Key")
        if self.headers.get("Upgrade", "").lower() != "websocket" or not key or self.path != "/__lark_ws?device_id=mock-device&service_id=47":
            return self._reply({"code": 400}, status=400)
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode() + _WS_GUID).digest()).decode())
        self.end_headers()
        self.close_connection = True
        record("WS", "/__lark_ws", {"type": "connected"})
        try:
            with _lock:
                frames = list(_ws_events)
                _ws_events.clear()
            for payload in frames:
                self._write_ws(2, payload)
            while True:
                opcode, payload = self._read_ws()
                if opcode == 8:
                    self._write_ws(8, payload)
                    return
                if opcode == 9:
                    self._write_ws(10, payload)
                    continue
                if opcode != 2:
                    continue
                fields = list(protobuf_fields(payload))
                headers = {}
                for tag, value in fields:
                    if tag == 5:
                        pair = dict(protobuf_fields(value))
                        headers[pair[1].decode()] = pair[2].decode()
                values = dict(fields)
                if headers.get("type") == "ping" and values.get(4) == 0:
                    record("WS", "/__lark_ws", {"type": "ping", "service": values.get(3)})
                    self._write_ws(2, binary_pong())
                elif "biz_rt" in headers:
                    record("WS", "/__lark_ws", {"type": "ack", "sequence": values.get(1), "headers": headers, "response": json.loads(values[8])})
        except (EOFError, OSError, ValueError, KeyError, RuntimeError, struct.error):
            pass
        finally:
            record("WS", "/__lark_ws", {"type": "closed"})
    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/__lark_ws":
            return self._serve_ws()
        if path == "/__observations":
            try:
                with open(OBS_PATH) as fh:
                    body = fh.read()
            except FileNotFoundError:
                body = ""
            raw = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return
        if path == "/__pending":
            raw = json.dumps(pending_injections()).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return
        if self._serve_injection(path, "GET", None):
            return
        record("GET", path, None)
        if path == "/open-apis/bot/v3/info":
            # `BotInfo` only reads app_name and open_id; open_id is latched into
            # the channel and used to decide whether a group mention is at us.
            self._reply({
                "code": 0,
                "msg": "ok",
                "bot": {"app_name": "Aleph QA Bot", "open_id": "ou_qa_bot"},
            })
            return
        self._reply({"code": 0, "msg": "ok", "data": {}})

    def _card_mutation(self, method, suffix):
        path = self.path.split("?", 1)[0]
        if not path.startswith("/open-apis/cardkit/v1/cards/") or not path.endswith(suffix):
            return self._reply({"code": 404}, status=404)
        body = self._read_body()
        if self._serve_injection(path, method, body):
            return
        record(method, path, body)
        self._reply({"code": 0, "data": {}})

    def do_PATCH(self):
        self._card_mutation("PATCH", "/settings")

    def do_PUT(self):
        self._card_mutation("PUT", "/content")

    def do_POST(self):
        path = self.path.split("?", 1)[0]
        body = self._read_body()
        if path == "/__reset":
            raw = json.dumps(reset_injections()).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return
        if path == "/__inject":
            # Directives are not recorded as observations: they are the
            # fixture's own traffic, and counting them would make every
            # "how many calls did the channel make" assertion off by one.
            for directive in body if isinstance(body, list) else [body]:
                queue_injection(directive)
            self._reply({"queued": pending_injections()})
            return
        if path == "/__ws_events":
            try:
                frames = [base64.b64decode(encoded, validate=True) for encoded in body]
            except (TypeError, ValueError):
                return self._reply({"code": 400}, status=400)
            if len(frames) > 64 or sum(map(len, frames)) > 1048576:
                return self._reply({"code": 400}, status=400)
            with _lock:
                _ws_events[:] = frames
            return self._reply({"queued": len(frames)})
        if path == "/callback/ws/endpoint":
            if (not isinstance(body, dict) or set(body) != {"AppID", "AppSecret"}
                    or not all(isinstance(value, str) and value for value in body.values())
                    or self.headers.get("Authorization")):
                record("POST", path, {"valid": False})
                return self._reply({"code": 400}, status=400)
            if self._serve_injection(path, "POST", {"valid": True}):
                return
            record("POST", path, {"valid": True})
            url = f"ws://127.0.0.1:{self.server.server_port}/__lark_ws?device_id=mock-device&service_id=47"
            return self._reply({"code": 0, "data": {"URL": url, "ClientConfig": _WS_CONFIG}})
        observation = body
        if path == "/open-apis/auth/v3/app_access_token/internal" and isinstance(body, dict):
            observation = {"app_id": body.get("app_id"), "secret_present": bool(body.get("app_secret"))}
        if self._serve_injection(path, "POST", observation):
            return
        record("POST", path, observation)
        if path == "/open-apis/auth/v3/app_access_token/internal":
            # `TokenManager::refresh_token` reads code / app_access_token /
            # expire. A short expiry would make the refresher fire mid-run and
            # add noise; 7200 is what the real API returns.
            self._reply({
                "code": 0,
                "msg": "ok",
                "app_access_token": "mock-app-access-token",
                "expire": 7200,
            })
            return
        if path == "/open-apis/cardkit/v1/cards":
            # `create_streaming_card` reads data.card_id. Answering it is what
            # lets the streaming emitter get past its first call — and a
            # request landing here at all is the only observable that
            # `try_create_feishu_emitter` returned `Some`.
            self._reply({
                "code": 0,
                "msg": "ok",
                "data": {"card_id": "card_qa_" + uuid.uuid4().hex},
            })
            return
        if path == "/open-apis/im/v1/images":
            return self._reply({"code": 0, "msg": "ok", "data": {"image_key": "img_qa_1"}})
        if path == "/open-apis/im/v1/messages" or (path.startswith("/open-apis/im/v1/messages/") and path.endswith("/reply")):
            self._reply({
                "code": 0,
                "msg": "ok",
                "data": {"message_id": "om_qa_reply_1"},
            })
            return
        self._reply({"code": 0, "msg": "ok", "data": {}})


if __name__ == "__main__":
    PORT = int(sys.argv[1])
    OBS_PATH = sys.argv[2]
    open(OBS_PATH, "w").close()
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    print(f"mock lark on 127.0.0.1:{PORT}, observations -> {OBS_PATH}", flush=True)
    srv.serve_forever()
