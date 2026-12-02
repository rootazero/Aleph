#!/usr/bin/env python3
"""Exercise a staged voice worker through a real Gateway and local speech fixture."""

import argparse
import asyncio
import json
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from websockets.asyncio.client import connect

from run import Provider, environment, s2, write_config


def workers(parent):
    rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss=,comm="], text=True)
    found = {}
    for line in rows.splitlines():
        pid, ppid, rss, command = line.split(maxsplit=3)
        if int(ppid) != parent:
            continue
        if sys.platform == "linux":
            try:
                command = str(Path(f"/proc/{pid}/exe").readlink())
            except FileNotFoundError:
                continue
        if Path(command).name == "aleph-voice-provider":
            found[int(pid)] = int(rss)
    return found


async def until(check, timeout, what):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := check():
            return result
        await asyncio.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {what}")


def request(method, params):
    return {"jsonrpc": "2.0", "id": str(uuid.uuid4()), "method": method, "params": params}


async def classic(socket, method, params):
    frame = request(method, params)
    await socket.send(json.dumps(frame))
    async with asyncio.timeout(25):
        while (reply := json.loads(await socket.recv())).get("id") != frame["id"]:
            pass
    return reply


async def desktop(reader, writer, method, params):
    frame = request(method, params)
    body = json.dumps(frame).encode()
    writer.write(len(body).to_bytes(4, "big") + body)
    await writer.drain()
    async with asyncio.timeout(25):
        while True:
            size = int.from_bytes(await reader.readexactly(4), "big")
            s2.require(0 < size <= 8 * 1024 * 1024, "invalid Desktop IPC frame length")
            reply = json.loads(await reader.readexactly(size))
            if reply.get("id") == frame["id"]:
                return reply


def result(reply):
    s2.require("result" in reply, f"RPC rejected: {reply.get('error')}")
    return reply["result"]


