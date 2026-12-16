import tomllib
from records9 import parse, require, sha
from service import NAMES, encode, envelope, inventory, message, patch


from ledger import vector, receipt, snapshots
from capture10 import read
from schedule10 import slots
from history import judge
from records9 import file_hash


def live(run):
    m = run["manifest"]
    spec = m["spec"]
    s = spec["schedule"]
    a = run["inventory"]
    frames = run["frames"]
    require(
        slots(m["origin"], s["t"], spec["vector"], spec["mode"]) == run["schedule"],
        "regenerated schedule",
    )
    start, end = inventory(a, spec["condition"])
    base = vector(start)
    last = vector(end)
    make = snapshots(start)
    require(
        sha(make(10))
        == "c2aeda36e3b25b71fbd5c79e34406713511e91c09418c033bf735670fba582eb",
        "anchor contract",
    )
    require(make(last) == encode(dict(capabilities=end, cursor=9)), "end contract")
    (pre,) = a["prewrite"]
    require(
        pre["socket"] == 0
        and parse(pre["request"])
        == dict(id=pre["id"], jsonrpc="2.0", method="config.patch", params=patch(99)),
        "prewrite",
    )
    receipt(envelope(pre["raw"], pre["id"]), 10, 99)
    require(
        pre["end"] <= a["before"][0]["start"]
        and a["before"][-1]["end"] <= min(f["start"] for f in frames)
        and max(max(f["end"], f["returned"]) for f in frames) <= a["after"][0]["start"],
        "boundaries",
    )
    value = 99
    operations = []
    reads = []
    seen = {}
    traces = set()
    expected = {}
    resolution = m["resolution"]

    def digest(v):
        if v not in expected:
            expected[v] = sha(make(v))
        return expected[v]

    for f in frames:
        i = f["socket"]
        k = f["id"]
        p = seen.get(i)
        seen[i] = f
        if p:
            require(
                p["returned"] <= f["start"]
                and p["end"] <= f["received"]
                and p["round"] < f["round"],
                "fifo",
            )
        require(f["request"] == message(f), "request bytes")
        o = envelope(f["raw"], k)
        trace = parse(f["raw"])["traceparent"]
        require(trace not in traces, "trace reuse")
        traces.add(trace)
        op = dict(
            id=k,
            socket=i,
            start=f["start"],
            end=f["end"],
            epoch=f["epoch"],
            write=f["write"],
            position=f["round"],
        )
        if i == 0:
            new = 100 + f["round"] % 2
            receipt(o, value, new)
            value = new
            operations.append(op)
        else:
            v = vector(o["capabilities"])
            require(sha(encode(o)) == digest(v), "complete descriptor")
            reads.append(dict(**op, revision=v))
    configs = [
        tomllib.loads(run["config"][k + ".toml"]) for k in ("start", "anchor", "end")
    ]
    for c, want in zip(configs, (10, 99, value)):
        backends = c["search"]["backends"]
        require(set(backends) == set(NAMES), "config keys")
        for b in backends.values():
            require(
                b.pop("min_request_interval_ms") == want
                and b["provider_type"] == "searxng"
                and b["base_url"] == "https://search.invalid"
                and not b.get("allow_private_upstream"),
                "effective input",
            )
    require(configs[1] == configs[2], "config drift")
    result = dict(
        operations=operations,
        anchor=base,
        reads=reads,
        batches=[],
        unknown=[],
        contradictions=[],
        edges=[],
        resolution=resolution,
        boot=m["identity"]["boot"],
    )
    if last - base != len(operations):
        result["unknown"].append("unexplained advance")
        return result
    for j, f in enumerate([pre] + operations):
        result["batches"].append(
            dict(
                id=f["id"],
                ordinal=j,
                revision=base + j,
                digest=digest(base + j),
                rows=1000,
            )
        )
    for r in reads:
        r["ordinal"] = r["revision"] - base
    return result


def decide(ledger, mode, budget=1000000):
    n = {"natural": 405, "sync": 405, "delay": 4, "estimate": 35, "readonly": 0}[mode]
    require(
        len(ledger["operations"]) == n
        and all(w.get("status", "applied") == "applied" for w in ledger["operations"]),
        "ineffective or missing write",
    )
    return judge(ledger, budget)


def prove(run, budget=1000000):
    ledger = live(run)
    proof = decide(ledger, run["manifest"]["spec"]["mode"], budget)
    proof.update(batches=ledger["batches"], inferred=True)
    return proof


def analyze(root, spec):
    r = read(root, spec)
    p = prove(r)
    require(p["verdict"] == "unique", p["verdict"])
    idx = {a["id"]: a for a in p["assignments"]}
    resources = r["resources"]
    m = r["manifest"]
    frames = {f["id"]: f for f in r["frames"]}
    reads = []
    writes = []
    for f in frames.values():
        entry = {
            k: f[k]
            for k in "id round socket write plan enqueue start returned received end queued outstanding length sha".split()
        }
        entry.update(resolution=m["resolution"])
        if f["socket"]:
            w = frames.get(f["write"])
            entry.update(
                idx[f["id"]], write_start=w and w["start"], write_end=w and w["end"]
            )
            reads.append(entry)
        else:
            writes.append(entry)
    return dict(
        **spec,
        service_incidents=r["service_incidents"],
        identity=m["identity"],
        digest=file_hash(root / "frames.jsonl.gz"),
        reads=reads,
        writes=writes,
        proof=p,
        authority=r["authority"],
        cpu=resources[-1]["cpu"] - resources[0]["cpu"],
        rss=max(x["rss"] for x in resources),
    )
