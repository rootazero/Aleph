import argparse
import asyncio
import json
import os
import re
import subprocess
import sys
import time
import traceback
from pathlib import Path
from statistics import median
from threading import Thread, Event
from contextlib import contextmanager
from records9 import parse, require, read_run, file_hash, dump
from ledger import build_ledger
from history import judge
from service import capture
from statistics9 import freeze, calibrate, draw

STAGES = ("register", "controls", "pilot", "freeze", "aa")
BASE = "15aa5d6f7e860067140fcd7d584723334064ccff"
BINARY = "00ade1efa79dcc7b199ffb348462854e54e7ab25d3163ac1a2898bd23826acf8"
SEED = 20261215


def load(p):
    return parse(p.read_bytes())


def save(p, data):
    with p.open("x") as f:
        json.dump(data, f, default=str, allow_nan=False, sort_keys=True)


def listing(folder):
    rows = []
    for p in sorted(folder.rglob("*")):
        require(not p.is_symlink(), "symlink")
        if p.is_file() and p != folder / "SHA256SUMS":
            rows.append(f"{file_hash(p)}  {p.relative_to(folder)}\n")
    return "".join(rows)


def manifest(folder):
    with (folder / "SHA256SUMS").open("x") as f:
        f.write(listing(folder))


def verify_manifest(folder):
    p = folder / "SHA256SUMS"
    require(
        not folder.is_symlink()
        and p.is_file()
        and not p.is_symlink()
        and p.read_text() == listing(folder),
        "stage seal",
    )


def unique(ids, identity):
    for k in ("pid", "boot"):
        token = (k, identity[k])
        require(token not in ids, "reused identity")
        ids.add(token)


def environment(series):
    require(len(series) >= 2, "missing pressure evidence")
    reasons = set()
    prev = None
    for point in series:
        require(
            point["pressure"] in (1, 2, 4) and point["swap"] >= 0, "invalid pressure"
        )
        if prev:
            require(
                point["ts"] > prev["ts"] and point["swap"] >= prev["swap"],
                "invalid monitor",
            )
            if point["swap"] > prev["swap"]:
                reasons.add("swap")
        if point["nice"] != 0:
            reasons.add("priority")
        if point["pressure"] == 4:
            reasons.add("pressure")
        if any(
            not re.fullmatch(
                r"(cargo|rustc) (?:-Vv?|-vV|--version|version)(?: --verbose)?", s
            )
            for s in point["compile"]
        ):
            reasons.add("compile")
        prev = point
    return sorted(reasons)


def observe():
    def output(*args):
        return subprocess.check_output(args, text=True)

    vm = output("vm_stat")
    processes = output("ps", "-axo", "pid=,comm=,args=")
    matches = []
    for row in processes.splitlines():
        fields = row.strip().split(None, 2)
        if len(fields) < 3:
            continue
        name = Path(fields[1]).name
        if name in ("rustc", "cargo"):
            args = fields[2].split()[1:]
            matches.append(
                name
                + " "
                + (
                    " ".join(args)
                    if all(
                        a in ("-V", "-Vv", "-vV", "--version", "version", "--verbose")
                        for a in args
                    )
                    else "work"
                )
            )
    return dict(
        ts=time.monotonic_ns(),
        vm=vm,
        load=os.getloadavg(),
        nice=os.getpriority(os.PRIO_PROCESS, 0),
        swap=int(re.search(r"Swapouts:\s+(\d+)", vm)[1]),
        pressure=int(output("sysctl", "-n", "kern.memorystatus_vm_pressure_level")),
        compile=matches,
    )


@contextmanager
def monitoring(path):
    stop = Event()
    samples = [observe()]
    errors = []

    def sample():
        try:
            while not stop.wait(1):
                samples.append(observe())
        except Exception as e:
            errors.append(str(e))

    thread = Thread(target=sample)
    thread.start()
    try:
        yield samples
    finally:
        stop.set()
        thread.join()
        samples.append(observe())
        dump(path, samples)
        require(not errors, str(errors))


def group(run, paired):
    for i in range(3 if paired else 1):
        if not run(i):
            return True
    return False


