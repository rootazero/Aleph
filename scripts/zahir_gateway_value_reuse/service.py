import asyncio
import gzip
import math
import re
import sys
import time
import tempfile
import subprocess
import uuid
import json
from contextlib import AsyncExitStack
from fractions import Fraction
from pathlib import Path
from time import monotonic_ns as now
from records9 import require, parse, sha, dump, file_hash, seal

NS = "aleph/search/providers"
CHANNEL = "aleph/gateway/channels"
NAMES = [f"test-{i:04}" for i in range(1000)]
DESCRIBE = "capabilities.describe"
OFFSETS = (-10, 5, 40, 85, 96, 99, 100, 102, 110, 150)


def encode(o):
    return json.dumps(o, ensure_ascii=False, separators=(",", ":"))


def patch(value):
    return dict(
        path="search",
        patch=dict(backends={k: dict(min_request_interval_ms=value) for k in NAMES}),
        dry_run=False,
    )


def schedule(epoch_ns, t_ns, rounds, mode):
    require(mode in ("natural", "sync", "readonly", "estimate", "delay"), "mode")
    result = []
    interval = max(3 * t_ns, 80_000_000)
    params = [patch(100), patch(101)]
    for r in range(rounds):
        t = epoch_ns + interval * r
        w = 10000 + 4 * r
        if mode != "readonly":
            result.append(
                dict(
                    id=w,
                    socket=0,
                    write=w,
                    plan=t,
                    round=r,
                    method="config.patch",
                    params=params[r % 2],
                )
            )
        if mode == "estimate":
            continue
        for s, i in enumerate((0, 3, 7), 1):
            d = (
                0
                if mode == "sync"
                else round(Fraction(OFFSETS[(r + i) % 10] * t_ns, 100))
            )
            result.append(
                dict(
                    id=w + s,
                    socket=s,
                    write=None if mode == "readonly" else w,
                    plan=t + d,
                    round=r,
                    method=DESCRIBE,
                    params=dict(namespace=NS),
                )
            )
    if mode == "delay":
        require(rounds == 4, "controlled length")
        for s in result:
            if s["id"] in (10000, 10003):
                s["after"] = {10000: 10009, 10003: 10012}[s["id"]]
    return sorted(result, key=lambda x: x["plan"])


def message(slot):
    return encode(
        dict(id=slot["id"], jsonrpc="2.0", method=slot["method"], params=slot["params"])
    )


async def dispatch(sockets, slots, frames, events, clock=now):
    queues = [asyncio.Queue() for _ in sockets]
    pending = set()
    requests = {x["id"]: message(x) for x in slots}

    async def sender(i, ws):
        while (f := await queues[i].get()) is not None:
            k = f["id"]
            if "after" in f:
                async with asyncio.timeout(20):
                    while "end" not in frames.get(f["after"], {}):
                        await asyncio.sleep(0.001)
            pending.add(k)
            f["start"] = clock()
            async with asyncio.timeout(20):
                await ws.send(f["request"])
            f["returned"] = clock()

    async def receiver(i, ws):
        for expected in (s["id"] for s in slots if s["socket"] == i):
            while True:
                raw = await ws.recv()
                received = clock()
                o = parse(raw)
                end = clock()
                if "id" in o:
                    break
                events.append(dict(socket=i, raw=raw, received=received, end=end))
            k = o["id"]
            require(k == expected and k in pending, "unexpected reply")
            pending.remove(k)
            f = frames[k]
            f.update(raw=raw, received=received, end=end)
            require(
                "error" not in o and end - f["start"] <= 20_000_000_000,
                "rpc error or timeout",
            )

    async def drain_idle_writer():
        while True:
            raw = await sockets[0].recv()
            received = clock()
            require("id" not in parse(raw), "unexpected idle writer reply")
            events.append(dict(socket=0, raw=raw, received=received, end=clock()))

    async def watchdog():
        while (
            len(frames) < len(slots)
            or pending
            or any("end" not in f for f in frames.values())
        ):
            await asyncio.sleep(0.2)
            require(
                all(clock() - frames[k]["start"] <= 20_000_000_000 for k in pending),
                "timeout",
            )

        if idle is not None:
            idle.cancel()

    async with asyncio.TaskGroup() as tasks:
        idle = None
        if not any(s["socket"] == 0 for s in slots):
            idle = tasks.create_task(drain_idle_writer())
        for i, ws in enumerate(sockets):
            tasks.create_task(sender(i, ws))
            tasks.create_task(receiver(i, ws))
        tasks.create_task(watchdog())
        for s in slots:
            while (remaining := s["plan"] - clock()) > 0:
                await asyncio.sleep(remaining / 1e9)
            i = s["socket"]
            f = dict(
                **s,
                request=requests[s["id"]],
                enqueue=clock(),
                queued=queues[i].qsize(),
                outstanding=len(pending),
            )
            frames[s["id"]] = f
            queues[i].put_nowait(f)
        for q in queues:
            q.put_nowait(None)


