import json, math, mmap
from pathlib import Path
from qa.incremental_edits.edits import POINTS, digest
from qa.incremental_edits.evidence import validate
from .matrix import schedule, PATHS
from .storage import check, save, load, tree, ORIG, encoded

NAMES = {
    "aleph_nsh_shell": "lib",
    "aleph-nsh-shell": "bin",
    "aleph_client": "lib",
    "aleph_desktop_host": "lib",
}


class ScopeError(ValueError):
    pass


def states(row):
    start = ORIG | {"rpc": row["version"]}
    end = start.copy()
    e = row["edit"]
    if e != "hot":
        start[e], end[e] = row["direction"]
    return start, end


def inspect(lines, err, code, ids, edit):
    if "waiting for file lock" in err.lower() or "blocking waiting" in err.lower():
        raise ValueError("lock wait")
    actual = validate(lines, code, None)
    events = [json.loads(line) for line in lines]
    targets = {(ids[n], n, k) for n, k in NAMES.items()}
    seen = {
        (e["package_id"], e["target"]["name"], ",".join(e["target"]["kind"]))
        for e in events
        if e["reason"] == "compiler-artifact" and type(e.get("fresh")) is bool
    }
    expected = {
        t
        for t in targets
        if edit == "C"
        or (edit == "N" and t[1] in ("aleph_nsh_shell", "aleph-nsh-shell"))
    }
    if not targets <= seen or (edit is not None and actual != expected):
        raise ScopeError(f"target mismatch {targets - seen} {actual ^ expected}")
    return events, sorted(map(list, actual))


def marker(events, row):
    e = row["edit"]
    if e == "hot":
        return {}
    name = "aleph_nsh_shell" if e == "N" else "aleph_client"
    anchor = POINTS["nsh" if e == "N" else "client"][1]
    tag = row["direction"][1]
    needle = f"[edit-{tag}] {anchor}".encode()
    for event in events:
        if (
            event.get("reason") != "compiler-artifact"
            or event["target"]["name"] != name
            or event["fresh"]
        ):
            continue
        for f in event["filenames"]:
            lib = Path(f)
            if lib.suffix != ".rlib":
                continue
            for dep in [
                lib.with_suffix(".d"),
                lib.parent / (lib.stem.removeprefix("lib") + ".d"),
            ]:
                if not dep.exists() or PATHS[e] not in dep.read_text():
                    continue
                with (
                    lib.open("rb") as stream,
                    mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as buf,
                ):
                    offset = buf.find(needle)
                    if offset >= 0:
                        return dict(
                            dep=str(dep),
                            source=PATHS[e],
                            lib=f,
                            offset=offset,
                            tag=tag,
                            marker=needle.decode(),
                        )
    raise ScopeError("inactive edit")


def units(phase):
    rows = [r for r in schedule() if r["phase"] == phase]
    out = []
    while rows:
        n = 1 if rows[0]["edit"] == "hot" else 2
        out.append(rows[:n])
        rows = rows[n:]
    return out


def hashes(folder):
    files = tree(folder)
    files.pop("complete.json", None)
    return files


def seal(folder, key, rows):
    save(folder / "complete.json", dict(batch=key, rows=rows, hashes=hashes(folder)))


def audit(folder, key, rows):
    check(
        load(folder / "complete.json"),
        dict(batch=key, rows=rows, hashes=hashes(folder)),
    )


def fingerprint(batch):
    check(batch["id"], batch["uuid"] + "-" + digest(encoded(batch["inputs"])))


def read_build(folder, name, ids, edit):
    return inspect(
        (folder / (name + ".jsonl")).read_text().splitlines(),
        (folder / (name + ".err")).read_text(),
        load(folder / (name + ".status")),
        ids,
        edit,
    )


def verify(attempt, row, identity):
    f = attempt
    check(load(f / "context.json"), dict(row=row, batch=identity["id"]))
    check(load(f / "hyper.status"), 0)
    (result,) = load(f / "bench.json")["results"]
    (m,) = result["measurements"]
    check(m["exit_code"], 0)
    wall = m["time_wall_clock"]
    check(wall["unit"], "second")
    seconds = wall["value"]
    check(math.isfinite(seconds) and seconds > 0, True)
    for name in ("warm", "formal"):
        _, actual = read_build(f, name, identity["inputs"]["ids"], row["edit"])
        record = load(f / (name + ".proof"))
        check(record["rebuilt"], actual)
        start, end = states(row)
        for state, field in [(start, "start"), (end, "end")]:
            check(
                record[field],
                {
                    e: identity["inputs"]["files"][e]["hashes"][k]
                    for e, k in state.items()
                },
            )
        read_build(f, record["fresh"], identity["inputs"]["ids"], "hot")
        if row["edit"] != "hot":
            check(record["marker"]["source"], PATHS[row["edit"]])
            check(record["marker"]["tag"], row["direction"][1])
            check(record["marker"]["offset"] >= 0, True)
    return seconds


def completed(a, phase, batch):
    root = a / f"phase{phase}"
    out = {}
    plans = units(phase)
    for p in sorted(root.glob("u*/try*/complete.json")):
        i = int(p.parent.parent.name[1:])
        rows = plans[i]
        if i in out:
            raise ValueError("duplicate unit")
        audit(p.parent, batch["id"], rows)
        members = []
        for j, row in enumerate(rows):
            folder = p.parent / str(j)
            secs = verify(folder, row, batch)
            proof = load(folder / "formal.proof")
            members.append(
                row
                | dict(
                    seconds=secs,
                    rebuilt=proof["rebuilt"],
                    time=proof["time"],
                    attempt=str(folder.relative_to(a)),
                    switch=load(folder / "switch.json"),
                )
            )
        out[i] = members
    return out


def replay(archive, phase):
    batch = load(archive / "batch.json")
    fingerprint(batch)
    root = archive / f"phase{phase}"
    plans = units(phase)
    for slot in "XY":
        folder = root / slot
        (probe,) = [p.parent for p in folder.glob("*/complete.json")]
        audit(probe, batch["id"], [slot, phase])
        for e in "NC":
            read_build(probe, e, batch["inputs"]["ids"], e)
    done = completed(archive, phase, batch)
    check(set(done), set(range(len(plans))))
    return [row for i in range(len(plans)) for row in done[i]]