def analyze(path, spec, ids):
    r = read_run(path)
    m = r["manifest"]
    ident = m["identity"]
    unique(ids, ident)
    require(m["spec"] == spec and ident["binary"] == BINARY, "spec or binary")
    launch = load(path / "launch.json")
    env = launch["env"]
    require(
        launch["args"][0] == spec["server"]
        and env["TOKIO_WORKER_THREADS"] == "8"
        and env["RUST_MIN_STACK"] == "268435456",
        "launch drift",
    )
    for s in r["resources"]:
        require(
            s["started"] == ident["started"] and s["raw"].endswith(spec["server"]),
            "process drift",
        )
    ledger = build_ledger(r)
    proof = judge(ledger)
    resources = r["resources"]
    writes = []
    rows = []
    details = []
    if proof["verdict"] == "unique":
        byid = {a["id"]: a for a in proof["assignments"]}
        for f in r["frames"]:
            if f["round"] < 5:
                continue
            elapsed = f["end"] - f["start"]
            lag = f["start"] - f["plan"]
            if not f["socket"]:
                writes.append(elapsed)
                continue
            a = byid[f["id"]]
            rows.append((a["k"], elapsed, lag))
            details.append(
                [
                    f[k]
                    for k in (
                        "id",
                        "round",
                        "socket",
                        "write",
                        "plan",
                        "enqueue",
                        "start",
                        "returned",
                        "received",
                        "end",
                        "queued",
                        "outstanding",
                    )
                ]
                + [a["ordinal"], a["k"], a["backlog"], len(f["raw"].encode())]
            )
    return dict(
        identity=ident,
        label=spec["label"],
        condition=spec["condition"],
        mode=spec["mode"],
        rows=rows,
        writes=writes,
        details=details,
        proof=proof,
        batches=ledger["batches"],
        cpu=resources[-1]["cpu"] - resources[0]["cpu"],
        rss=max(r["rss"] for r in resources),
        priority=sorted(set(r["priority"] for r in resources)),
    )


def registration(lab, server, fixture):
    q = Path(__file__).resolve().parent
    require(
        file_hash(server) == BINARY and server.parent.parent.parent == fixture,
        "stock fixture",
    )
    require(sys.version_info[:3] == (3, 14, 2), "Python pin")
    subprocess.run(
        [
            "git",
            "diff",
            "--exit-code",
            BASE,
            "--",
            "src",
            "crates",
            "shared",
            "Cargo.lock",
            "Cargo.toml",
            "qa",
        ],
        check=True,
    )
    inputs = [
        *q.glob("*.py"),
        q / "check.sh",
        Path("Cargo.lock"),
        Path("qa/channels/webhook_provider_lifecycle.py"),
        *[
            lab / (i + ".py")
            for i in (
                "controls9",
                "clean-fixture",
                "diag-fixture",
                "split-diag-spike",
                "split-diag-remap",
                "inventory",
                "ack-read",
                "validate-role",
            )
        ],
    ]
    return dict(
        source=BASE,
        head=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        hashes={str(p): file_hash(p) for p in inputs},
        binary=BINARY,
        seed=SEED,
        python=sys.version,
        order=STAGES,
        retries=2,
        limits=[75, 20, 15],
        rounds=[5, 400],
        samples=10000,
        conditions=[0, 128],
        server=str(server),
        fixture=str(fixture),
        clock=str(time.get_clock_info("monotonic")),
    )


def controls(folder, lab):
    with (folder / "controls.log").open("xb") as f:
        subprocess.run(
            [sys.executable, "-B", str(lab / "controls9.py"), str(folder)],
            check=True,
            stdout=f,
            stderr=f,
        )
    return control_ids(folder)


def control_ids(folder):
    identities = []
    for name, order in [
        ("feasible1", [0, 128, 128, 0]),
        ("diag3", [128, 0, 0, 128]),
        ("rmap2", [128, 0]),
        ("map3", [0, 128]),
    ]:
        for j, n in enumerate(order):
            p = folder / name / f"{j}-{n}"
            d = load(p / "identity.json")
            launch = load(p / "launch.json")
            require(
                d["count"] == n
                and load(p / "exit.json")["exit"] == 0
                and launch["hash"]
                == (
                    BINARY
                    if name in ("feasible1", "rmap2")
                    else "c55a9db4304e2107252eafa1d61c5147bbf33adf10aa631e6baa224b919acfc4"
                ),
                "control",
            )
            identities.append(dict(pid=d["pid"], boot=launch["start"]))
    require(len({d["pid"] for d in identities}) == 12, "control PID")
    return identities


def calc_protocol(arms):
    result = {}
    for n in (0, 128):
        rows = [a for a in arms if a["condition"] == n]
        estimate, *pilots = rows
        require(
            estimate["mode"] == "estimate" and len(estimate["writes"]) == 30,
            "T samples",
        )
        result[n] = dict(t=round(median(estimate["writes"])), **freeze(pilots))
    return result


