#!/usr/bin/env python3
"""Exercise packaged Feishu Gateway lifecycle and platform effects against local fixtures."""

import argparse
import asyncio
import base64
import json
from contextlib import asynccontextmanager
from pathlib import Path
import re
import socket
import sqlite3
import sys
import tempfile
import time
import tomllib
from urllib.error import URLError
from urllib.request import Request, urlopen

import webhook_provider_lifecycle as gateway
from feishu_fixture import ENCRYPT_KEY, signed_callback

HOST = "127.0.0.1"
TOKEN = "qa-feishu-verification-token"
CALLBACK_PATH = "/feishu/events"


def signed_request(port, event):
    request = signed_callback(f"http://{HOST}:{port}{CALLBACK_PATH}", event)
    with urlopen(request, timeout=5) as response:
        return json.load(response)


def signed_challenge(port):
    return signed_request(port, {"type": "url_verification", "challenge": "qa-ready", "token": TOKEN})["challenge"]


def assert_port_closed(port):
    try:
        with socket.create_connection((HOST, port), timeout=0.5):
            pass
    except ConnectionRefusedError:
        return
    raise AssertionError(f"Feishu callback port {port} is still accepting connections")


def observations(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.endswith("}")]


def event(message_id):
    return {
        "schema": "2.0",
        "header": {"event_id": message_id, "event_type": "im.message.receive_v1", "token": TOKEN},
        "event": {
            "sender": {"sender_id": {"open_id": "ou_qa_human"}, "sender_type": "user"},
            "message": {"message_id": message_id, "chat_id": "oc_qa_group", "chat_type": "group",
                        "message_type": "text", "content": json.dumps({"text": "Say hello from QA"})},
        },
    }


def visible_writes(records):
    return [entry for entry in records if entry["method"] == "POST" and "injected_status" not in entry
            and (entry["path"] == "/open-apis/im/v1/messages" or entry["path"].endswith("/reply"))]


async def expect_writes(observation_path, start, expected):
    async with asyncio.timeout(30):
        while len(visible_writes(observations(observation_path)[start:])) < expected:
            await asyncio.sleep(0.1)
    await asyncio.sleep(0.5)
    writes = visible_writes(observations(observation_path)[start:])
    assert len(writes) == expected, writes
    return writes


def feishu_children(parent_pid):
    return {pid: started for pid, (parent, executable, _, started) in gateway.process_table().items()
            if parent == parent_pid and Path(executable).stem == "aleph-feishu-provider"}


async def independent(owner, observation_path, text, *, allowed):
    start = len(observations(observation_path))
    reply = await owner.call("channel.send", {
        "channel_id": "feishu", "to": "oc_qa_group", "text": text,
    })
    if allowed:
        assert reply.get("result", {}).get("sent") is True, reply
        writes = await expect_writes(observation_path, start, 1)
        assert writes[0]["body"]["receive_id"] == "oc_qa_group", writes
        assert text in json.loads(writes[0]["body"]["content"])["text"], writes
    else:
        assert "error" in reply, reply
        assert not observations(observation_path)[start:], reply
    print(json.dumps({"scenario": text, "allowed": allowed,
                      "platform_requests": len(observations(observation_path)[start:]),
                      "visible_writes": int(allowed)}))


def inject_platform_failure(mock_port, **directive):
    request = Request(f"http://{HOST}:{mock_port}/__inject", json.dumps({
        "path": "/open-apis/im/v1/messages", **directive,
    }).encode(), {"Content-Type": "application/json"})
    with urlopen(request, timeout=5) as response:
        assert response.status == 200


def custody_row(delivery):
    with sqlite3.connect(delivery) as db:
        return db.execute("SELECT id, attempts, last_error FROM outbound_deliveries WHERE channel_id = 'feishu'").fetchall()


async def exhaust_inline(owner, mock_port, observation_path, delivery):
    start = len(observations(observation_path))
    await asyncio.to_thread(inject_platform_failure, mock_port, times=4, status=400,
                            headers={"x-ogw-ratelimit-reset": "1"}, body={"code": 99991400})
    result = await owner.call("channel.send", {"channel_id": "feishu", "to": "oc_qa_group", "text": "Durable custody QA"})
    assert "error" in result, result
    attempts = observations(observation_path)[start:]
    assert [row.get("injected_status") for row in attempts if row["path"] == "/open-apis/im/v1/messages"] == [400, 400, 400], attempts
    rows = custody_row(delivery)
    assert len(rows) == 1 and "RateLimited" in rows[0][2], rows
    return rows[0][0]


def release_throttle(mock_port):
    with urlopen(Request(f"http://{HOST}:{mock_port}/__reset", b"{}"), timeout=5) as response:
        return json.load(response)


