import asyncio
import gzip
import math
import re
import sys
import time
import tempfile
import subprocess
import uuid
from contextlib import AsyncExitStack
from pathlib import Path
from time import monotonic_ns as now
from records9 import require, parse, sha, dump, file_hash, seal


from records9 import check_frame, verify
from service import (
    NS,
    CHANNEL,
    NAMES,
    DESCRIBE,
    encode,
    message,
    patch,
    sample,
    dispatch,
    inventory,
)
from schedule10 import slots as grid
from seals10 import encoded


async def capture(spec, out):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "qa/channels"))
    import webhook_provider_lifecycle as wh

    out.mkdir(mode=0o700)
    (out / "config").mkdir()
    n = spec["condition"]
    binary = Path(spec["server"])
    port = wh.socket_port()
    fixture = wh.socket_port()
    require(port != fixture, "port")
    digest = file_hash(binary)
    frames = {}
    events = []
    data = dict(roles=[], before=[], after=[], prewrite=[])
    resources = []
    slots = []
    with (
        tempfile.TemporaryDirectory(dir=spec["home"]) as t,
        (out / "server.log").open("xb") as err,
        (out / "service.out").open("xb") as stdout,
    ):
        root = Path(t)
        env = wh.configure(root, port, fixture, False)
        base = root / "a"
        Path(env["ALEPH_HOME"]).rename(base)
        env.update(
            ALEPH_HOME=str(base),
            TMPDIR=t,
            TOKIO_WORKER_THREADS="8",
            RUST_MIN_STACK="268435456",
            CARGO_NET_OFFLINE="true",
            RUSTUP_AUTO_INSTALL="0",
        )
        config = base / "config.toml"
        text = re.sub(r"(?ms)^\[channels\..*?(?=^\[cron\])", "", config.read_text())
        for i in range(n):
            text += f'\n[channels.fixture-{i}]\ntype="webhook"\nenabled=false\npath="/webhook/fixture-{i}"\n'
        text += '\n[search]\nweb_fetch_fallback=false\nmax_results=5\nenabled=true\ndefault_provider="test-0000"\n'
        for k in NAMES:
            text += f'[search.backends.{k}]\nprovider_type="searxng"\nbase_url="https://search.invalid"\nmin_request_interval_ms=10\n'
        config.write_text(text)
        (out / "config/start.toml").write_text(text)
        args = [str(binary), "--port", str(port), "start"]
        dump(out / "launch.json", dict(args=args, env=env, cwd=t))
        boot = subprocess.check_output(
            ["sysctl", "-n", "kern.bootsessionuuid"], text=True
        ).strip()
        proc = await asyncio.create_subprocess_exec(
            *args, cwd=root, env=env, stdout=stdout, stderr=err
        )
        pid = proc.pid
        identity = dict(
            pid=pid, binary=digest, start=now(), uuid=str(uuid.uuid4()), boot=boot
        )
        epoch = uuid.uuid4().hex

        def record():
            a = sample(pid, binary)
            require(
                identity.setdefault("started", a["started"]) == a["started"],
                "os identity",
            )
            resources.append(dict(identity=identity, **a))

        async def monitor():
            while True:
                await asyncio.sleep(0.5)
                await asyncio.to_thread(record)

        try:
            async with AsyncExitStack() as stack:
                ws = [
                    await stack.enter_async_context(await wh.connect(proc, port))
                    for _ in range(4)
                ]
                record()
                k = 30000

                async def call(tag, i, method, params):
                    nonlocal k
                    k += 1
                    f = dict(id=k, socket=i, method=method, params=params)
                    f.update(request=message(f), start=now())
                    data[tag].append(f)
                    async with asyncio.timeout(20):
                        await ws[i].send(f["request"])
                        f["returned"] = now()
                        while True:
                            raw = await ws[i].recv()
                            o = parse(raw)
                            if "id" in o:
                                break
                            events.append(dict(socket=i, raw=raw, end=now()))
                        f.update(raw=raw, end=now())
                        require(o["id"] == k and "result" in o, "control response")

                async def views(tag):
                    for i in range(4):
                        for p in ({}, dict(namespace=NS), dict(namespace=CHANNEL)):
                            await call(tag, i, DESCRIBE, p)
                        await call(tag, i, "channels.list", {})

                for i in range(4):
                    await call("roles", i, "connect", dict(client="z9", version="1"))
                for i, sock in enumerate(ws):
                    data["roles"][i].update(
                        local=sock.local_address, remote=sock.remote_address
                    )
                await call("prewrite", 0, "config.patch", patch(99))
                (out / "config/anchor.toml").write_bytes(config.read_bytes())
                await views("before")
                start = now() + max(500_000_000, spec["schedule"]["t"])
                slots = grid(start, spec["schedule"]["t"], spec["vector"], spec["mode"])
                dump(
                    out / "manifest.json",
                    dict(
                        version="r10-v1",
                        identity=identity,
                        role="operator",
                        epoch=epoch,
                        resolution=math.ceil(
                            time.get_clock_info("monotonic").resolution * 1e9
                        ),
                        spec=spec,
                        origin=start,
                    ),
                )
                record()
                task = asyncio.create_task(monitor())
                try:
                    await dispatch(ws, slots, frames, events)
                finally:
                    task.cancel()
                    await asyncio.gather(task, return_exceptions=True)
                    if not task.cancelled():
                        task.result()
                record()
                await views("after")
                record()
        finally:
            if proc.returncode is None:
                proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), 15)
                except TimeoutError:
                    proc.kill()
                    await proc.wait()
            dump(out / "exit.json", dict(code=proc.returncode, identity=identity))
            dump(out / "inventory.json", data)
            dump(out / "events.json", events)
            (out / "config/end.toml").write_bytes(config.read_bytes())
            for name, items in [("resources", resources), ("schedule", slots)]:
                with (out / (name + ".jsonl")).open("x") as stream:
                    for x in items:
                        print(encode(x), file=stream)
            with gzip.open(out / "frames.jsonl.gz", "xt", compresslevel=1) as stream:
                for f in frames.values():
                    raw = f.get("raw", "")
                    print(
                        encode(
                            dict(
                                **f,
                                identity=identity,
                                epoch=epoch,
                                length=len(raw.encode()),
                                sha=sha(raw),
                            )
                        ),
                        file=stream,
                    )
            seal(out)