async def exercise(gateway, provider, root, verify_idle, artifact_failure):
    tls = ssl.create_default_context(cafile=Path(gateway.env["ALEPH_HOME"]) / "data/tls/cert.pem")
    uri = f"wss://127.0.0.1:{gateway.port}/ws"
    parent = gateway.child.pid
    s2.require(not workers(parent), "a voice worker was started at boot")
    classic_options = {"ssl": tls, "proxy": None, "ping_interval": None}
    async with connect(uri, **classic_options) as admin, connect(uri, **classic_options) as client:
        for socket in (admin, client):
            attached = result(await classic(socket, "connect", {}))
            s2.require(attached["authorized"], "Classic connection lacks authorization")
        state = result(await classic(admin, "voice.status", {}))
        s2.require(state == {"enabled": True, "state": "Cold"}, f"unexpected cold state: {state}")
        discovered = result(await classic(admin, "capabilities.describe", {"namespace": "voice"}))
        descriptors = [entry["descriptor"] for entry in discovered["capabilities"]]
        voice, = (entry for entry in descriptors if entry["id"] == "voice/conversation")
        s2.require(voice["facets"]["provider_lifecycle"], "voice lifecycle facet is missing")
        s2.require(voice["provider_status"] == state, "discovery and status diverged")
        s2.require(not workers(parent), "voice status or discovery started the worker")
        result(await classic(admin, "chat.send", {"message": "Lifecycle fixture text", "stream": False}))
        s2.require(not workers(parent), "a text Chat started the voice worker")

        if artifact_failure:
            reply = await classic(client, "voice.synthesize", {"text": "Check voice installation."})
            s2.require("error" in reply and not workers(parent), "untrusted voice artifact executed")
            s2.require(result(await classic(admin, "voice.status", {}))["state"] == "Failed", "invalid artifact did not fault")
            s2.require(not any(row["kind"] == "tts" for row in provider.attempts), "untrusted helper reached speech backend")
            return {"artifact_rejected": True}

        reader, writer = await asyncio.open_unix_connection(gateway.endpoint)
        try:
            result(await desktop(reader, writer, "system.hello", {
                "protocol": {"major": 1, "minor": 0},
                "client": {"name": "voice-qa", "version": "1", "platform": "desktop", "ui_runtime": "test"},
                "features": ["events"],
            }))
            responses = await asyncio.gather(
                classic(client, "voice.synthesize", {"text": "Voice lifecycle fixture."}),
                desktop(reader, writer, "voice.turn.synthesize", {
                    "turn_id": str(uuid.uuid4()), "text": "Desktop voice lifecycle fixture.",
                }),
            )
            if any("error" in reply for reply in responses):
                print("speech status:", await classic(admin, "voice.status", {}))
                print("active worker count:", len(workers(parent)))
            for reply in responses:
                s2.require(result(reply)["audio_base64"], "speech returned an empty audio result")
            observed = workers(parent)
            s2.require(len(observed) == 1, f"concurrent speech worker count was {len(observed)}")
            first, rss = next(iter(observed.items()))
            s2.require(result(await classic(admin, "voice.status", {}))["state"] == "Ready", "worker did not become ready")
            if verify_idle:
                idle_start = time.monotonic()
                await until(lambda: not workers(parent), 130, "idle worker reap")
                idle_seconds = round(time.monotonic() - idle_start, 1)
                s2.require(result(await classic(admin, "voice.status", {}))["state"] == "Cold", "idle worker did not return to Cold")
            else:
                idle_seconds = None
                result(await classic(admin, "voice.restart", {}))
                s2.require(not workers(parent), "restart returned before worker reap")

            provider.delayed = "tts"
            held = asyncio.create_task(classic(client, "voice.synthesize", {"text": "Cancel held speech."}))
            try:
                await until((root / "in-flight-tts").is_file, 15, "held speech upstream")
                second, = workers(parent)
                s2.require(second != first, "speech reused the reaped worker")
                result(await classic(admin, "config.patch", {"path": "voice", "patch": {"enabled": False}}))
                s2.require("error" in await held, "retired speech returned audio")
                s2.require(not workers(parent), "disable returned before worker reap")
            finally:
                if not held.done():
                    held.cancel()
                    await asyncio.gather(held, return_exceptions=True)
            status = result(await classic(admin, "voice.status", {}))
            s2.require(status == {"enabled": False, "state": "Disabled"}, f"unexpected disabled state: {status}")
            s2.require("error" in await desktop(reader, writer, "voice.turn.synthesize", {
                "turn_id": str(uuid.uuid4()), "text": "Disabled voice fixture.",
            }), "Desktop IPC admitted disabled speech")
            result(await classic(admin, "chat.send", {"message": "Text after voice disable", "stream": False}))
            s2.require(not workers(parent), "disabled speech or text Chat started the worker")
            provider.delayed = None
            result(await classic(admin, "config.patch", {"path": "voice", "patch": {"enabled": True}}))
            s2.require(not workers(parent), "enabling started the worker")
            result(await classic(client, "voice.synthesize", {"text": "Voice after re-enable."}))
            last, = workers(parent)
            return {"concurrent_worker_count": 1, "worker_rss_kib": rss, "idle_reap_seconds": idle_seconds,
                    "retired_pending_synthesis": True, "shutdown_worker_pid": last}
        finally:
            writer.close()
            await writer.wait_closed()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--idle", action="store_true", help="wait for the configured idle timeout")
    parser.add_argument("--artifact-failure", action="store_true", help="expect missing or tampered provider")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aleph-voice-qa-") as directory:
        root = Path(directory)
        env = environment(root)
        env["RUST_LOG"] = "warn,alephcore::gateway::voice=debug"
        with Provider(b"synthetic voice fixture", scratch=root) as provider, (root / "gateway.log").open("wb") as log:
            port = s2.fixture_port()
            aleph_home = Path(env["ALEPH_HOME"])
            write_config(aleph_home, port, root, provider, True)
            if args.idle:
                config = aleph_home / "config.toml"
                # Keep the observation sockets alive through the worker's 120-second idle timeout.
                config.write_text(config.read_text().replace(
                    "[gateway]\n", "[gateway]\nidle_timeout_secs = 180\n", 1,
                ))
            thread = threading.Thread(target=provider.serve_forever, daemon=True)
            thread.start()
            gateway = s2.Gateway(args.server.resolve(strict=True), root, env, port, log)
            try:
                gateway.start("voice.sock")
                report = asyncio.run(exercise(gateway, provider, root, args.idle, args.artifact_failure))
            except Exception:
                print(json.dumps(provider.attempts))
                for line in (root / "gateway.log").read_text(encoding="utf-8", errors="replace").splitlines():
                    if not line.strip().startswith("-"):
                        print(line)
                raise
            finally:
                if gateway.child is not None:
                    exit_status = gateway.stop()
                provider.done.set()
                provider.shutdown()
                thread.join(timeout=5)
            s2.require(exit_status == 0, f"Gateway shutdown exited with {exit_status}")
            if pid := report.get("shutdown_worker_pid"):
                remaining = subprocess.run(["ps", "-p", str(pid), "-o", "pid="], capture_output=True, check=False)
                s2.require(not remaining.stdout.strip(), "worker survived Gateway shutdown")
            print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
