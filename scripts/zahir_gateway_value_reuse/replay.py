import argparse
import csv
import gzip
import json
from collections import defaultdict
from statistics import median
from pathlib import Path
from records9 import parse, require, sha
from campaign import (
    STAGES,
    SEED,
    verify_manifest,
    save,
    load,
    analyze,
    environment,
    control_ids,
    unique,
    calc_protocol,
)
from statistics9 import summary, calibrate, arrivals, draw, WINDOWS, support


def legacy(seen, anchor, writes, start, end):
    lo = anchor + sum(w["end"] < start for w in writes)
    hi = anchor + sum(w["start"] <= end for w in writes)
    return dict(
        seen=seen,
        bounds=[lo, hi],
        verdict="unknown" if lo <= seen <= hi else "violation",
    )


def historical(archive, out):
    out.mkdir()
    writes = []
    targets = []
    seen = set()
    anchor = None
    with (archive / "frames.jsonl").open() as stream:
        for line in stream:
            f = parse(line)
            k = f["k"]
            o = parse(f["raw"])
            require(
                k not in seen
                and k == o["id"] == parse(f["request"])["id"]
                and len(f["raw"].encode()) == f["n"],
                "legacy frame",
            )
            seen.add(k)
            if f["r"] == 0 and f["i"] >= 0:
                writes.append({a: f[a] for a in ("i", "plan", "start", "end")})
            if f["r"] and f["i"] in (-10, 10):
                rows = o["result"]["capabilities"]
                require(len(rows) == 1000, "legacy rows")
                (v,) = {x["descriptor"]["revision"] for x in rows}
                if f["i"] == -10:
                    anchor = v
                else:
                    targets.append((k, v, f["start"], f["end"]))
    require(
        len(seen) == 423 and len(writes) == 105 and len(targets) == 3, "legacy coverage"
    )
    (w,) = [x for x in writes if x["i"] == 9]
    expect = [anchor + 10, anchor + 11]
    rows = [
        dict(
            id=k,
            expected=expect,
            old_pass=v in expect,
            **legacy(v, anchor, writes, start, end),
        )
        for k, v, start, end in sorted(targets)
    ]
    save(
        out / "legacy.json",
        dict(lag=w["start"] - w["plan"], inflight=w["end"] - w["start"], rows=rows),
    )


def ack(t, u, published):
    key = (u["mount"], u["applied"])
    require(
        t["mount"] == u["mount"]
        and t["seq"] == u["seq"] <= u["applied"]
        and key in published
        and max(published[key], t["ns"]) <= u["ns"],
        "ack",
    )


def check_diagnostic(row, length, socket):
    require(
        set(row) == {"cpu", "cursor", "length", "socket", "events"}
        and row["cpu"] >= 0
        and row["cursor"] == 9
        and row["length"] == length
        and row["socket"] == socket
        and len(set(row["events"])) == len(row["events"]),
        "diagnostic",
    )


def diagnostic(folder):
    count = 0
    for path in sorted(folder.glob("*/*/frames.gz")):
        d = path.parent
        pid = load(d / "identity.json")["pid"]
        published = {}
        responses = {}
        series = defaultdict(list)
        events = set()
        instrumented = d.parent.name in ("diag3", "map3")
        for line in (d / "server.log").read_text(errors="replace").splitlines():
            if not line.startswith(("Z9ACK ", "Z8 ")):
                continue
            kind, raw = line.split(" ", 1)
            x = parse(raw)
            require(
                x["pid"] == pid and instrumented and raw not in events,
                "duplicate event",
            )
            events.add(raw)
            if kind == "Z8":
                require(
                    x["id"] not in responses
                    and all(
                        v >= 0 for a in x.values() if isinstance(a, list) for v in a
                    ),
                    "measurement",
                )
                responses[x["id"]] = x
            elif x["event"] == "published":
                published.setdefault((x["mount"], x["seq"]), x["ns"])
            elif x["rpc"] is not None:
                series[x["rpc"]].append(x)
                if x["event"] == "observed":
                    ack(series[x["rpc"]][0], x, published)
        ids = set()
        with gzip.open(path) as stream:
            for line in stream:
                f = parse(line)
                req = parse(f["request"])
                k = req["id"]
                reply = parse(f["raw"])
                require(
                    k not in ids
                    and k == reply["id"]
                    and pid == f["pid"]
                    and sha(f["raw"]) == f["sha"]
                    and len(f["raw"].encode()) == f["length"],
                    "control frame",
                )
                ids.add(k)
                if not instrumented:
                    continue
                if (
                    req["method"] in ("channel.create", "channel.delete")
                    and "result" in reply
                ):
                    require(
                        [e["event"] for e in series[k]] == ["target", "observed"],
                        "missing ack",
                    )
                if (
                    f["tag"] == "steady"
                    and req["params"].get("namespace") == "aleph/search/providers"
                ):
                    m = responses[k]
                    check_diagnostic(
                        dict(
                            cpu=m["rebuild"][3],
                            cursor=reply["result"]["cursor"],
                            length=f["length"],
                            socket=f["client"],
                            events=[k],
                        ),
                        m["bytes"],
                        1 if k == 10144 else 0,
                    )
                    count += k != 10144
        require(
            len(ids) == (189 if "map" in d.parent.name else 185), "control completeness"
        )
    require(count == 210, "marker coverage")