def read(root: Path, spec) -> dict:
    verify(root)

    def load(name):
        return parse((root / name).read_bytes())

    def stream(name):
        return [parse(s) for s in (root / name).read_bytes().splitlines()]

    m = load("manifest.json")
    identity = m["identity"]
    exit_record = load("exit.json")
    require(
        m["version"] == "r10-v1" and m["role"] == "operator" and m["resolution"] > 0,
        "version or role",
    )
    require(
        exit_record["identity"] == identity and exit_record["code"] == 0,
        "exit identity",
    )
    resources = stream("resources.jsonl")
    last = -1
    cpu = 0
    for item in resources:
        require(item["identity"] == identity, "resource identity")
        require(
            item["ts"] > last and item["cpu"] >= cpu and item["rss"] > 0,
            "resource clock",
        )
        last = item["ts"]
        cpu = item["cpu"]
    schedule = stream("schedule.jsonl")
    slots = {x["id"]: x for x in schedule}
    require(
        len(slots) == len(schedule) > 0 and len(resources) >= 2, "incomplete manifest"
    )
    frames = []
    seen = set()
    run = dict(
        manifest=m,
        schedule=schedule,
        slots=slots,
        frames=frames,
        resources=resources,
        inventory=load("inventory.json"),
        config={p.name: p.read_text() for p in (root / "config").glob("*.toml")},
    )
    with gzip.open(root / "frames.jsonl.gz") as stream_file:
        for line in stream_file:
            f = parse(line)
            check_frame(f, run)
            require(f["id"] not in seen, "duplicate id")
            seen.add(f["id"])
            frames.append(f)
            require(
                resources[0]["ts"] <= f["start"]
                and max(f["end"], f["returned"]) <= last,
                "resource coverage",
            )
    require(seen == slots.keys(), "missing frame")
    run.update(launch=load("launch.json"), events=load("events.json"), exit=exit_record)
    require(
        encoded(spec) == encoded(m["spec"]) and identity["binary"] == spec["binary"],
        "registration",
    )
    require(
        encoded(schedule)
        == encoded(
            grid(m["origin"], spec["schedule"]["t"], spec["vector"], spec["mode"])
        ),
        "schedule",
    )
    args = run["launch"]["args"]
    env = run["launch"]["env"]
    require(
        args == [spec["server"], "--port", args[2], "start"]
        and env["TOKIO_WORKER_THREADS"] == "8"
        and env["RUST_MIN_STACK"] == "268435456",
        "launch",
    )
    run["service_incidents"] = check_samples(run)
    data = run["inventory"]
    check_controls(
        data["roles"] + data["prewrite"] + data["before"] + data["after"],
        resources[0]["ts"],
        last,
    )
    inventory(data, spec["condition"])
    run["authority"] = authority(run)
    local = set()
    for f in run["inventory"]["roles"]:
        require(
            f["remote"] == ["127.0.0.1", int(args[2])] and f["local"][0] == "127.0.0.1",
            "endpoint",
        )
        local.add(tuple(f["local"]))
    require(len(local) == 4, "connection reuse")
    for f in frames:
        require(
            f["end"] - f["start"] <= 20000000000 and f["request"] == message(f),
            "deadline or bytes",
        )
    for e in run["events"]:
        require("id" not in parse(e["raw"]) and e["socket"] in range(4), "notification")
    return run


