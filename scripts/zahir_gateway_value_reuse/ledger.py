import tomllib
from records9 import parse, require, sha
from service import NS, NAMES, encode, envelope, inventory, message, patch, schedule


def delta(rows, changes, revision):
    result = rows.copy()
    for key, value in changes.items():
        if value is None:
            del result[key]
        else:
            result[key] = revision
    return result


def receipt(r, old, new):
    require(
        r["success"] is True
        and r["live_applied"] == r["applied_sections"] == ["search"]
        and not r["warnings"]
        and r["reload_impact"]["kind"] == "live",
        "receipt",
    )
    expected = [
        dict(
            new_value=new,
            old_value=old,
            path=f"search.backends.{k}.min_request_interval_ms",
        )
        for k in NAMES
    ]
    require(encode(r["diff"]) == encode(expected), "effective diff")


def vector(rows):
    require(
        [x["descriptor"]["id"] for x in rows] == [NS + "/" + k for k in NAMES],
        "ordered IDs",
    )
    values = [x["descriptor"]["revision"] for x in rows]
    require(
        all(type(x) is int and x >= 0 for x in values) and len(set(values)) == 1,
        "mixed rows",
    )
    return values[0]


def snapshots(anchor):
    def make(v):
        for row in anchor:
            row["descriptor"]["revision"] = v
        return encode(dict(capabilities=anchor, cursor=9))

    return make


def live(run):
    m = run["manifest"]
    spec = m["spec"]
    s = spec["schedule"]
    a = run["inventory"]
    frames = run["frames"]
    require(
        schedule(m["origin"], s["t"], s["rounds"], spec["mode"]) == run["schedule"],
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


def build_ledger(run):
    if "manifest" in run:
        return live(run)
    rows = run["anchor"]
    version = max(rows.values())
    batches = [dict(ordinal=0, rows=rows)]
    result = dict(
        anchor=rows,
        operations=run["operations"],
        reads=[],
        edges=[],
        unknown=[],
        contradictions=[],
        batches=[],
    )
    seen = set()
    for op in run["operations"]:
        if op["id"] in seen:
            result["contradictions"].append("collision")
        if op["epoch"] != run["epoch"]:
            result["contradictions"].append("authorization")
        seen.add(op["id"])
        status = op["status"]
        if status == "applied" and op["delta"]:
            version += 1
            rows = delta(rows, op["delta"], version)
            batches.append(dict(ordinal=len(batches), rows=rows, id=op["id"]))
        elif (
            status not in ("noop", "rollback", "exhausted")
            or not op.get("verified")
            or op["delta"]
        ):
            result["unknown"].append(status)
    if rows != run["final"]:
        result["unknown"].append("unexplained advance")
    if not result["unknown"] and not result["contradictions"]:
        result["batches"] = batches
    return result
