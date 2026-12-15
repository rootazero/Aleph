"""Recompute R6 process and paired tables. Timing eligibility needs separate load evidence."""

import argparse
import collections
import csv
import math
from pathlib import Path

from provider_replay import check, cost, replay


def pct(vals):
    v = sorted(vals)
    return [v[math.ceil(len(v) * q / 100) - 1] for q in (50, 95, 99)]


def adjusted(a, b, req, got, windows):
    ends = 0
    d, free, _ = cost(a, b, req, got, 0, 0)
    adj = d
    for start, end in sorted(windows):
        check(ends <= start, "overlapping holds")
        ends = end
        adj -= d - cost(a, b, req, got, start, end)[2]
    return d, free, adj


def costs(a: int, b: int, waits: list, holds: list) -> tuple:
    """Return total, less all directory waits, and less only writer overlap."""
    end = a
    d = free = adj = b - a
    check(bool(waits), "empty lock trace")
    for start, stop in waits:
        check(end <= start, "disordered or overlapping waits")
        end = stop
        _, w, o = adjusted(a, b, start, stop, holds)
        free -= d - w
        adj -= d - o
    return d, free, adj


def paired(a, b):
    check(len(a) == len(b) > 0, "unpaired")
    wtl = [
        sum(x > y for x, y in zip(a, b)),
        sum(x == y for x, y in zip(a, b)),
        sum(x < y for x, y in zip(a, b)),
    ]
    return dict(
        wtl=wtl,
        separate=max(b) < min(a),
        a=[min(a), max(a)],
        b=[min(b), max(b)],
        diff=[x - y for x, y in zip(a, b)],
    )


def measure(row, d):
    def put(key, val):
        check(val >= 0, key)
        d[key].append(val)

    holds = []
    for w in row["writes"]:
        put("write", w["end"] - w["start"])
        t = w["trace"]
        if row["diag"]:
            holds.append((t["acquired"], t["release"]))
            for k in "calls built failed reuse retained gen tokens install remove drops notify commits factory_ns".split():
                put(k, t.get(k, 0))
            for k, i, j in [
                ("handle", "handle_request", "handle_acquired"),
                ("copy", "handle_acquired", "prepare"),
                ("resolve", "prepare", "capture"),
                ("capture", "capture", "captured"),
                ("compare", "captured", "compared"),
                ("factory_table", "compared", "factories"),
                ("diff_build", "factories", "prepared"),
                ("partition", "partition", "register"),
                ("register", "register", "gate"),
                ("gate", "gate", "gate_acquired"),
                ("set", "delta", "request"),
                ("wait", "request", "acquired"),
                ("hold", "acquired", "release"),
                ("precheck", "acquired", "checked"),
                ("tree_wait", "tree_request", "tree_acquired"),
                ("tree_check", "tree_acquired", "tree_checked"),
                ("tree_hold", "tree_acquired", "tree_done"),
                ("apply", "bound", "callback"),
                ("callback", "callback", "published"),
                ("notify_ns", "released", "notified"),
                ("cleanup", "stored", "cleaned"),
            ]:
                if i in t and j in t:
                    put(k, t[j] - t[i])
    put("events", row["events"])
    put("changed", row["changed"])
    put(
        "skew",
        abs(
            min(r["start"] for r in row["reads"])
            - min(w["start"] for w in row["writes"])
        ),
    )
    for r in row["reads"]:
        a, b = r["start"], r["mapped"]
        check(a < b <= r["end"], "clock")
        put("read", b - a)
        put("wire", r["end"] - a)
        put("encode", r["end"] - b)
        put("overlap", int(r["overlap"]))
        label = (
            "unchanged"
            if not row["changed"]
            else "old"
            if r["v"] == row["before"]["v"]
            else "new"
            if r["v"] == row["after"]["v"]
            else "middle"
        )
        put(label, b - a)
        if row["diag"]:
            t = r["trace"]
            waits = r["waits"]
            check(
                waits and all(k in ("entry", "tree") for k, _, _ in waits), "wait trace"
            )
            entries = [(lo, hi) for k, lo, hi in waits if k == "entry"]
            trees = [(lo, hi) for k, lo, hi in waits if k == "tree"]
            check(bool(entries), "missing early lookup")
            final = (t["request"], t["acquired"])
            costs(a, b, sorted([(lo, hi) for _, lo, hi in waits] + [final]), holds)
            _, wo, oo = costs(a, b, entries + [final], holds)
            put("entry_reads", len(entries))
            put("entry_wait", sum(y - x for x, y in entries))
            put("owned_wait", final[1] - final[0])
            put("tree_other", sum(y - x for x, y in trees))
            put("D-W-tree", wo - t["tree_read_ns"] - sum(y - x for x, y in trees))
            put("prefix", t["request"] - a)
            put("hit", int(oo < b - a))
            put("D-W", wo)
            put("D-O", oo)
            put("W", b - a - wo)
            put("O", b - a - oo)
            put("map", t["mapped"] - t["acquired"])
            put("sort", t["sorted"] - t["sort"])
            put("response", b - t["sorted"])
            put("tree_ns", t["tree_read_ns"])
            put("tree_reads", t["tree_reads"])


