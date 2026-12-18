#!/usr/bin/env python3
"""Desktop IPC and paired Gateway, isolated profiles and loopback providers only."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
import shlex
import sys
import sqlite3
import tempfile
from threading import Barrier, Thread
import time

from auto_mode_gateway import (
    boot,
    desktop_profile,
    desktop_rpc,
    fixture_env,
    native_endpoint,
    stop_core,
    wait_state,
    write_config,
)
from gateway_network_access import SET, assert_state, edit
from model_usage_gateway import paired_web_rpc, Refused

MODELS = {
    "chat": ("openai", "gpt-5.2"),
    "responses": ("openai-responses", "gpt-5.2"),
    "claude": ("anthropic", "claude-sonnet-4-5"),
    "level": ("gemini", "gemini-3-flash-preview"),
    "budget": ("gemini", "gemini-2.5-flash"),
}


def response(protocol, model):
    text = "fixture answer"
    if protocol == "anthropic":
        return [
            (
                "message_start",
                {
                    "message": {
                        "role": "assistant",
                        "type": "message",
                        "id": "msg_qa",
                        "model": model,
                        "content": [],
                        "usage": {"input_tokens": 12, "output_tokens": 0},
                    }
                },
            ),
            (
                "content_block_start",
                {"index": 0, "content_block": {"type": "text", "text": ""}},
            ),
            (
                "content_block_delta",
                {"index": 0, "delta": {"type": "text_delta", "text": text}},
            ),
            ("content_block_stop", {"index": 0}),
            (
                "message_delta",
                {"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}},
            ),
            ("message_stop", {}),
        ]
    if protocol == "gemini":
        return [
            (
                None,
                {
                    "candidates": [
                        {
                            "index": 0,
                            "content": {"role": "model", "parts": [{"text": text}]},
                            "finishReason": "STOP",
                        }
                    ]
                },
            )
        ]
    if protocol == "openai-responses":
        return [
            (
                "response.created",
                {
                    "response": {
                        "id": "resp_qa",
                        "model": model,
                        "status": "in_progress",
                        "output": [],
                    }
                },
            ),
            (
                "response.output_text.delta",
                {"delta": text, "output_index": 0, "content_index": 0},
            ),
            (
                "response.completed",
                {
                    "response": {
                        "id": "resp_qa",
                        "model": model,
                        "status": "completed",
                        "output": [
                            {
                                "type": "message",
                                "id": "msg_qa",
                                "role": "assistant",
                                "content": [{"type": "output_text", "text": text}],
                            }
                        ],
                        "usage": {"input_tokens": 12, "output_tokens": 3},
                    }
                },
            ),
        ]
    base = {
        "id": "chatcmpl-qa",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": model,
    }
    return [
        (
            None,
            {
                **base,
                "choices": [
                    {"index": 0, "delta": {"role": "assistant", "content": text}}
                ],
            },
        ),
        (
            None,
            {**base, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
        ),
        (None, "[DONE]"),
    ]


@contextmanager
def mocks(output):
    from contextlib import ExitStack

    captures, urls = [], {}
    overlap = Barrier(2, timeout=12)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            name = self.server.provider
            if name == "chat":
                name = {
                    "responses.invalid": "responses",
                    "api.anthropic.com": "adaptive",
                }.get(self.headers["Host"].split(":")[0], name)
            protocol, model = MODELS[name]
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            marker = next(
                (
                    s
                    for s in (
                        "dual-ipc",
                        "dual-ws",
                        "fail-route",
                        "fail-limited",
                        "offline-turn",
                        "protocol-turn",
                    )
                    if s in json.dumps(body)
                ),
                None,
            )
            if marker and body.get("tools"):
                item = {
                    "provider": name,
                    "marker": marker,
                    "path": self.path.split("?")[0],
                    "body": body,
                }
                captures.append(item)
                with (output / "requests.jsonl").open("a") as log:
                    print(json.dumps(item), file=log)
                if marker in ("fail-route", "fail-limited") and name == "chat":
                    self.send_error(503, "fixture provider unavailable")
                    return
                if marker.startswith("dual-"):
                    overlap.wait()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for event, data in response(protocol, model):
                if event:
                    self.wfile.write(f"event: {event}\n".encode())
                    data["type"] = event
                value = data if isinstance(data, str) else json.dumps(data)
                self.wfile.write(f"data: {value}\n\n".encode())

    with ExitStack() as stack:
        for name in MODELS:
            server = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Handler))
            server.provider = name
            Thread(target=server.serve_forever, daemon=True).start()
            stack.callback(server.shutdown)
            urls[name] = f"http://127.0.0.1:{server.server_port}"
        yield captures, urls


def configure(home, port, urls):
    write_config(home, port, None, tls_enabled=True)
    config = home / "config.toml"
    text = config.read_text().replace(
        "[gateway]\n", "[gateway]\nnetwork_enabled = false\n"
    )
    text += f"""