def check_view(role, full, search, channels, listing, n):
    require(role["role"] == "operator" and role["authorized"] is True, "role")
    require(
        len(full) == 1040 + n
        and len(search) == 1000
        and len(channels) == len(listing) == n,
        "inventory size",
    )
    desc = [x["descriptor"] for x in full]
    ids = [d["id"] for d in desc]
    require(
        len(set(ids)) == len(ids)
        and CHANNEL in ids
        and sum(d["namespace"] == "aleph/gateway/channel-types" for d in desc) == 19,
        "bindings",
    )
    for ns, rows in ((NS, search), (CHANNEL, channels)):
        require(
            encode([x for x in full if x["descriptor"]["namespace"] == ns])
            == encode(rows),
            "ordered subset",
        )
    require(
        [x["descriptor"]["id"] for x in search] == [NS + "/" + k for k in NAMES],
        "search order",
    )
    names = {f"fixture-{i}" for i in range(n)}
    require(
        names
        == {x["id"] for x in listing}
        == {x["descriptor"]["provider_status"]["channel_id"] for x in channels},
        "instances",
    )


def envelope(raw, k):
    o = parse(raw)
    trace = o["traceparent"]
    require(
        re.fullmatch("00-[0-9a-f]{32}-[0-9a-f]{16}-01", trace)
        and int(trace[3:35], 16)
        and int(trace[36:52], 16),
        "trace",
    )
    require(
        raw == encode(dict(id=k, jsonrpc="2.0", result=o["result"], traceparent=trace)),
        "wire",
    )
    return o["result"]


def inventory(data, n):
    roles = [parse(f["raw"])["result"] for f in data["roles"]]
    require(len(roles) == 4, "roles")
    for i, f in enumerate(data["roles"]):
        require(
            f["socket"] == i
            and parse(f["raw"])["id"] == f["id"]
            and parse(f["request"])["method"] == "connect",
            "role socket",
        )
    views = []
    for stage in ("before", "after"):
        group = data[stage]
        require(len(group) == 16, "inventory")
        first = None
        for i in range(4):
            results = []
            for f, ns in zip(group[4 * i : 4 * i + 4], (None, NS, CHANNEL, "list")):
                req = parse(f["request"])
                require(
                    f["socket"] == i
                    and req["id"] == f["id"]
                    and req["method"] == ("channels.list" if ns == "list" else DESCRIBE)
                    and req["params"]
                    == ({} if ns in ("list", None) else {"namespace": ns}),
                    "scope",
                )
                a = envelope(f["raw"], f["id"])
                require(ns == "list" or a["cursor"] == 9, "cursor")
                results.append(a["channels" if ns == "list" else "capabilities"])
            check_view(roles[i], *results, n)
            if first is None:
                first = results
            require(encode(first) == encode(results), "socket drift")
        views.append(first)
    a, b = views
    require(
        [x["descriptor"]["id"] for x in a[0]] == [x["descriptor"]["id"] for x in b[0]],
        "order",
    )
    for v in views:
        for row in v[0]:
            if row["descriptor"]["namespace"] == NS:
                row["descriptor"]["revision"] = 0
    require(
        encode(a[0]) == encode(b[0]) and encode(a[2:]) == encode(b[2:]),
        "steady inventory",
    )
    return [
        envelope(data[s][1]["raw"], data[s][1]["id"])["capabilities"]
        for s in ("before", "after")
    ]


def sample(pid, binary):
    raw = subprocess.check_output(
        ["ps", "-p", str(pid), "-o", "lstart=,nice=,rss=,time=,comm="], text=True
    ).strip()
    *start, priority, rss, cpu, comm = raw.split(maxsplit=8)
    require(comm == str(binary), "binary identity")
    minutes, seconds = cpu.split(":")
    return dict(
        started=" ".join(start),
        priority=int(priority),
        rss=int(rss),
        cpu=int(minutes) * 60 + float(seconds),
        raw=raw,
        ts=now(),
    )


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
        proc = await asyncio.create_subprocess_exec(
            *args, cwd=root, env=env, stdout=stdout, stderr=err
        )
        pid = proc.pid
        identity = dict(pid=pid, binary=digest, boot=uuid.uuid4().hex)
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
                await call("prewrite", 0, "config.patch", patch(99))
                (out / "config/anchor.toml").write_bytes(config.read_bytes())
                await views("before")
                start = now() + max(500_000_000, spec["schedule"]["t"])
                slots = schedule(
                    start,
                    spec["schedule"]["t"],
                    spec["schedule"]["rounds"],
                    spec["mode"],
                )
                dump(
                    out / "manifest.json",
                    dict(
                        version="r9-v1",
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