HEAD = {
    "identity": "arm pid boot binary label condition cpu_s rss_KiB",
    "batches": "arm ordinal id revision rows digest",
    "reads": "arm id round socket write plan enqueue start returned received end queued outstanding ordinal k backlog bytes",
    "support": "arm window counts adjacent_ess all_ess",
    "tails": "arm window endpoint ns",
    "arrival": "arm rate p95_ns",
    "pairs": "condition endpoint ratios",
    "noise": "condition endpoint statistics",
    "exclusions": "group reasons",
}


def report(tables, name, a, weights=None):
    i = a["identity"]
    tables["identity"].append(
        [
            name,
            i["pid"],
            i["boot"],
            i["binary"],
            a["label"],
            a["condition"],
            a["cpu"],
            a["rss"],
        ]
    )
    tables["reads"].extend([name, *d] for d in a["details"])
    for b in a["batches"]:
        tables["batches"].append(
            [name, *[b[k] for k in ("ordinal", "id", "revision", "rows", "digest")]]
        )
    if not a["rows"]:
        return
    tables["arrival"].append([name, *arrivals(a["rows"])])
    info = support(a, weights)[0] if weights else {}
    for s, span in WINDOWS.items():
        if s in info:
            tables["support"].append(
                [name, s, info[s]["counts"], info[s]["adjacent"], info[s]["all"]]
            )
        for key, value in sorted(summary(a["rows"][span], weights).items()):
            tables["tails"].append([name, s, key, value])


