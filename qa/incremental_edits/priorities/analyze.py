"""Offline history analysis at frozen revisions."""

import argparse
import json
from collections import Counter
from pathlib import Path

if __package__:
    from .history import changes, git, rank, scan
else:
    from history import changes, git, rank, scan

BASE = "56b2dd275dccc54cd690c48533ed55608ec6bbb3"
FIRST = "be07c3a5549c55fdba25e1c2b68f7079ab6b63f0"
SECOND = "c3f9d9beb6392188d27cd3c02216b31d9ad57af4"
DISPATCH = "src/tools/scoped/dispatch.rs"
AUTH = "src/gateway/execution_engine/shell_authority.rs"
AUTO = "desktop/nsh-shell/src/autostart.rs"


def legacy() -> dict:
    def archive(name):
        return json.loads(
            git("show", BASE + ":qa/incremental_edits/" + name + "summary.json")
        )["history"]

    old = archive("")
    ids = (
        git(
            "log",
            FIRST,
            "--no-merges",
            "-200",
            "--format=%H",
            "--",
            "src",
            "shared/client",
            "interfaces/cli",
            "interfaces/tui",
            "desktop/nsh-shell",
        )
        .decode()
        .splitlines()
    )
    paths = {row["id"]: {f["path"] for f in row["files"]} for row in changes(ids)}
    counts = {
        p: sum(any(f.startswith(p) for f in files) for files in paths.values())
        for p in old["paths"]
    }

    def only(p):
        return [
            i
            for i, files in paths.items()
            if {f for f in files if f.startswith("src/")} == {p}
        ]

    shell = (
        git("log", SECOND, "--no-merges", "--format=%H", "--", AUTO)
        .decode()
        .splitlines()
    )
    auto = {row["id"]: len(row["files"]) for row in changes(shell)}
    literal = (
        git(
            "log",
            SECOND,
            "--no-merges",
            "--format=%H",
            "-GNSH login item write failed:",
            "--",
            AUTO,
        )
        .decode()
        .splitlines()
    )
    return dict(
        first=FIRST,
        second=SECOND,
        ids=ids,
        counts=counts,
        match=ids == old["commits"]
        and counts == old["paths"]
        and auto == archive("crossover/")["N"],
        dispatch_only_src=only(DISPATCH),
        authority_only_src=only(AUTH),
        both=[i for i, v in paths.items() if {DISPATCH, AUTH} <= v],
        autostart=auto,
        literal=literal,
    )


def summarize(rows: list[dict]) -> dict:
    windows = {}
    for n in (50, 200, 500):
        group = rows[:n]
        largest = max(group, key=lambda r: len(r["files"]), default=None)
        ids = [r["id"] for r in group]
        files = [f for r in group for f in r["files"]]
        windows[str(n)] = dict(
            ids=ids,
            count=len(ids),
            first=ids[:1],
            last=ids[-1:],
            kinds=Counter(f["kind"] for f in files if "kind" in f),
            anchors={
                p: sum(any(f.get("path") == p for f in r["files"]) for r in group)
                for p in (DISPATCH, AUTH, AUTO)
            },
            bulk=[r["id"] for r in group if len(r["files"]) >= 20],
            largest=largest and largest["id"],
            ranking=rank(group),
            without_bulk=rank([r for r in group if len(r["files"]) < 20]),
            without_largest=rank([r for r in group if r is not largest]),
        )
    main = windows["200"]
    top = []
    shortlist = []
    for item in main["ranking"][:5]:
        p = item["path"]
        positions = {}
        for key, w in windows.items():
            for field in ("ranking", "without_bulk", "without_largest"):
                positions[key + "_" + field] = next(
                    (i for i, v in enumerate(w[field], 1) if v["path"] == p), None
                )
        singles = [
            r["id"]
            for r in rows[:200]
            if len(r["files"]) == 1
            and r["files"][0].get("candidate") == p
            and "old" not in r["files"][0]
        ]
        top.append(
            dict(**item, positions=positions, singles=singles, seconds=None, iqr=None)
        )
        if (
            len(singles) >= 2
            and set(singles).intersection(windows["50"]["ids"])
            and (positions["500_ranking"] or 11) <= 10
            and all(
                (positions["200_" + k] or 6) <= 5
                for k in ("without_bulk", "without_largest")
            )
        ):
            shortlist.append(p)
    return dict(windows=windows, top=top, shortlist=shortlist)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    out = parser.parse_args().out
    rows = scan(BASE)
    result = summarize(rows)
    result.update(
        base=BASE, legacy=legacy(), decision="review" if result["shortlist"] else "stop"
    )
    if not result["legacy"]["match"]:
        raise ValueError("historical archive mismatch")
    merges = 0
    ends = {w["ids"][-1]: w for w in result["windows"].values()}
    for line in (
        git("rev-list", "--parents", "--topo-order", BASE).decode().splitlines()
    ):
        oid, *parents = line.split()
        merges += int(len(parents) > 1)
        if oid in ends:
            ends.pop(oid)["merges"] = merges
        if not ends:
            break
    out.mkdir(parents=True, exist_ok=True)
    with (out / "commits.jsonl").open("x", encoding="ascii") as log:
        for r in rows:
            print(json.dumps(r, sort_keys=True, separators=(",", ":")), file=log)
    with (out / "summary.json").open("x", encoding="ascii") as summary:
        print(json.dumps(result, sort_keys=True, indent=2), file=summary)


if __name__ == "__main__":
    main()
