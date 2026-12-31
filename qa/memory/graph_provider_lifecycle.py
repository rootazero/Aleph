"""Exercise a packaged Memory Galaxy provider, or measure the in-process baseline."""

import argparse
import asyncio
import contextlib
import ctypes
import hashlib
import json
import os
import platform
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import date, timedelta
from pathlib import Path

from websockets.exceptions import ConnectionClosed

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "channels"))
from webhook_provider_lifecycle import (  # noqa: E402
    HOST, Fixtures, Rpc, process_table, socket_port, websockets,
)

TARGET = "memory.dreaming.graph_recompute"
RESOURCE = "aleph/resources/memory.graph.recompute"
SUFFIX = ".exe" if os.name == "nt" else ""
COMPANION = f"aleph-graph-provider{SUFFIX}"


class Gateway(Rpc):
    async def call(self, method, params=None):
        sequence = next(self.ids)
        try:
            await self.socket.send(json.dumps({"jsonrpc": "2.0", "id": sequence,
                                               "method": method, "params": params or {}}))
            async with asyncio.timeout(100):
                async for raw in self.socket:
                    reply = json.loads(raw)
                    if reply.get("id") == sequence:
                        return reply
        except ConnectionClosed:
            raise ConnectionError('Gateway disconnected') from None
        raise RuntimeError(f"Gateway disconnected while handling {method}")


class Model(Fixtures):
    async def handle(self, reader, writer):
        try:
            async with asyncio.timeout(10):
                first = (await reader.readline()).decode().split()
                if not first:
                    return
                headers = {}
                while (line := await reader.readline()) not in (b"\r\n", b""):
                    key, value = line.decode().split(":", 1)
                    headers[key.lower()] = value.strip()
                request = json.loads(await reader.readexactly(int(headers["content-length"])))
                path = first[1].split("?", 1)[0]
                if path.endswith("/embeddings"):
                    embeddings = [{"object": "embedding", "index": i, "embedding": [1.0] + [0.0] * 383}
                                  for i in range(len(request["input"]))]
                    body = {"object": "list", "data": embeddings, "model": request["model"],
                            "usage": {"prompt_tokens": 1, "total_tokens": 1}}
                    self.respond(writer, json.dumps(body).encode(), "application/json")
                elif path == "/v1/messages":
                    await self.respond_model(writer, request, "[]")
                else:
                    self.respond(writer, b"{}", "application/json", "404 Not Found")
                await writer.drain()
        finally:
            writer.close()
            await writer.wait_closed()


def configure(root, port, model_port):
    home = root / "home"
    aleph = home / ".aleph"
    aleph.mkdir(parents=True)
    config = aleph / "config.toml"
    config.write_text(f'''[general]
default_provider = "qa-local"
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://{HOST}:{model_port}"
api_key = "local-fixture"
models = ["qa-model"]
timeout_seconds = 5
[gateway]
host = "{HOST}"
port = {port}
[agents]
[[agents.list]]
id = "main"
default = true
name = "Memory Galaxy QA"
[memory]
enabled = true
[memory.dreaming]
enabled = true
idle_threshold_seconds = 3600
max_duration_seconds = 90
[memory.profile]
enabled = false
[memory.embedding]
active_provider_id = "qa"
[[memory.embedding.providers]]
id = "qa"
name = "QA"
preset = "ollama"
api_base = "http://{HOST}:{model_port}/v1"
api_key = "local-fixture"
models = ["qa-embedding"]
dimensions = 384
verified = true
'''+ "".join(f"\n[{section}]\nenabled = false\n"
             for section in ("cron", "heartbeat", "mcp", "acp", "evolution", "skills", "strategy")),
                      encoding="utf-8")
    env = {key: os.environ[key] for key in ("PATH", "SystemRoot", "ComSpec", "TEMP", "TMP") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), ALEPH_HOME=str(aleph), RUST_LOG="info,alephcore::memory::dreaming::recompute=debug",
               XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
               XDG_CACHE_HOME=str(home / ".cache"), NO_PROXY="localhost,127.0.0.1",
               RUST_MIN_STACK="268435456")
    return config, env