def analyze(paths):
    runs = {}
    grouped = collections.defaultdict(lambda: collections.defaultdict(list))
    samples = collections.defaultdict(lambda: collections.defaultdict(list))
    meta = {}
    for path in sorted(paths):
        rows = replay(path)
        first = rows[0]
        mount = "extra" if first["mount"] else "default"
        arm = "diag" if first["diag"] else "aa"
        name = Path(path).stem
        check(
            name not in meta and name.rsplit("-", 3)[-3:-1] == [mount, arm], "identity"
        )
        with open(path) as stream:
            timing = next(
                line.split() for line in stream if " real " in line and " user " in line
            )
            rss = next(
                int(line.split()[0])
                for line in stream
                if "maximum resident set size" in line
            )
        meta[name] = dict(
            pid=first["pid"],
            reverse=first["reverse"],
            cpu=float(timing[2]) + float(timing[4]),
            rss=rss,
        )
        local = collections.defaultdict(lambda: collections.defaultdict(list))
        for r in rows:
            if r["warm"]:
                continue
            key = f"{mount}/{arm}/{r['n']}/{r['mode']}"
            measure(r, local[key])
        for key, series in local.items():
            table = {}
            for k, vals in series.items():
                grouped[key][k].extend(vals)
                table[k] = pct(vals) + [len(vals), sum(vals)]
                samples[key][k].append((name, table[k]))
            runs[name + "/" + key] = table
    summary = {
        key: {k: pct(vals) + [len(vals), sum(vals)] for k, vals in v.items()}
        for key, v in grouped.items()
    }
    pairs = {}
    for key, series in samples.items():
        if "/aa/" not in key:
            continue
        for k in ["read", "write", "wire"]:
            values = series[k]
            check(
                len(values) == 10 and len({meta[n]["pid"] for n, _ in values}) == 10,
                "AA count",
            )
            for j in range(0, 10, 2):
                a, b = values[j][0], values[j + 1][0]
                check(
                    a[:-1] == b[:-1]
                    and a.endswith("a")
                    and b.endswith("b")
                    and meta[a]["reverse"] != meta[b]["reverse"],
                    "AA pair",
                )
            for i, q in enumerate([50, 95, 99]):
                pairs[f"{key}/{k}/{q}"] = paired(
                    [v[i] for _, v in values[::2]], [v[i] for _, v in values[1::2]]
                )
    return dict(meta=meta, runs=runs, pooled=summary, pairs=pairs)


def groups(prefix, meta):
    names = set()
    for mount in ["default", "extra"]:
        for i in range(5):
            for label in [f"aa-{i}a", f"aa-{i}b", f"diag-{i}"]:
                name = f"{prefix}-{mount}-{label}"
                check(
                    name in meta
                    and meta[name]["reverse"] is (bool(i % 2) ^ label.endswith("b")),
                    "missing or misordered process",
                )
                names.add(name)
    check(
        set(meta) == names and len({v["pid"] for v in meta.values()}) == 30,
        "distinct runs",
    )


def halves(d, adjusted):
    return [adjusted[i] * 2 <= d[i] for i in (1, 2)]


def save(directory, filename, header, rows):
    with (directory / (filename + ".tsv")).open("w", newline="") as output:
        out = csv.writer(output, delimiter="\t", lineterminator="\n")
        out.writerow(header.split())
        out.writerows(rows)


def produce(root: Path, prefix: str, out: Path) -> dict:
    if out.exists():
        raise FileExistsError(out)
    data = analyze(sorted(root.glob(prefix + "-*.log")))
    groups(prefix, data["meta"])
    out.mkdir()
    check(len(data["runs"]) == 720 and len(data["pooled"]) == 96, "complete grid")
    save(
        out,
        "processes",
        "process pid reverse cpu_seconds peak_RSS_bytes",
        (
            [k, m["pid"], int(m["reverse"]), m["cpu"], m["rss"]]
            for k, m in data["meta"].items()
        ),
    )
    for label in ["runs", "pooled"]:
        save(
            out,
            label,
            "cell metric p50 p95 p99 samples sum",
            ([k, m, *v] for k, table in data[label].items() for m, v in table.items()),
        )
    save(
        out,
        "pairs",
        "metric B_wins ties B_losses min_A max_A min_B max_B B_separated diff0 diff1 diff2 diff3 diff4",
        (
            [k, *p["wtl"], *p["a"], *p["b"], int(p["separate"]), *p["diff"]]
            for k, p in data["pairs"].items()
        ),
    )
    causal = []
    for key, table in (data["runs"] | data["pooled"]).items():
        if "/diag/1000/all" not in key:
            continue
        for m in ["D-W", "D-O"]:
            causal.append(
                [
                    key,
                    m,
                    *table["read"][:3],
                    *table[m][:3],
                    *halves(table["read"], table[m]),
                    table["O"][4],
                    table["W"][4],
                ]
            )
    save(
        out,
        "causal",
        "cell method D50 D95 D99 adj50 adj95 adj99 halves95 halves99 O_total W_total",
        causal,
    )
    print(
        "H2 all cells and rounds",
        all(row[8] and row[9] for row in causal if row[1] == "D-W"),
    )
    for mount in ["default", "extra"]:
        for arm in ["aa", "diag"]:
            k = f"{mount}/{arm}/1000/all"
            print(
                k,
                {
                    k: v[:3]
                    for k, v in data["pooled"][k].items()
                    if k in ("read", "write", "D-W", "D-O", "W", "O")
                },
            )
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("prefix")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    produce(args.root, args.prefix, args.output)
