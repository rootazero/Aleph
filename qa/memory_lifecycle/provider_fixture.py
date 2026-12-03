"""Synthetic Anthropic SSE protocol used by the Memory lifecycle fixture."""

import json
import threading
import time
from http.server import BaseHTTPRequestHandler

REQUEST_LOG = ""

T0 = time.monotonic()
_lock = threading.Lock()
_n = [0]


def log(*a):
    print(f"{time.monotonic() - T0:7.2f}s [mock-provider]", *a, flush=True)


def sse(payload):
    return f"event: {payload['type']}\ndata: {json.dumps(payload)}\n\n".encode()


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        try:
            self._do_post()
        except (BrokenPipeError, ConnectionResetError):
            log("client disconnected mid-response")

    def _do_post(self):
        n = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(n) or b"{}")
        model = body.get("model", "?")
        with _lock:
            _n[0] += 1
            seq = _n[0]
            if REQUEST_LOG:
                with open(REQUEST_LOG, "a") as fh:
                    fh.write(json.dumps({"seq": seq, "model": model}) + "\n")
        log(f"probe #{seq} model={model!r} stream={bool(body.get('stream'))}")

        if not body.get("stream"):
            payload = {
                "id": f"msg_{seq}",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{"type": "text", "text": "pong"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 4, "output_tokens": 1},
            }
            raw = json.dumps(payload).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()

        def chunk(b):
            self.wfile.write(f"{len(b):X}\r\n".encode() + b + b"\r\n")
            self.wfile.flush()

        chunk(
            sse(
                {
                    "type": "message_start",
                    "message": {
                        "id": f"msg_{seq}",
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [],
                        "stop_reason": None,
                        "stop_sequence": None,
                        "usage": {"input_tokens": 4, "output_tokens": 1},
                    },
                }
            )
        )
        chunk(
            sse(
                {
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""},
                }
            )
        )
        chunk(
            sse(
                {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": "pong"},
                }
            )
        )
        chunk(sse({"type": "content_block_stop", "index": 0}))
        chunk(
            sse(
                {
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn", "stop_sequence": None},
                    "usage": {"output_tokens": 1},
                }
            )
        )
        chunk(sse({"type": "message_stop"}))
        chunk(b"")