async def connect(process, port):
    async with asyncio.timeout(75):
        while process.returncode is None:
            try:
                return await websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None, ping_interval=None)
            except OSError:
                await asyncio.sleep(0.05)
    raise RuntimeError(f"Gateway exited with {process.returncode} before accepting connections")


async def seed(rpc, count, partition="main", body_repeats=90):
    # Backdate creation to exercise the Consolidate pipeline with stable input.
    created = date.today() - timedelta(days=2)
    for i in range(count):
        path = f"reference/qa-{i:04d}"
        group = 3 * (i // 3)
        neighbors = [j for j in range(group, min(group + 3, count)) if j > i]
        if i == 0 and count >= 9:
            neighbors.extend([3, 6])
        links = "".join(f"\n[[reference/qa-{j:04d}]]" for j in neighbors)
        content = (f"---\ntitle: QA {i:04d}\ncreated: {created}\nupdated: {date.today()}\n"
                   f"tags: [graph-qa]\n---\n\n"
                   + ("Copper relay contacts and ceramic bearings need periodic inspection. " * body_repeats)
                   + links)
        await rpc.result("graph.update_note", {"agent_id": partition, "node_id": path, "content": content})


class MacProcessSampler:
    class RusageInfo(ctypes.Structure):
        # struct rusage_info_v0 from <sys/resource.h>.
        _fields_ = [("uuid", ctypes.c_uint8 * 16),
                    ("counters_before_rss", ctypes.c_uint64 * 6),
                    ("resident_bytes", ctypes.c_uint64),
                    ("counters_after_rss", ctypes.c_uint64 * 3)]

    def __init__(self):
        self.lib = ctypes.CDLL(None)
        self.pids = (ctypes.c_int * 32)()
        self.path = ctypes.create_string_buffer(4096)
        self.usage = self.RusageInfo()

    def rss(self, pid):
        if self.lib.proc_pid_rusage(pid, 0, ctypes.byref(self.usage)) == 0:
            return self.usage.resident_bytes // 1024
        return None

    def sample(self, pid):
        core = self.rss(pid)
        count = self.lib.proc_listchildpids(pid, self.pids, ctypes.sizeof(self.pids))
        active = {}
        for child in self.pids[:max(0, count)]:
            if child <= 0 or self.lib.proc_pidpath(child, self.path, len(self.path)) <= 0:
                continue
            if Path(os.fsdecode(self.path.value)).name == COMPANION:
                rss = self.rss(child)
                if rss is not None:
                    active[child] = rss
        return core, active


def children(pid, table):
    matches = {}
    for child, (parent, name, rss, _) in table.items():
        if parent != pid:
            continue
        if platform.system() == "Linux":
            try:
                name = Path(os.readlink(f"/proc/{child}/exe")).name
            except OSError:
                continue
        if name == COMPANION:
            matches[child] = rss
    return matches


async def discovery(rpc):
    reply = await rpc.result("capabilities.describe", {"namespace": "aleph/resources"})
    return next((row["descriptor"]["provider_status"] for row in reply["capabilities"]
                 if row["descriptor"]["id"] == RESOURCE), None)


async def graph(rpc, partition="main"):
    return await rpc.result("graph.query", {
        "focus": {"agent_id": partition, "node_id": "reference/qa-0000"}, "limit": 100,
    })


def derived(data):
    return {
        "communities": sorted((row["id"], row["community_id"]) for row in data["nodes"]
                              if "community_id" in row),
        "related": sorted((row["from"], row["to"]) for row in data["edges"]
                          if row.get("kind") == "related_similarity"),
        "bridges": sorted(data.get("bridge_nodes", [])),
        "surprising": sorted(data.get("surprising_edges", []), key=lambda edge: json.dumps(edge, sort_keys=True)),
    }


async def measure_job(rpc, pid):
    async def run_job():
        started = time.monotonic()
        reply = await rpc.result("dreaming.run_now")
        return reply, round((time.monotonic() - started) * 1000)

    job = asyncio.create_task(run_job())
    peak_core = peak_pair = peak_child = peak_active_pair = 0
    sampler = MacProcessSampler() if platform.system() == "Darwin" else None
    samples = 0
    seen = set()
    try:
        while not job.done():
            if sampler:
                core, sample = sampler.sample(pid)
                assert core is not None, pid
            else:
                table = await asyncio.to_thread(process_table)
                core, sample = table[pid][2], children(pid, table)
            assert len(sample) <= 1, sample
            active = sum(sample.values())
            peak_core = max(peak_core, core)
            peak_pair = max(peak_pair, core + active)
            if sample:
                peak_active_pair = max(peak_active_pair, core + active)
            peak_child = max(peak_child, active)
            samples += 1
            seen.update(sample)
            if not job.done():
                await asyncio.sleep(0.001 if sampler else 0.005)
        reply, duration_ms = await job
    finally:
        if not job.done():
            job.cancel()
            await asyncio.gather(job, return_exceptions=True)
    assert not (seen & (await asyncio.to_thread(process_table)).keys()), seen
    return {"duration_ms": duration_ms,
            "peak_core_rss_kib": peak_core, "peak_pair_rss_kib": peak_pair,
            "peak_child_rss_kib": peak_child, "peak_active_pair_rss_kib": peak_active_pair,
            "sample_count": samples, "observed_children": len(seen),
            "outcome": reply["report"].get("graph_recompute")}


def stage(root, binary, revision):
    directory = root / revision
    directory.mkdir(parents=True)
    executable = Path(shutil.copy2(binary, directory / COMPANION))
    executable.chmod(0o755)
    host = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
    arch = {"arm64": "aarch64", "AMD64": "x86_64"}.get(platform.machine(), platform.machine())
    with executable.open("rb") as binary_file:
        digest = hashlib.file_digest(binary_file, "sha256").hexdigest()
    (directory / "manifest.json").write_text(json.dumps({
        "revision": revision, "platform": f"{host}-{arch}", "protocol": 1, "sha256": digest,
    }), encoding="utf-8")
    return directory


async def patch(rpc, **fields):
    return await rpc.result("config.patch", {"path": TARGET, "patch": fields,
                                             "health_check": False, "dry_run": False})


async def check_member(owner, port):
    principal = await owner.result("users.create", {"display_name": "Galaxy QA Member", "role": "member"})
    ticket = await owner.result("gateway.ticket.create", {"user_id": principal["user"]["user_id"]})
    identity = (await owner.result("users.me"))["user"]
    private_partition = f"main__{identity['user_id']}"
    await seed(owner, 1, private_partition)
    assert (await graph(owner, private_partition))["total"] == 1
    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
        member = Gateway(ws)
        await member.result("connect", {"client_type": "panel", "bootstrap_ticket": ticket["ticket"],
                                        "device_id": "qa-graph-member", "device_name": "Graph QA"})
        assert await discovery(member) is None
        hidden = await member.result("graph.query", {"agent_id": private_partition, "limit": 100})
        assert hidden["total"] == 0, hidden
        assert (await graph(member))["total"] > 0


async def wait_for_child(pid):
    async with asyncio.timeout(12):
        while True:
            current = children(pid, await asyncio.to_thread(process_table))
            if current:
                assert len(current) == 1, current
                return next(iter(current))
            await asyncio.sleep(0.05)


def stage_faults(root, providers, revision):
    source = root / "fault_provider.rs"
    source.write_text(r'''
use std::io::{self, Read, Write};

fn main() -> io::Result<()> {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input)?;
    if input.ends_with(br#""kind":"handshake"}}"#) {
        let payload = br#"{"version":1,"message":{"kind":"handshake"}}"#;
        let mut output = io::stdout().lock();
        output.write_all(&(payload.len() as u32).to_be_bytes())?;
        output.write_all(payload)?;
        output.flush()?;
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    if executable.parent().and_then(|p| p.file_name()).is_some_and(|p| p == "qa-stall") {
        std::thread::sleep(std::time::Duration::from_secs(180));
    }
    std::process::exit(17);
}
''', encoding="utf-8")
    executable = root / f"fault-provider{SUFFIX}"
    subprocess.run(["rustc", "--edition=2021", str(source), "-o", str(executable)], check=True)
    for fault in ("qa-crash", "qa-stall"):
        stage(providers, executable, fault)
    stage(providers, revision, "qa-v2")


async def reload_revision(rpc, config, current, replacement):
    text = config.read_text(encoding="utf-8")
    updated, count = re.subn(rf'(?m)^provider_revision\s*=\s*"{re.escape(current)}"$',
                             f'provider_revision = "{replacement}"', text)
    assert count == 1, count
    # Atomic replace avoids a watcher reading an incomplete configuration.
    pending = config.with_suffix(".tmp")
    pending.write_text(updated, encoding="utf-8")
    pending.replace(config)
    await rpc.result("config.reload")


async def exercise_replacement(rpc, pid, port, config, root, companion, output):
    providers = root / "install" / "aleph-providers" / "graph"
    await asyncio.to_thread(stage_faults, root, providers, companion)
    incumbent = await discovery(rpc)
    rejected = await patch(rpc, provider_revision="qa-missing")
    assert TARGET not in rejected.get("live_applied", []), rejected
    status = await discovery(rpc)
    assert status["desired_revision"] == "qa-missing", status
    assert status["effective_revision"] == incumbent["effective_revision"], status
    assert status["owner_generation"] == incumbent["owner_generation"], status
    assert status["failure_reason"] == "artifact_unavailable", status

    assert TARGET in (await patch(rpc, provider_revision="qa-crash"))["live_applied"]
    crashed = await measure_job(rpc, pid)
    assert crashed["outcome"] == "failed", crashed
    assert derived(await graph(rpc)) == output

    assert TARGET in (await patch(rpc, provider_revision="qa-stall"))["live_applied"]
    timeout = await measure_job(rpc, pid)
    assert timeout["outcome"] == "failed" and timeout["duration_ms"] >= 40_000, timeout
    assert timeout["observed_children"] == 1, timeout
    assert derived(await graph(rpc)) == output

    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
        observer = Gateway(ws)
        await observer.result("connect", {"client_type": "cli"})
        async with asyncio.TaskGroup() as group:
            waiting = group.create_task(rpc.result("dreaming.run_now"))
            stalled_pid = await wait_for_child(pid)
            assert (await discovery(observer))["state"] == "active"
            assert derived(await graph(observer)) == output
            await reload_revision(observer, config, "qa-stall", "qa-v2")
            status = await discovery(observer)
            assert status["effective_revision"] == "qa-v2", status
            assert status["owner_generation"] > incumbent["owner_generation"], status
            assert stalled_pid not in await asyncio.to_thread(process_table)
        assert waiting.result()["report"]["graph_recompute"] == "skipped: Retired"
    retry = await measure_job(rpc, pid)
    assert retry["outcome"] == "published", retry
    assert derived(await graph(rpc)) == output
    print(json.dumps({"crash": crashed, "timeout": timeout, "recovered": retry}), flush=True)


async def exercise_small_partition(rpc, pid, root, args):
    database = root / "home" / ".aleph" / "metadata.db"

    def counts():
        with contextlib.closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            return tuple(db.execute(f"SELECT COUNT(*) FROM {table} WHERE agent_id = 'main'").fetchone()[0]
                         for table in ("notes_graph_cache", "notes_graph_insights", "notes_graph_related"))

    for size in (1, 0):
        if size == 0:
            await seed(rpc, args.nodes, body_repeats=args.body_repeats)
            assert (await measure_job(rpc, pid))["outcome"] == "published"
        assert all(counts()), counts()
        for index in range(size, args.nodes):
            await rpc.result("graph.delete_note", {"agent_id": "main", "node_id": f"reference/qa-{index:04d}"})
        assert any(counts()), counts()
        result = await measure_job(rpc, pid)
        assert result["outcome"] == "published" and result["observed_children"] == 0, result
        assert counts() == (0, 0, 0), counts()
    await seed(rpc, args.nodes, body_repeats=args.body_repeats)
    print(json.dumps({"small_partition": "all three caches cleared at one and zero notes"}), flush=True)


async def shutdown_with_active_child(rpc, process, port, config):
    await reload_revision(rpc, config, "qa-v2", "qa-stall")
    assert (await discovery(rpc))["effective_revision"] == "qa-stall"
    job = asyncio.create_task(rpc.result("dreaming.run_now"))
    try:
        child = await wait_for_child(process.pid)
        async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
            control = Gateway(ws)
            await control.result("connect", {"client_type": "cli"})
            assert (await discovery(control))["state"] == "active"
            await control.result("daemon.shutdown")
        await asyncio.wait_for(process.wait(), 15)
        assert process.returncode == 0, process.returncode
        assert child not in await asyncio.to_thread(process_table), child
        print(json.dumps({"active_shutdown": "child reaped"}), flush=True)
    finally:
        if not job.done():
            job.cancel()
        await asyncio.gather(job, return_exceptions=True)


async def run(args, root):
    model = Model()
    async with await asyncio.start_server(model.handle, HOST, 0) as server:
        port = socket_port()
        config, env = configure(root, port, server.sockets[0].getsockname()[1])
        log_path = root / "gateway.log"
        with log_path.open("wb") as log:
            started = time.monotonic()
            process = await asyncio.create_subprocess_exec(str(args.server), "--port", str(port), "start",
                                                            cwd=root, env=env, stdout=log, stderr=log)
            try:
                async with await connect(process, port) as ws:
                    rpc = Gateway(ws)
                    await rpc.result("connect", {"client_type": "cli"})
                    ready_ms = round((time.monotonic() - started) * 1000)
                    if not args.baseline:
                        for _ in range(3):
                            status = await discovery(rpc)
                            assert status and status["state"] == "idle", status
                            assert not children(process.pid, await asyncio.to_thread(process_table))
                    idle = await asyncio.to_thread(process_table)
                    await seed(rpc, args.nodes, body_repeats=args.body_repeats)
                    before = await graph(rpc)
                    assert before["total"] == args.nodes, before["total"]
                    assert not any(derived(before).values())
                    jobs = []
                    for _ in range(args.jobs):
                        jobs.append(await measure_job(rpc, process.pid))
                        output = derived(await graph(rpc))
                        assert output["communities"] and output["related"] and output["bridges"], output
                        if not args.baseline:
                            assert jobs[-1]["outcome"] == "published", jobs[-1]
                    fingerprint = hashlib.sha256(json.dumps(output, sort_keys=True).encode()).hexdigest()
                    print(json.dumps({"ready_ms": ready_ms, "core_idle_rss_kib": idle[process.pid][2],
                                      "nodes": args.nodes, "jobs": jobs, "derived_sha256": fingerprint}), flush=True)
                    if not args.measure_only and not args.baseline:
                        await check_member(rpc, port)
                        disabled = await patch(rpc, enabled=False)
                        assert TARGET in disabled["live_applied"], disabled
                        assert (await discovery(rpc))["state"] == "disabled"
                        disabled_job = await measure_job(rpc, process.pid)
                        assert disabled_job["outcome"] == "skipped: Disabled", disabled_job
                        assert derived(await graph(rpc)) == output
                        assert TARGET in (await patch(rpc, enabled=True))["live_applied"]
                        assert (await measure_job(rpc, process.pid))["outcome"] == "published"
                        if args.companion:
                            await exercise_replacement(rpc, process.pid, port, config, root, args.companion, output)
                            await exercise_small_partition(rpc, process.pid, root, args)
                            await shutdown_with_active_child(rpc, process, port, config)
                            return
                    await rpc.result("daemon.shutdown")
                await asyncio.wait_for(process.wait(), 45)
                assert process.returncode == 0, process.returncode
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--companion", type=Path, help="stage a private copy to exercise live replacement")
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--measure-only", action="store_true")
    parser.add_argument("--nodes", type=int, default=12)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--body-repeats", type=int, default=90)
    args = parser.parse_args()
    if args.nodes < 9 or args.jobs < 1 or not 1 <= args.body_repeats <= 1600:
        parser.error("use at least nine nodes, one job and 1–1600 body repetitions")
    args.server = args.server.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="aleph-graph-qa-") as directory:
        root = Path(directory).resolve()
        if args.companion:
            args.companion = args.companion.resolve(strict=True)
            install = root / "install"
            install.mkdir()
            args.server = Path(shutil.copy2(args.server, install / args.server.name))
            providers = install / "aleph-providers" / "graph"
            stage(providers, args.companion, "qa-v1")
            (providers / "default-revision").write_text("qa-v1\n", encoding="utf-8")
        try:
            asyncio.run(run(args, root))
        except Exception:
            log = root / "gateway.log"
            if log.exists():
                print("\n".join(log.read_text(errors="replace").splitlines()[-50:]), file=sys.stderr)
            raise


if __name__ == "__main__":
    main()