async def delivery_faults(owner, mock_port, observation_path, delivery):
    start = len(observations(observation_path))
    await asyncio.to_thread(inject_platform_failure, mock_port, status=400,
                            headers={"x-ogw-ratelimit-reset": "1"}, body={"code": 99991400})
    await independent(owner, observation_path, "throttled-independent-send", allowed=True)
    attempts = [row for row in observations(observation_path)[start:]
                if row["path"] == "/open-apis/im/v1/messages"]
    assert [row.get("injected_status") for row in attempts] == [400, None], attempts
    assert attempts[0]["body"] == attempts[1]["body"], attempts
    start = len(observations(observation_path))
    await asyncio.to_thread(inject_platform_failure, mock_port, status=502, raw_body="ambiguous fixture response")
    response = await owner.call("channel.send", {"channel_id": "feishu", "to": "oc_qa_group", "text": "Indeterminate QA delivery"})
    assert response.get("error", {}).get("data", {}).get("delivery_outcome") == "indeterminate", response
    redrive = await owner.result("tools.invoke", {"tool_name": "channel_outbox", "arguments": {
        "action": "redrive", "confirm_redrive": True,
    }})
    assert redrive["result"]["redriven"] == 0, redrive
    with sqlite3.connect(delivery) as db:
        assert db.execute("SELECT reason FROM dead_letters WHERE channel_id = 'feishu'").fetchall() == [("unknown_outcome",)]
        assert db.execute("SELECT count(*) FROM outbound_deliveries WHERE channel_id = 'feishu'").fetchone() == (0,)
    attempts = [row for row in observations(observation_path)[start:]
                if row["path"] == "/open-apis/im/v1/messages"]
    assert [row.get("injected_status") for row in attempts] == [502], attempts
    print(json.dumps({"scenario": "delivery-faults", "throttled_attempts": 2,
                      "indeterminate_attempts": 1, "redriven": 0}))


async def preflight_failure(owner, server, config, process, hook, observation_path):
    manifest = (server.parent.parent / "Resources/aleph-providers/feishu/26.9.1/manifest.json")
    original_manifest = manifest.read_bytes()
    original_config = config.read_text()
    before = feishu_children(process.pid)
    assert len(before) == 1, before
    broken = json.loads(original_manifest)
    broken["sha256"] = "0" * 64
    manifest.write_text(json.dumps(broken))
    try:
        start = len(observations(observation_path))
        failure = await owner.result("config.reload")
        assert any(item["subsystem"] == "feishu_provider:feishu" for item in failure["failed"]), failure
        assert feishu_children(process.pid) == before
        retained = (await owner.result("channels.status", {"channel_id": "feishu"}))["provider_activation"]
        assert retained["state"] == "incumbent_retained" and retained["failure_phase"] == "preflight", retained
        assert retained["active_artifact"]["sha256"] == json.loads(original_manifest)["sha256"], retained
        assert retained["failed_candidate"] is None and retained["failure_reason"], retained
        assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
        assert len(observations(observation_path)) == start
        await independent(owner, observation_path, "compatible-failure-incumbent-send", allowed=True)
        start = len(observations(observation_path))
        prefix, feishu = original_config.split("[channels.feishu]", 1)
        section, separator, suffix = feishu.partition("\n[")
        section, substitutions = re.subn(r'(?m)^[ \t]*"?app_secret"?[ \t]*=.*$',
                                         'app_secret = "qa-incompatible-secret"', section)
        assert substitutions <= 1, substitutions
        if not substitutions:
            section = '\napp_secret = "qa-incompatible-secret"\n' + section
        config.write_text(prefix + "[channels.feishu]" + section + separator + suffix)
        failure = await owner.result("config.reload")
        assert any(item["subsystem"] == "feishu_provider:feishu" for item in failure["failed"]), failure
        failed = (await owner.result("channels.status", {"channel_id": "feishu"}))["provider_activation"]
        assert failed["state"] == "failed" and failed["failure_phase"] == "preflight", failed
        assert failed["active_artifact"] is None and failed["failure_reason"], failed
        assert_port_closed(hook)
        assert not feishu_children(process.pid)
        remaining = gateway.process_table()
        assert all(pid not in remaining or remaining[pid][3] != started for pid, started in before.items())
        assert len(observations(observation_path)) == start
        await independent(owner, observation_path, "incompatible-failure-stale-send", allowed=False)
        print(json.dumps({"scenario": "preflight-failure", "retired": list(before),
                          "children": [], "port_closed": True}))
    finally:
        manifest.write_bytes(original_manifest)
        config.write_text(original_config)


def write_feishu_app_secret(path, value):
    original = path.read_text()
    prefix, feishu = original.split("[channels.feishu]", 1)
    section, separator, suffix = feishu.partition("\n[")
    section, substitutions = re.subn(r'(?m)^[ \t]*"?app_secret"?[ \t]*=.*\n?', "", section)
    assert substitutions <= 1, substitutions
    if value is not None:
        section = "\napp_secret = " + json.dumps(value) + "\n" + section
    changed = prefix + "[channels.feishu]" + section + separator + suffix
    assert tomllib.loads(changed)["channels"]["feishu"].get("app_secret") == value
    path.write_text(changed)
    return original


async def reload_feishu(owner):
    response = await owner.result("config.reload")
    assert not any(item["subsystem"] in {"app_config", "feishu_provider:feishu"}
                   for item in response.get("failed", [])), response
    return response