def recalc(root, tables, conflicts):
    ids = set()
    pilots = []
    pairs = {0: [], 128: []}
    protocol = {}
    last = None
    attempts = defaultdict(int)
    accepted = []
    for stage in STAGES:
        p = root / stage
        if not p.exists():
            return dict(last=last, eligible=False, reason="not run: " + stage)
        last = stage
        verify_manifest(p)
        if stage in ("register", "controls"):
            if stage == "register":
                reg = load(p / "registration.json")
                require(
                    reg["seed"] == SEED
                    and reg["conditions"] == [0, 128]
                    and reg["rounds"] == [5, 400],
                    "registration",
                )
            else:
                for d in control_ids(p):
                    unique(ids, d)
                diagnostic(p)
                for n in (0, 128):
                    arm = p / f"delay{n}"
                    spec = load(arm / "manifest.json")["spec"]
                    require(
                        spec["condition"] == n and spec["mode"] == "delay",
                        "delay condition",
                    )
                    a = analyze(arm, spec, ids)
                    require(
                        a["proof"]["verdict"] == "unique"
                        and {-3, 3} <= a["proof"]["strata"].keys(),
                        "controlled delay",
                    )
                    report(tables, arm.name, a)
            reasons = environment(load(p / "environment.json"))
            if reasons:
                return dict(last=stage, eligible=False, reason=reasons)
            continue
        if stage == "freeze":
            protocol = calc_protocol(pilots)
            require(
                load(p / "protocol.json")
                == json.loads(
                    json.dumps(dict(conditions=protocol, registration=reg), default=str)
                ),
                "freeze mismatch",
            )
            if not all(c["eligible"] for c in protocol.values()):
                return dict(
                    last=stage, eligible=False, reason="support", conditions=protocol
                )
            continue
        groups = sorted(
            (x for x in p.iterdir() if x.is_dir()),
            key=lambda x: load(x / "environment.json")[0]["ts"],
        )
        timing = {n: d["t"] for n, d in protocol.items()}
        for group in groups:
            j, n, i = map(int, group.name.split("-"))
            name = stage + "/" + group.name
            token = (stage, j, n)
            require(
                i == attempts[token]
                and i <= (2 if stage == "aa" else 0)
                and token not in accepted,
                "attempt order",
            )
            attempts[token] += 1
            estimate = stage == "pilot" and j < 2
            labels = (
                ["T" if estimate else ("A1" if j < 4 else "A2")]
                if stage == "pilot"
                else (["A2", "A1"] if j % 2 else ["A1", "A2"])
            )
            arms = []
            require(len(list(group.glob("arm*"))) == len(labels), "arm count")
            for pos, label in enumerate(labels):
                path = group / f"arm{pos}"
                spec = load(path / "manifest.json")["spec"]
                require(
                    spec
                    == dict(
                        condition=n,
                        label=label,
                        phase=stage,
                        mode="estimate" if estimate else "natural",
                        server=reg["server"],
                        seed=SEED,
                        home=str(Path(reg["fixture"]).parent),
                        schedule=dict(
                            t=100000000 if estimate else timing[n],
                            rounds=35 if estimate else 405,
                        ),
                    ),
                    "arm design",
                )
                a = analyze(path, spec, ids)
                arms.append(a)
                proof = a["proof"]
                if proof["verdict"] != "unique":
                    conflicts[name] = proof
                    return dict(last=stage, eligible=False, reason=proof["verdict"])
                if estimate:
                    timing[n] = round(median(a["writes"]))
                if stage == "aa":
                    report(tables, name + "/" + path.name, a, protocol[n]["weights"])
            issues = environment(load(group / "environment.json"))
            if any(a["priority"] != [0] for a in arms):
                issues.append("service priority")
            require(issues == load(group / "exclusion.json"), "exclusion mismatch")
            tables["exclusions"].append([name, issues])
            if stage == "pilot":
                pilots.extend(arms)
            if issues:
                if stage == "pilot" or i == 2:
                    for index, a in enumerate(pilots):
                        report(tables, "pilot/" + str(index), a)
                    return dict(last=stage, eligible=False, reason=issues)
                continue
            accepted.append(token)
            if stage == "aa":
                pairs[n].append(sorted(arms, key=lambda a: a["label"]))
        actual = [(j, n) for phase, j, n in accepted if phase == stage]
        if stage == "pilot":
            require(actual == list(enumerate((0, 128, 0, 128, 128, 0))), "pilot order")
            preview = calc_protocol(pilots)
            for index, a in enumerate(pilots):
                report(
                    tables, "pilot/" + str(index), a, preview[a["condition"]]["weights"]
                )
        else:
            require(
                actual
                == [
                    (j, n) for j in range(5) for n in ((128, 0) if j % 2 else (0, 128))
                ],
                "aa order",
            )
    indices = draw()
    result = {n: calibrate(pairs[n], protocol[n]["weights"], indices[n]) for n in pairs}
    for n, d in result.items():
        for key, value in d["endpoints"].items():
            tables["pairs"].append([n, key, value])
        for key, value in d["noise"].items():
            tables["noise"].append([n, key, value])
    return dict(
        last=last, eligible=all(d["eligible"] for d in result.values()), results=result
    )


def replay(root, out):
    require(not root.is_symlink() and root.is_dir(), "root")
    out.mkdir()
    tables = defaultdict(list)
    conflicts = {}
    decision = recalc(root, tables, conflicts)
    save(out / "decision.json", decision)
    save(out / "conflicts.json", conflicts)
    for name, header in HEAD.items():
        with (out / (name + ".tsv")).open("x") as f:
            w = csv.writer(f, delimiter="\t", lineterminator="\n")
            w.writerow(header.split())
            for row in tables[name]:
                w.writerow(
                    [
                        json.dumps(x, sort_keys=True, default=str)
                        if isinstance(x, (list, dict))
                        else ("unknown" if x is None else x)
                        for x in row
                    ]
                )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--historical", type=Path)
    g.add_argument("--root", type=Path)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    if args.root:
        replay(args.root, args.out)
    else:
        historical(args.historical, args.out)