[agents.defaults]
workspace_root = {json.dumps(str(home.parent / "workspaces"))}
agents_root = {json.dumps(str(home.parent / "agents"))}
[general]
default_provider = "chat"
[fallback_provider]
chain = ["claude"]
max_retries = 0
"""
    # Only the native Anthropic host admits adaptive effort. Route mock HTTP
    # requests through a non-forwarding proxy inside a loopback-only sandbox.
    for name, (protocol, model) in MODELS.items():
        url = {
            "chat": "http://chat.invalid",
            "responses": "http://responses.invalid",
            "adaptive": "http://api.anthropic.com",
        }.get(name, urls[name])
        text += f'''
[providers.{name}]
enabled = true
verified = true
protocol = "{protocol}"
base_url = "{url}"
api_key = "qa-dummy-not-a-real-key"
models = ["{model}"]
[[providers.{name}.model_defs]]
id = "{model}"
reasoning = true
max_output_tokens = 32768
'''
        if protocol.startswith("openai"):
            text += f"[providers.{name}.model_defs.compat]\nsupports_reasoning_effort = true\n"
    config.write_text(text)


@contextmanager
def launch(binary, home, output, name):
    with (
        tempfile.TemporaryDirectory(prefix="tl-", dir="/tmp") as temp,
        boot(
            binary,
            home,
            output,
            name,
            "--desktop-ipc-auto",
            "--desktop-local",
            "--desktop-shutdown-stdin",
            tmpdir=temp,
        ) as (process, _),
    ):
        try:
            with desktop_rpc(
                native_endpoint(binary, home, process), name="thinking-qa"
            ) as local:
                wait_state(local, "disabled")
                yield local
        finally:
            if process.poll() is None:
                stop_core(process)


def toggle(call, port, enabled):
    before = "disabled" if enabled else "ready"
    item = assert_state(wait_state(call, before), not enabled, not enabled, before)
    result = call(
        SET, {**edit(item, enabled), "idempotency_key": f"thinking-qa-{enabled}"}
    )
    assert result["outcome"] == "applied", result
    wait_state(call, "ready" if enabled else "disabled")
    with socket.socket() as sock:
        sock.settimeout(1)
        assert (sock.connect_ex(("127.0.0.1", port)) == 0) == enabled


def new(call):
    return call("session.create", {})["session_key"]


def read(call, key=None, **params):
    return call("thinking.get", {**({"session_key": key} if key else {}), **params})


def write(call, key, view, operation):
    return call(
        "thinking.set" if "save_default" in operation else "sessions.patch",
        dict(
            session_key=key,
            revision=view["revision"],
            model_key=view["model_key"],
            operation=operation,
        ),
    )


def turn(call, captures, text, name=None):
    key = new(call)
    override = (
        {}
        if not name
        else {
            "model_override": {
                "kind": "qualified",
                "provider": name,
                "model": MODELS[name][1],
            }
        }
    )
    view = read(call, key, **override)
    print(text, name, view, flush=True)
    start = time.monotonic()
    sent = call(
        "chat.send",
        {
            "session_key": key,
            "mode": "chat",
            "stream": True,
            "message": text,
            **override,
        },
    )
    while time.monotonic() - start < 40:
        history = call("chat.history", {"session_key": key})
        if not history.get("active_run") and any(
            m.get("run_id") == sent["run_id"]
            and m["role"] == "assistant"
            and "fixture answer" in str(m)
            for m in history["messages"]
        ):
            break
        if (
            not history.get("active_run")
            and history["messages"]
            and time.monotonic() - start > 2
        ):
            raise AssertionError((text, name, history["messages"][-1:]))
        time.sleep(0.35)
    else:
        raise AssertionError(
            (text, name, history["messages"][-1:], [i["provider"] for i in captures])
        )
    assert read(call, key, **override)["requested"] == view["requested"]
    return {
        "run": sent["run_id"],
        "requested": view["requested"],
        "effective": view["effective"],
        "elapsed_ms": round(1000 * (time.monotonic() - start)),
    }


def exercise(binary, home, output, port, captures, endpoints):
    proof = {}
    with launch(binary, home, output, "desktop") as local:
        preview = read(local)
        assert preview["revision"] is None
        aliases = preview["legacy_choices"]
        assert {"default", "2", "think-hard", "high"} <= set(aliases)
        assert "bogus" not in aliases and ("5" in aliases) == (
            "xhigh" in preview["choices"]
        )
        key = new(local)
        initial = read(local, key)
        print("initial", initial, flush=True)
        assert initial["requested"] == "medium" and initial["can_save"]
        saved = write(local, key, initial, {"save_default": "low"})
        assert saved["source"] == "default"
        toggle(local, port, True)
        with closing(sqlite3.connect(home / "data" / "security.db")) as db, db:
            db.execute(
                "INSERT INTO users (user_id, display_name, role, status, created_at) "
                "VALUES ('u-second', 'QA', 'member', 'active', 1700000000)"
            )

        def paired(user):
            return paired_web_rpc(
                binary, home.parent, fixture_env(home), home, port, user
            )

        with paired("u-owner") as web, paired("u-second") as other:
            assert read(web, key) == saved
            second = new(other)
            own = read(other, second)
            assert own["requested"] == "medium", own
            assert (
                write(other, second, own, {"save_default": "medium"})["source"]
                == "default"
            )
            patch = write(local, key, saved, {"set_session": "high"})
            try:
                write(web, key, saved, "clear_session")
            except Refused as error:
                assert (
                    error.args[0]["code"] == -32031
                    and error.args[0]["data"]["current"] == patch
                ), error
            else:
                raise AssertionError("stale revision accepted")
            updated = write(web, key, patch, {"save_default": "high"})
            assert updated["source"] == "session" and read(local, key) == updated
            assert read(other, second)["requested"] == "medium"
            assert write(local, key, updated, "clear_session")["source"] == "default"
            proof["identities"] = [
                "shared owner",
                "isolated member",
                "stale write refused",
            ]
            with ThreadPoolExecutor(2) as pool:
                ipc = pool.submit(turn, local, captures, "dual-ipc")
                ws = pool.submit(turn, web, captures, "dual-ws")
                proof["parallel"] = [ipc.result(), ws.result()]
            for name in MODELS:
                proof[name] = turn(local, captures, "protocol-turn", name)
        toggle(local, port, False)
        proof["offline"] = turn(local, captures, "offline-turn")
    with launch(binary, home, output, "restart") as call:
        assert read(call, key)["requested"] == "high"
        proof["restart"] = read(call, new(call))["requested"]
        assert proof["restart"] == "high"
        proof["failover"] = turn(call, captures, "fail-route")
    # Repeat with a first endpoint that cannot express the user's intent.
    # Falling back with the first attempt's effective value would lose high.
    config = home / "config.toml"
    config.write_text(
        config.read_text().replace("http://chat.invalid", endpoints["chat"])
    )
    with launch(binary, home, output, "limited") as call:
        proof["limited"] = turn(call, captures, "fail-limited")
    for marker, key_name in [("fail-route", "failover"), ("fail-limited", "limited")]:
        failed = [c for c in captures if c["marker"] == marker]
        assert [c["provider"] for c in failed] == ["chat", "claude"], failed
        assert proof[key_name]["requested"] == "high"
        proof[key_name]["attempts"] = [
            {
                "provider": c["provider"],
                "requested": proof[key_name]["requested"],
                "wire": c["body"].get("reasoning_effort", c["body"].get("thinking")),
            }
            for c in failed
        ]
    assert proof["limited"]["effective"] is None
    for item in captures:
        name, body = item["provider"], item["body"]
        if name == "chat" and item["marker"] == "fail-limited":
            assert "reasoning_effort" not in body
        elif name == "chat":
            assert body["reasoning_effort"] == "high"
        elif name == "responses":
            assert body["reasoning"]["effort"] == "high"
        elif name == "adaptive":
            assert (
                body["thinking"]["type"] == "adaptive"
                and body["output_config"]["effort"] == "high"
            )
        elif name == "claude":
            assert body["thinking"]["budget_tokens"] == 15360, body.get("thinking")
        else:
            assert body["generationConfig"]["thinkingConfig"] == {
                "includeThoughts": True,
                **(
                    {"thinkingLevel": "HIGH"}
                    if name == "level"
                    else {"thinkingBudget": 15360}
                ),
            }
    assert sorted(
        i["provider"] for i in captures if i["marker"] == "protocol-turn"
    ) == sorted(MODELS)
    (output / "proof.json").write_text(json.dumps(proof, indent=2))
    print(json.dumps(proof), flush=True)


def fixture_server(server, home, endpoints):
    binary = home.parent / "fixture-server"
    policy = '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))'
    sandbox = (
        f"/usr/bin/sandbox-exec -p {shlex.quote(policy)} "
        if sys.platform == "darwin"
        else ""
    )
    binary.write_text(
        f'#!/bin/sh\nexport HTTP_PROXY={endpoints["chat"]}\nexec {sandbox}{shlex.quote(str(server.resolve()))} "$@"\n'
    )
    binary.chmod(0o700)
    return binary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    requests_log = args.output / "requests.jsonl"
    if requests_log.exists():
        requests_log.rename(args.output / f"requests-{time.time_ns()}.jsonl")
    if sys.platform == "darwin":
        MODELS["adaptive"] = ("anthropic", "claude-opus-4-6")
    with (
        desktop_profile(args.output, lambda _: "unused") as (profile, gateway_port),
        mocks(args.output) as (requests, endpoints),
    ):
        configure(profile, gateway_port, endpoints)
        binary = fixture_server(args.server, profile, endpoints)
        exercise(binary, profile, args.output, gateway_port, requests, endpoints)