async def rotate_vault_secret(owner, config, process, hook):
    key = "channel:feishu:app_secret"
    await owner.result("secrets.set", {"key": key, "value": "qa-vault-secret-first"})
    original = write_feishu_app_secret(config, None)
    restored = False
    try:
        await reload_feishu(owner)
        assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
        before = feishu_children(process.pid)
        assert len(before) == 1, before
        await owner.result("secrets.set", {"key": key, "value": "qa-vault-secret-second"})
        after = feishu_children(process.pid)
        assert len(after) == 1 and not (before.keys() & after.keys()), (before, after)
        assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
        await owner.result("secrets.delete", {"key": key})
        assert_port_closed(hook)
        assert not feishu_children(process.pid)
        restored = True
        print(json.dumps({"scenario": "same-reference-vault-rotation", "retired": list(before),
                          "replacement": list(after), "deletion_reaped_child": True}))
    finally:
        if not restored:
            try:
                await owner.result("secrets.delete", {"key": key})
            except RuntimeError:
                pass
        config.write_text(original)
    await owner.result("config.reload")
    assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"


class CutoverFixtures(gateway.Fixtures):
    def __init__(self):
        super().__init__()
        self.hold_card = False
        self.card_delta_written = asyncio.Event()
        self.release_card = asyncio.Event()
        self.card_response_ended = asyncio.Event()

    def tool_response(self, writer, request, name, arguments, step):
        start = self.sse(request, "").split(b"event: content_block_start", 1)[0]
        blocks = [
            ("content_block_start", {"index": 0, "content_block": {
                "type": "tool_use", "id": f"toolu_canvas_{step}", "name": name, "input": {}}}),
            ("content_block_delta", {"index": 0, "delta": {
                "type": "input_json_delta", "partial_json": json.dumps(arguments)}}),
            ("content_block_stop", {"index": 0}),
            ("message_delta", {"delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 4}}),
            ("message_stop", {}),
        ]
        body = start + "".join(f"event: {kind}\ndata: {json.dumps(fields | {'type': kind})}\n\n"
                               for kind, fields in blocks).encode()
        self.respond(writer, body, "text/event-stream")

    def canvas_response(self, writer, request):
        prompt = str(request["messages"])
        if "QA Canvas attachment" not in prompt or "toolu_canvas_3" in prompt:
            return False
        tool = next((entry["name"] for entry in request.get("tools", []) if entry["name"] == "canvas"), None)
        if not tool:
            return False
        if "toolu_canvas_2" in prompt:
            step, action = 3, "read_asset"
            keys = ("canvas_id", "asset_id")
        elif "toolu_canvas_1" in prompt:
            step, action = 2, "insert_image"
            keys = ("canvas_id",)
        else:
            step, action, keys = 1, "create", ()
        arguments = {"action": action}
        result = next((block.get("content") for message in reversed(request["messages"])
                       for block in (message["content"] if isinstance(message["content"], list) else [])
                       if block.get("type") == "tool_result" and block.get("tool_use_id") == f"toolu_canvas_{step - 1}"), None)
        for key in keys:
            match = re.search(r'"' + key + r'"\s*:\s*"([^"]+)"', str(result))
            if not match:
                self.canvas_failure = f"missing {key} in tool result: {result}"
                return False
            arguments[key] = match.group(1)
        if step == 1:
            arguments["title"] = "QA Feishu media"
        if step == 2:
            arguments["location"] = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ"
                                     "AAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==")
        print(json.dumps({"scenario": "canvas-tool", "action": action}), flush=True)
        self.tool_response(writer, request, tool, arguments, step)
        return True

    async def respond_model(self, writer, request, text):
        if self.canvas_response(writer, request):
            return
        if not self.hold_card or text != gateway.AGENT_REPLY:
            await super().respond_model(writer, request, text)
            return
        self.hold_card = False
        body = self.sse(request, text)
        prefix, rest = body.split(b"event: content_block_stop", 1)
        writer.write((f"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                      f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n").encode() + prefix)
        await writer.drain()
        self.card_delta_written.set()
        try:
            await self.release_card.wait()
            writer.write(b"event: content_block_stop" + rest)
            await writer.drain()
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            self.card_response_ended.set()


async def rotate_open_card(owner, config, process, hook, fixture, observation_path):
    before = feishu_children(process.pid)
    start = len(observations(observation_path))
    fixture.hold_card = True
    try:
        await asyncio.to_thread(signed_request, hook, event("om_qa_old_card"))
        await asyncio.wait_for(fixture.card_delta_written.wait(), 10)
        writes = await expect_writes(observation_path, start, 1)
        assert writes[0]["body"]["msg_type"] == "interactive", writes
        assert not any(row["path"].endswith("/settings") for row in observations(observation_path)[start:])
        write_feishu_app_secret(config, "qa-app-secret-rotated")
        await reload_feishu(owner)
        successor = feishu_children(process.pid)
        assert len(before) == len(successor) == 1 and not (before.keys() & successor.keys()), (before, successor)
        assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
        after_rotation = len(observations(observation_path))
        fixture.release_card.set()
        await asyncio.wait_for(fixture.card_response_ended.wait(), 10)
        await asyncio.to_thread(signed_request, hook, event("om_qa_successor_card"))
        successor_writes = await expect_writes(observation_path, after_rotation, 1)
        old_card = json.loads(writes[0]["body"]["content"])["data"]["card_id"]
        successor_card = json.loads(successor_writes[0]["body"]["content"])["data"]["card_id"]
        assert old_card != successor_card
        async with asyncio.timeout(15):
            while not any(row["path"].endswith("/settings") for row in observations(observation_path)[after_rotation:]):
                await asyncio.sleep(0.1)
        effects = [row for row in observations(observation_path)[after_rotation:] if "/cardkit/" in row["path"]]
        assert sum(row["path"] == "/open-apis/cardkit/v1/cards" for row in effects) == 1, effects
        assert all(f"/cards/{successor_card}/" in row["path"] for row in effects
                   if row["method"] in ("PATCH", "PUT")), effects
        assert sum(row["path"].endswith("/settings") for row in effects) == 1, effects
        print(json.dumps({"scenario": "open-card-rotation", "retired": list(before), "successor": list(successor),
                          "successor_card_creates": 1, "successor_card_settlements": 1}))
    finally:
        fixture.release_card.set()


def configure_feishu(root, port, hook, mock_port, model_port, enabled, mode, streaming):
    env = gateway.configure(root, port, model_port, False)
    config = Path(env["ALEPH_HOME"]) / "config.toml"
    beginning, fixture_channels = config.read_text().split("[channels.webhook]", 1)
    _, remainder = fixture_channels.split("[cron]", 1)
    config.write_text(beginning + f'''[channels.feishu]
enabled = {str(enabled).lower()}
app_id = "cli_qa_app"
app_secret = "qa-app-secret"
domain = "http://{HOST}:{mock_port}"
connection_mode = "{mode}"
streaming = {str(streaming).lower()}
typing_indicator = false
groups_allowed = true
require_mention = false
render_mode = "raw"

webhook_host = "{HOST}"
webhook_port = {hook}
webhook_path = "{CALLBACK_PATH}"
verification_token = "{TOKEN}"
encrypt_key = "{ENCRYPT_KEY}"
[cron]''' + remainder, encoding="utf-8")
    return env, config


async def exercise(server, stage, root, mock_port, model_port, fixture, observation_path, enabled, round_trip, mode="webhook", streaming=False, cutover=False, card_rotation=False, media=None):
    port, hook = gateway.socket_port(), gateway.socket_port()
    env, config = configure_feishu(root, port, hook, mock_port, model_port, enabled, mode, streaming)
    if media:
        staging = root / "staging"
        staging.mkdir(mode=0o700)
        env["TMPDIR"] = str(staging)
        config.write_text(config.read_text().replace("[channels.feishu]\n",
                                                     '[channels.feishu]\npermission_level = "config"\n')
                          + '\n[policies.tool_permissions.overrides]\ncanvas = "allow"\n')
    alias = "configured-feishu-alias"
    if cutover:
        config.write_text(config.read_text() + f'\n[channels.{alias}]\ntype = "feishu"\nenabled = false\n')
        delivery = Path(env["ALEPH_HOME"]) / "data" / "delivery.db"
        delivery.parent.mkdir(parents=True, exist_ok=True)
        with sqlite3.connect(delivery) as db:
            db.execute("""CREATE TABLE dead_letters (
                id INTEGER PRIMARY KEY AUTOINCREMENT, channel_id TEXT NOT NULL,
                payload TEXT NOT NULL, attempts INTEGER NOT NULL, last_error TEXT,
                created_at INTEGER NOT NULL, died_at INTEGER NOT NULL)""")
            db.execute("INSERT INTO dead_letters VALUES (1, ?, ?, 3, 'legacy', 1, 2)",
                       (alias, json.dumps({"conversation_id": "oc_qa", "text": "Legacy alias row"})))
    if enabled and round_trip and mode == "websocket":
        from mock_lark import field
        payload = bytes((8, 1, 16, 1, 24, 47, 32, 1))
        payload += field(5, field(1, b"type") + field(2, b"event"))
        payload += field(5, field(1, b"message_id") + field(2, b"qa-ws-event"))
        payload += field(5, field(1, b"sum") + field(2, b"1"))
        payload += field(5, field(1, b"seq") + field(2, b"0"))
        payload += field(8, json.dumps(event("om_qa_ws")).encode())
        request = Request(f"http://{HOST}:{mock_port}/__ws_events",
                          json.dumps([base64.b64encode(payload).decode()]).encode(),
                          {"Content-Type": "application/json"})
        with urlopen(request, timeout=5) as response:
            assert json.load(response)["queued"] == 1
    start = len(observations(observation_path))
    turns = len(fixture.turns)
    log_path = root / "gateway.log"
    with log_path.open("wb") as log:
        process = await asyncio.create_subprocess_exec(
            str(server), "--port", str(port), "--log-level", "debug", "start", cwd=root, env=env, stdout=log, stderr=log,
        )
        try:
            async with await gateway.connect(process, port) as ws:
                owner = gateway.Rpc(ws)
                await owner.result("connect", {"client_type": "cli"})
                try:
                    if stage == "baseline":
                        discovery = await owner.result("capabilities.describe", {"namespace": "aleph/gateway/channels"})
                        discovered = any(row["descriptor"]["id"].endswith("/feishu")
                                         for row in discovery["capabilities"])
                        assert not discovered, discovery
                    else:
                        await gateway.discover(owner)
                        discovered = "feishu" in await gateway.channel_ids(owner)
                        assert discovered, (stage, discovered)
                    if enabled and stage == "refused":
                        reply = await owner.call("channel.start", {"channel_id": "feishu"})
                        assert "error" in reply, reply
                        status = await owner.result("channels.status", {"channel_id": "feishu"})
                        activation = status["provider_activation"]
                        assert activation["state"] == "failed" and activation["failure_phase"] == "preflight", status
                        assert activation["active_artifact"] is None and activation["failure_reason"], status
                        assert_port_closed(hook)
                    elif enabled and mode == "webhook":
                        async with asyncio.timeout(20):
                            while True:
                                try:
                                    assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
                                    break
                                except URLError:
                                    await asyncio.sleep(0.1)
                    else:
                        assert_port_closed(hook)
                    children = feishu_children(process.pid)
                    if enabled and mode == "websocket":
                        async with asyncio.timeout(15):
                            while not children:
                                await asyncio.sleep(0.1)
                                children = feishu_children(process.pid)
                    expected = int(stage == "provider" and enabled)
                    assert len(children) == expected, (expected, children)
                    if stage != "baseline" and enabled and mode == "webhook":
                        unproved = await owner.call("channel.send", {
                            "channel_id": "feishu", "to": "oc_unproved_qa", "text": "Must not send",
                        })
                        assert "error" in unproved, unproved
                        assert not visible_writes(observations(observation_path)[start:]), unproved
                        print(json.dumps({"scenario": "unproved-independent-send", "visible_writes": 0}))
                    if media:
                        principal = await owner.result("users.create", {"display_name": "Feishu QA Media", "role": "member"})
                        pairing = event("om_qa_canvas_pairing")
                        pairing["event"]["message"]["chat_type"] = "p2p"
                        await asyncio.to_thread(signed_request, hook, pairing)
                        async with asyncio.timeout(10):
                            while True:
                                pending = next((row for row in (await owner.result("channel.pairing.list", {}))["requests"]
                                                if row["channel"] == "feishu"), None)
                                if pending is not None:
                                    await owner.result("channel.pairing.approve", {"channel": "feishu", "code": pending["code"],
                                                                                  "user_id": principal["user"]["user_id"]})
                                    break
                                await asyncio.sleep(0.05)
                        media_start = len(observations(observation_path))
                        fixture.canvas_failure = None
                        payload = event("om_qa_canvas")
                        payload["event"]["message"]["content"] = json.dumps({"text": "QA Canvas attachment"})
                        upload_path = "/open-apis/im/v1/images"
                        reply_path = "/open-apis/im/v1/messages"
                        expected_image_attempts = {"accepted": [None], "throttled": [400, None], "unknown": [502], "upload-unknown": []}[media]
                        if media == "throttled":
                            await asyncio.to_thread(inject_platform_failure, mock_port, path=reply_path, message_type="image", status=400,
                                                    headers={"x-ogw-ratelimit-reset": "1"}, body={"code": 99991400})
                        if media == "unknown":
                            await asyncio.to_thread(inject_platform_failure, mock_port, path=reply_path, message_type="image", status=502,
                                                    raw_body="ambiguous media delivery")
                        upload_failure = media == "upload-unknown"
                        upload_status = 502 if upload_failure else 200
                        upload_response = ({"raw_body": "ambiguous media upload"} if upload_failure else
                                           {"body": {"code": 0, "data": {"image_key": "img_qa_1"}}})
                        await asyncio.to_thread(inject_platform_failure, mock_port, path=upload_path,
                                                status=upload_status, delay_seconds=1, **upload_response)
                        unknown = media in ("unknown", "upload-unknown")
                        roots = list(staging.glob("aleph-feishu-*"))
                        assert len(roots) == 1 and roots[0].stat().st_mode & 0o777 == 0o700, roots
                        await asyncio.to_thread(signed_request, hook, payload)
                        delivery_db = Path(env["ALEPH_HOME"]) / "data" / "delivery.db"
                        staged_observed = False
                        try:
                            async with asyncio.timeout(25):
                                while True:
                                    records = observations(observation_path)[media_start:]
                                    uploads = [row for row in records if row["path"] == upload_path]
                                    replies = [row for row in records if row["path"] == reply_path]
                                    images = [row for row in replies if isinstance(row["body"], dict)
                                              and row["body"].get("msg_type") == "image"]
                                    assert not fixture.canvas_failure, fixture.canvas_failure
                                    if uploads:
                                        files = list(roots[0].iterdir())
                                        if files and not staged_observed:
                                            assert len(files) == 1 and re.fullmatch(r"[0-9a-f]{32}", files[0].name), files
                                            assert files[0].stat().st_mode & 0o777 == 0o600, files
                                            assert files[0].read_bytes().startswith(b"\x89PNG\r\n\x1a\n"), files
                                            staged_observed = True
                                        if len(images) < len(expected_image_attempts) or files:
                                            await asyncio.sleep(0.05)
                                            continue
                                        with sqlite3.connect(delivery_db) as db:
                                            reasons = db.execute("SELECT reason FROM dead_letters WHERE channel_id = 'feishu'").fetchall()
                                        if not unknown or reasons:
                                            break
                                    await asyncio.sleep(0.05)
                        except TimeoutError as error:
                            raise AssertionError(f"Canvas attachment did not settle: {fixture.canvas_failure}, "
                                                 f"{observations(observation_path)[media_start:]}") from error
                        assert staged_observed, "Opaque staged file was not observed during upload"
                        assert [row.get("injected_status") for row in uploads] == [upload_status], uploads
                        assert [row.get("injected_status") for row in images] == expected_image_attempts, replies
                        assert all(json.loads(row["body"]["content"]) == {"image_key": "img_qa_1"} for row in images), images
                        assert reasons == ([("unknown_outcome",)] if unknown else []), reasons
                        assert not custody_row(delivery_db)
                        if unknown:
                            redrive = await owner.result("tools.invoke", {"tool_name": "channel_outbox", "arguments": {
                                "action": "redrive", "confirm_redrive": True,
                            }})
                            assert redrive["result"]["redriven"] == 0, redrive
                        print(json.dumps({"scenario": "canvas-media", "outcome": media, "uploads": len(uploads),
                                          "image_attempts": expected_image_attempts, "opaque_staging": staged_observed,
                                          "staged_files_remaining": 0}))
                    if cutover:
                        with sqlite3.connect(delivery) as db:
                            assert db.execute("SELECT reason FROM dead_letters WHERE channel_id = ?", (alias,)).fetchall() == [("unproved_destination",)]
                        redrive = await owner.result("tools.invoke", {"tool_name": "channel_outbox",
                            "arguments": {"action": "redrive", "confirm_redrive": True}})
                        assert redrive["result"]["redriven"] == 0, redrive
                        with sqlite3.connect(delivery) as db:
                            assert db.execute("SELECT count(*) FROM dead_letters WHERE channel_id = ?", (alias,)).fetchone() == (1,)
                            assert db.execute("SELECT count(*) FROM outbound_deliveries WHERE channel_id = ?", (alias,)).fetchone() == (0,)
                        assert not visible_writes(observations(observation_path)[start:])
                        print(json.dumps({"scenario": "configured-legacy-alias", "reason": "unproved_destination",
                                          "redriven": 0, "visible_writes": 0}))
                        await independent(owner, observation_path, "initial-no-proof", allowed=False)
                    if card_rotation:
                        await rotate_open_card(owner, config, process, hook, fixture, observation_path)
                    elif enabled and round_trip and not media:
                        if mode == "webhook":
                            message = event("om_qa_hook")
                            await asyncio.to_thread(signed_request, hook, message)
                            await asyncio.to_thread(signed_request, hook, message)
                        writes = await expect_writes(observation_path, start, 1)
                        assert len(fixture.turns) - turns == 1, fixture.turns[turns:]
                        if streaming:
                            assert writes[0]["body"]["msg_type"] == "interactive", writes
                            async with asyncio.timeout(15):
                                while not any(row["method"] == "PATCH" and row["path"].endswith("/settings")
                                              for row in observations(observation_path)[start:]):
                                    await asyncio.sleep(0.1)
                        else:
                            assert writes[0]["body"]["msg_type"] == "text", writes
                        scoped = observations(observation_path)[start:]
                        card_creates = [row for row in scoped if row["path"] == "/open-apis/cardkit/v1/cards"]
                        settlements = [row for row in scoped if row["method"] == "PATCH" and row["path"].endswith("/settings")]
                        assert len(card_creates) == len(settlements) == int(streaming), (card_creates, settlements)
                        if settlements:
                            settings = json.loads(settlements[0]["body"]["settings"])
                            assert settings["config"]["streaming_mode"] is False, settings
                        acknowledgements = [row for row in scoped if row["method"] == "WS" and row["body"]["type"] == "ack"]
                        assert len(acknowledgements) == int(mode == "websocket"), acknowledgements
                        print(json.dumps({"mode": mode, "streaming": streaming, "agent_turns": 1,
                                          "visible_writes": len(writes), "ws_acknowledgements": len(acknowledgements),
                                          "card_creates": len(card_creates), "card_settlements": len(settlements)}))
                    if stage == "provider" and enabled and mode == "webhook":
                        if round_trip and not streaming and not media:
                            if cutover:
                                await independent(owner, observation_path, "authorized-independent-send", allowed=True)
                                custody_id = await exhaust_inline(owner, mock_port, observation_path, delivery)
                            before = feishu_children(process.pid)
                            write_feishu_app_secret(config, "qa-app-secret-rotated")
                            await reload_feishu(owner)
                            async with asyncio.timeout(20):
                                while feishu_children(process.pid) == before:
                                    await asyncio.sleep(0.1)
                            rotated = feishu_children(process.pid)
                            assert len(rotated) == 1 and not (before.keys() & rotated.keys()), (before, rotated)
                            assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
                            print(json.dumps({"scenario": "hot-secret-rotation", "retired": list(before),
                                              "replacement": list(rotated)}))
                            if cutover:
                                await independent(owner, observation_path, "replacement-no-proof", allowed=False)
                                parked_start = len(observations(observation_path))
                                async with asyncio.timeout(30):
                                    while not any(row[0] == custody_id and "awaiting an authorized observation" in row[2]
                                                  for row in custody_row(delivery)):
                                        await asyncio.sleep(0.1)
                                assert not visible_writes(observations(observation_path)[parked_start:])
                                reset = await asyncio.to_thread(release_throttle, mock_port)
                                assert "/open-apis/im/v1/messages" in json.dumps(reset), reset
                                reproof_start = len(observations(observation_path))
                                await asyncio.to_thread(signed_request, hook, event("om_qa_reproof"))
                                replay_writes = await expect_writes(observation_path, reproof_start, 2)
                                assert sum("Durable custody QA" in row["body"]["content"] for row in replay_writes) == 1, replay_writes
                                assert not custody_row(delivery), custody_row(delivery)
                                print(json.dumps({"scenario": "durable-replay", "queue_id": custody_id,
                                                  "inline_attempts": 3, "successor_replays": 1, "pending": 0}))
                                await independent(owner, observation_path, "replacement-reproved-send", allowed=True)
                                await delivery_faults(owner, mock_port, observation_path, delivery)
                                await preflight_failure(owner, server, config, process, hook, observation_path)
                                await owner.result("config.reload")
                                await rotate_vault_secret(owner, config, process, hook)

                        await owner.result("channel.stop", {"channel_id": "feishu"})
                        assert_port_closed(hook)
                        if media:
                            assert not list(staging.glob("aleph-feishu-*"))
                        await owner.result("channel.start", {"channel_id": "feishu"})
                        assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
                        if round_trip and not streaming and not media:
                            active_config = config.read_text()
                            prefix, feishu_config = active_config.split("[channels.feishu]", 1)
                            section, separator, suffix = feishu_config.partition("\n[")
                            section, replacements = re.subn(r"(?m)^enabled\s*=\s*true[ \t]*$",
                                                           "enabled = false", section)
                            assert replacements == 1, section
                            config.write_text(prefix + "[channels.feishu]" + section + separator + suffix)
                            await owner.result("config.reload")
                            assert_port_closed(hook)
                            assert not feishu_children(process.pid)
                            print(json.dumps({"scenario": "hot-disable", "port_closed": True, "children": []}))
                        await owner.result("channel.delete", {"id": "feishu"})
                        assert "feishu" not in await gateway.channel_ids(owner)
                        await gateway.discover(owner)
                        assert_port_closed(hook)

                finally:
                    assert (await owner.result("daemon.shutdown"))["status"] == "shutting_down"
            await asyncio.wait_for(process.wait(), 35)
            assert process.returncode == 0, process.returncode
            assert not feishu_children(process.pid)
            remaining = gateway.process_table()
            assert all(pid not in remaining or remaining[pid][3] != started for pid, started in children.items())
            assert_port_closed(hook)
            if media:
                assert not list(staging.glob("aleph-feishu-*"))
            if not enabled:
                assert not observations(observation_path)[start:]
            print(json.dumps({"stage": stage, "enabled": enabled, "discovered": discovered, "children": list(children), "exit": 0}))
        except Exception:
            print(log_path.read_text(errors="replace")[-6000:], file=sys.stderr)
            for trace in sorted(Path(env["ALEPH_HOME"]).glob("logs/*")):
                for line in trace.read_text(errors="replace").splitlines():
                    if ("feishu" in line.lower() and "error" in line.lower()) or (media and "canvas" in line.lower()):
                        print(line, file=sys.stderr)
            raise
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


@asynccontextmanager
async def running_gateway(server, root, env, port, hook, label):
    log_path = root / f"gateway-{label}.log"
    with log_path.open("wb") as log:
        process = await asyncio.create_subprocess_exec(
            str(server), "--port", str(port), "--log-level", "debug", "start",
            cwd=root, env=env, stdout=log, stderr=log,
        )
        try:
            async with await gateway.connect(process, port) as ws:
                owner = gateway.Rpc(ws)
                await owner.result("connect", {"client_type": "cli"})
                async with asyncio.timeout(20):
                    while True:
                        try:
                            assert await asyncio.to_thread(signed_challenge, hook) == "qa-ready"
                            break
                        except URLError:
                            await asyncio.sleep(0.1)
                children = feishu_children(process.pid)
                assert len(children) == 1, children
                yield owner
                assert (await owner.result("daemon.shutdown"))["status"] == "shutting_down"
            assert await asyncio.wait_for(process.wait(), 35) == 0
            remaining = gateway.process_table()
            assert all(pid not in remaining or remaining[pid][3] != started for pid, started in children.items())
            assert_port_closed(hook)
        except Exception:
            print(log_path.read_text(errors="replace")[-6000:], file=sys.stderr)
            raise
        finally:
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()


async def restart_outbox(server, root, mock_port, model_port, observation_path):
    port, hook = gateway.socket_port(), gateway.socket_port()
    env, _ = configure_feishu(root, port, hook, mock_port, model_port, True, "webhook", False)
    delivery = Path(env["ALEPH_HOME"]) / "data" / "delivery.db"
    async with running_gateway(server, root, env, port, hook, "before-restart") as owner:
        start = len(observations(observation_path))
        await asyncio.to_thread(signed_request, hook, event("om_restart_first_proof"))
        await expect_writes(observation_path, start, 1)
        queue_id = await exhaust_inline(owner, mock_port, observation_path, delivery)

    assert any(row[0] == queue_id for row in custody_row(delivery))
    start = len(observations(observation_path))
    await asyncio.to_thread(release_throttle, mock_port)
    async with running_gateway(server, root, env, port, hook, "after-restart"):
        async with asyncio.timeout(30):
            while not any(row[0] == queue_id and "awaiting an authorized observation" in row[2]
                          for row in custody_row(delivery)):
                await asyncio.sleep(0.1)
        assert not visible_writes(observations(observation_path)[start:])
        await asyncio.to_thread(signed_request, hook, event("om_restart_second_proof"))
        writes = await expect_writes(observation_path, start, 2)
        assert sum("Durable custody QA" in row["body"]["content"] for row in writes) == 1, writes
        assert not custody_row(delivery), custody_row(delivery)
        print(json.dumps({"scenario": "durable-replay-after-gateway-restart", "queue_id": queue_id,
                          "writes_before_proof": 0, "replays_after_proof": 1, "pending": 0}))


async def run(server, stage, root, round_trip, cutover, media_only=False, restart_only=False):
    mock_port = gateway.socket_port()
    observations = root / "platform-observations.jsonl"
    mock = await asyncio.create_subprocess_exec(
        sys.executable, str(Path(__file__).with_name("mock_lark.py")), str(mock_port),
        str(observations), stdout=asyncio.subprocess.PIPE,
    )
    fixture = CutoverFixtures() if cutover or media_only or restart_only else gateway.Fixtures()
    model = await asyncio.start_server(fixture.handle, HOST, 0)
    model_port = model.sockets[0].getsockname()[1]
    try:
        assert b"mock lark" in await asyncio.wait_for(mock.stdout.readline(), 10)
        if restart_only:
            await restart_outbox(server, root / "restart-outbox", mock_port, model_port, observations)
            return
        cases = [("disabled", False, "webhook", False), ("enabled", True, "webhook", False)]
        if round_trip and stage == "provider":
            cases.extend([("stream", True, "webhook", True), ("ws", True, "websocket", False)])
        if cutover:
            cases = [("cutover", True, "webhook", False), ("card-rotation", True, "webhook", True)]
        if media_only:
            cases = [(outcome, True, "webhook", False) for outcome in ("accepted", "throttled", "unknown", "upload-unknown")]
        failures = []
        for label, enabled, mode, streaming in cases:
            try:
                await exercise(server, stage, root / label, mock_port, model_port, fixture,
                               observations, enabled, round_trip, mode=mode, streaming=streaming,
                               cutover=cutover and label == "cutover", card_rotation=label == "card-rotation", media=label if media_only else None)
            except Exception as error:
                error.add_note(f"Feishu signed Gateway case: {stage}/{label}")
                failures.append(error)
        if failures:
            raise ExceptionGroup("Feishu signed Gateway cases failed", failures)
        requests = [json.loads(line) for line in observations.read_text().splitlines()]
        effects = [request for request in requests if request["path"].startswith((
            "/open-apis/im/v1/", "/open-apis/cardkit/",
        ))]
        if not round_trip:
            assert not effects, effects
        if stage == "refused":
            assert not requests, requests
        visible = visible_writes(requests)
        expected = (3 if stage == "provider" else 1) if round_trip else 0
        if not media_only:
            assert len(visible) == (9 if cutover else expected), visible
        print(json.dumps({"stage": stage, "platform_requests": len(requests),
                          "message_api_requests": len(effects), "visible_writes": len(visible)}))
    finally:
        model.close()
        await model.wait_closed()
        if mock.returncode is None:
            mock.terminate()
            await mock.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=lambda path: Path(path).resolve(strict=True), required=True)
    parser.add_argument("--stage", choices=("baseline", "provider", "refused"), required=True)
    parser.add_argument("--round-trip", action="store_true")
    parser.add_argument("--cutover", action="store_true", help="exercise current independent authority and live preflight failure on a disposable bundle")
    parser.add_argument("--media", action="store_true")
    parser.add_argument("--restart-outbox", action="store_true", help="verify durable delivery across a Gateway restart")
    args = parser.parse_args()
    if args.restart_outbox and (args.stage != "provider" or args.media or args.cutover or args.round_trip):
        parser.error("--restart-outbox requires --stage provider and runs independently")
    if args.media and (args.stage != "provider" or args.cutover or args.round_trip):
        parser.error("--media requires an intact provider artifact")
    if args.cutover and (args.stage != "provider" or args.round_trip):
        parser.error("--cutover requires --stage provider")
    if args.stage == "refused" and args.round_trip:
        parser.error("--round-trip requires an intact artifact")
    with tempfile.TemporaryDirectory(prefix="aleph-feishu-lifecycle-") as work:
        asyncio.run(run(args.server, args.stage, Path(work), args.round_trip or args.cutover or args.media,
                        args.cutover, args.media, args.restart_outbox))


if __name__ == "__main__":
    main()