def execute(root, stage, lab, server, fixture):
    folder = root / stage
    prior = STAGES[: STAGES.index(stage)]
    for s in prior:
        if not (root / s / "SHA256SUMS").is_file():
            return 2, "missing " + s
        verify_manifest(root / s)
        if load(root / s / "outcome.json")["code"]:
            return 2, "blocked " + s
    reg = registration(lab, server, fixture)
    if stage == "register":
        with monitoring(folder / "environment.json") as series:
            save(folder / "registration.json", reg)
        issues = environment(series)
        return (2 if issues else 0), issues
    require(
        load(root / "register/registration.json") == json.loads(json.dumps(reg)),
        "registration drift",
    )
    if stage == "controls":
        with monitoring(folder / "environment.json") as series:
            controls(folder, lab)
            ids = set()
            for d in control_ids(folder):
                unique(ids, d)
            for n in (0, 128):
                arm = folder / f"delay{n}"
                spec = dict(
                    condition=n,
                    phase=stage,
                    server=str(server),
                    seed=SEED,
                    label="control",
                    mode="delay",
                    schedule=dict(t=60000000, rounds=4),
                    home=str(fixture.parent),
                )
                asyncio.run(capture(spec, arm))
                result = analyze(arm, spec, ids)
                proof = result["proof"]
                save(folder / f"proof{n}.json", proof)
                require(
                    proof["verdict"] == "unique" and {-3, 3} <= proof["strata"].keys(),
                    "delay attribution",
                )
        issues = environment(series)
        return (2 if issues else 0), issues
    ids = set()
    for d in control_ids(root / "controls"):
        unique(ids, d)
    for n in (0, 128):
        unique(ids, load(root / "controls" / f"delay{n}" / "manifest.json")["identity"])
    arms = []
    timing = {}
    pairs = {0: [], 128: []}
    if stage in ("freeze", "aa"):
        for path in sorted((root / "pilot").glob("*/arm*")):
            arm = analyze(path, load(path / "manifest.json")["spec"], ids)
            require(arm["proof"]["verdict"] == "unique", "pilot")
            arms.append(arm)
        protocol = calc_protocol(arms)
        timing = {n: d["t"] for n, d in protocol.items()}
        eligible = all(d["eligible"] for d in protocol.values())
        if stage == "freeze":
            save(folder / "protocol.json", dict(conditions=protocol, registration=reg))
            return (0 if eligible else 2), "support"
        require(eligible, "support")

    def acquire(index, n, labels, estimate=False):
        def attempt(i):
            path = folder / f"{index:02}-{n}-{i}"
            path.mkdir()
            group_arms = []
            with monitoring(path / "environment.json") as series:
                for pos, label in enumerate(labels):
                    arm = path / f"arm{pos}"
                    spec = dict(
                        condition=n,
                        phase=stage,
                        server=str(server),
                        seed=SEED,
                        label=label,
                        mode="estimate" if estimate else "natural",
                        schedule=dict(
                            t=100_000_000 if estimate else timing[n],
                            rounds=35 if estimate else 405,
                        ),
                        home=str(fixture.parent),
                    )
                    asyncio.run(capture(spec, arm))
                    result = analyze(arm, spec, ids)
                    save(path / f"proof{pos}.json", result["proof"])
                    require(
                        result["proof"]["verdict"] == "unique",
                        result["proof"]["verdict"],
                    )
                    group_arms.append(result)
            issues = environment(series)
            if any(a["priority"] != [0] for a in group_arms):
                issues.append("service priority")
            dump(path / "exclusion.json", issues)
            if not issues:
                if estimate:
                    timing[n] = round(median(group_arms[0]["writes"]))
                if stage == "aa":
                    pairs[n].append(tuple(sorted(group_arms, key=lambda a: a["label"])))
            print(path.name, timing, issues, flush=True)
            return issues

        return group(attempt, stage == "aa")

    if stage == "pilot":
        for j, n in enumerate((0, 128, 0, 128, 128, 0)):
            if not acquire(j, n, ["T" if j < 2 else ("A1" if j < 4 else "A2")], j < 2):
                return 2, "environment"
        return 0, timing
    for j in range(5):
        for n in (128, 0) if j % 2 else (0, 128):
            if not acquire(j, n, ["A2", "A1"] if j % 2 else ["A1", "A2"]):
                return 2, "environment"
    samples = draw()
    result = {n: calibrate(pairs[n], protocol[n]["weights"], samples[n]) for n in pairs}
    save(folder / "noise.json", result)
    return (0 if all(x["eligible"] for x in result.values()) else 2), "stability"


def advance(root, stage, lab, server, fixture):
    require(stage in STAGES, "stage")
    folder = root / stage
    folder.mkdir(mode=0o700)
    dump(folder / "command.json", sys.argv)
    try:
        code, reason = execute(root, stage, lab, server, fixture)
    except Exception as exc:
        code = 1
        reason = str(exc)
        (folder / "error.log").write_text(traceback.format_exc())
        traceback.print_exc()
    dump(folder / "outcome.json", dict(code=code, reason=reason))
    manifest(folder)
    return code


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("stage", choices=STAGES)
    for name in ("root", "lab", "server", "fixture"):
        parser.add_argument("--" + name, type=Path, required=True)
    sys.exit(advance(**vars(parser.parse_args())))