def check_controls(frames, first, last):
    for k, f in enumerate(frames, 30001):
        response = parse(f["raw"])
        require(
            type(f["id"]) is int
            and f["id"] == k
            and f["request"] == message(f)
            and type(response["id"]) is int
            and response["id"] == k
            and response["jsonrpc"] == "2.0"
            and "result" in response
            and "error" not in response,
            "control correlation",
        )
        require(
            first <= f["start"] <= f["returned"] <= f["end"] <= last
            and f["end"] - f["start"] <= 20_000_000_000,
            "control timeline",
        )
        first = f["end"]


def check_samples(run):
    i = run["manifest"]["identity"]
    require(
        len(run["resources"]) >= 4 and type(i["pid"]) is int and i["pid"] > 0, "samples"
    )
    changed = False
    for s in run["resources"]:
        fields = s["raw"].split(maxsplit=len(i["started"].split()) + 3)
        require(
            len(fields) >= 5
            and " ".join(fields[:-4]) == s["started"] == i["started"]
            and type(s["priority"]) is int
            and fields[-4] == str(s["priority"])
            and fields[-1] == run["launch"]["args"][0],
            "server identity",
        )
        changed |= s["priority"] != 0
    require(
        not changed or run["manifest"].get("spec", {}).get("stage") == "aa",
        "service priority",
    )
    return ["priority"] if changed else []


def authority(run):
    data = run["inventory"]
    result = []
    require(len(data["roles"]) == 4, "roles")
    for i, f in enumerate(data["roles"]):
        role = parse(f["raw"])["result"]
        require(
            type(f["socket"]) is int
            and f["socket"] == i
            and role["authorized"] is True
            and role["role"] == "operator",
            "authority",
        )
        result.append(
            dict(
                socket=i,
                identity=run["manifest"]["identity"],
                endpoint="127.0.0.1:" + run["launch"]["args"][2],
                handshake=sha(f["raw"]),
                start=f["start"],
                end=max(x["end"] for x in data["after"] if x["socket"] == i),
                principal_id=None,
                role=role["role"],
                authorized=True,
                scope=NS,
                derived_from=[
                    "loopback",
                    "dispatch.rs",
                    "capabilities.rs",
                    "inventory",
                ],
            )
        )
    return result
