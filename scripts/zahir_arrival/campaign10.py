import argparse
import asyncio
import os
import sys
import subprocess
import shutil
import time
import traceback
from pathlib import Path
from fractions import Fraction
from contextlib import nullcontext
from campaign import monitoring, environment
from capture10 import capture
from ledger10 import analyze
from seals10 import seal, verify, encoded, claim
from schedule10 import VECTORS, order, period
from select10 import select, validate
from calibration10 import admission, calibrate
from records9 import require, parse, file_hash

BASE = "0ab30f43a670b6e4883afa134bd06345eb3be177"
A = "d76a851b7c1fe9746daf40a439fb2c824ca88f46592c3664df4fdb278cb41b25"
DIAG = "2c6f429ed2ad7425aa758ebbc76803ef6302b6319ef50ee669caf585f2cde1e1"
STAGES = "register controls estimate selection freeze holdout validated aa eligibility".split()
W = Path(__file__).resolve().parents[2]
STOCK = "config/start.toml config/anchor.toml config/end.toml launch.json exit.json inventory.json resources.jsonl schedule.jsonl events.json manifest.json hashes.json frames.jsonl.gz server.log service.out".split()
SIZES = {
    "feasible1": [0, 128, 128, 0, 1, 16, 16, 1],
    "diag3": [128, 0, 0, 128, 16, 1, 1, 16],
    "rmap2": [128, 0],
    "map3": [0, 128],
}
PROBES = {
    "feasible1": "clean-spike",
    "rmap2": "clean-remap",
    "diag3": "split-diag-spike",
    "map3": "split-diag-remap",
}
SCRIPTS = [
    *PROBES.values(),
    "clean-fixture",
    "diag-fixture",
    "ack-read",
    "validate-role",
    "inventory",
]
PROVIDERS = ["aleph-" + x + "-provider" for x in ("feishu", "webhook", "skills")]


def retry(attempt, reasons, valid):
    return (
        valid
        and 0 <= attempt < 2
        and bool(reasons)
        and reasons <= {"swap", "pressure", "priority", "compile", "workers", "stack"}
    )


def serial(x):
    if isinstance(x, Fraction):
        return [x.numerator, x.denominator]
    if isinstance(x, dict):
        return {str(k): serial(v) for k, v in x.items()}
    if isinstance(x, (list, tuple)):
        return [serial(v) for v in x]
    return x


def write(p, obj):
    with p.open("xb") as f:
        f.write(encoded(serial(obj)))


def load(p):
    return parse(p.read_bytes())


def git(*args):
    return subprocess.check_output(["git", *args], cwd=W, text=True).strip()


def software():
    require(not git("status", "--porcelain"), "unclean checkout")
    require(
        git("branch", "--show-current") == "codex/zahir-arrival-distribution", "branch"
    )
    for p in git("diff", "--name-only", BASE).splitlines():
        require(
            p.startswith(("scripts/zahir_arrival/", "docs/superpowers/")),
            "source drift",
        )
    return dict(
        head=git("rev-parse", "HEAD"),
        tree=git("rev-parse", "HEAD^{tree}"),
        python=sys.version,
        pin=BASE,
        files={
            str(p.relative_to(W)): file_hash(p)
            for d in ["zahir_arrival", "zahir_gateway_value_reuse"]
            for p in (W / "scripts" / d).glob("*.py")
        },
    )


def prepare(path, lab):
    work = path / "inputs"
    work.mkdir()
    src = lab / "exploration"
    for name in SCRIPTS:
        shutil.copyfile(src / (name + ".py"), work / (name + ".py"))
    for dest, source, h in [
        ("plain", "baseline", A),
        ("instrumented", "combined-build", DIAG),
    ]:
        (work / dest).mkdir()
        p = work / dest / "server"
        shutil.copy(lab / source / "server", p)
        require(file_hash(p) == h, "binary")
    target = work / "target/release"
    target.mkdir(parents=True)
    for name in PROVIDERS:
        shutil.copy(lab / "helper-target/release" / name, target / name)
    for prefix in ("clean", "diag"):
        invoke(work, prefix + "-fixture", "setup")
    clean = (work / "clean-root").read_text()
    home = (lab / "short").read_text().strip()
    return dict(
        source=software(),
        evidence={
            str(p.relative_to(lab)): file_hash(p)
            for p in [
                lab / "PRECHOICE.sha256",
                lab / "design-review/SHA256SUMS",
                lab / "preflight/results",
                *sorted((path.parents[1] / "development").rglob("*")),
            ]
            if p.is_file()
        },
        documents={
            str(p.relative_to(W)): file_hash(p)
            for p in (W / "docs/superpowers").glob("*/*zahir-arrival-distribution*.md")
        },
        server=clean + "/fixture.app/Contents/MacOS/aleph-server",
        home=home,
        seed=20261215,
        vectors=VECTORS,
        orders={
            s: order(s) for s in ("estimate", "selection", "validation", "calibration")
        },
        providers={k: file_hash(target / k) for k in PROVIDERS},
        scripts={k: file_hash(work / (k + ".py")) for k in SCRIPTS},
        start=time.monotonic_ns(),
        boot=subprocess.check_output(
            ["sysctl", "-n", "kern.bootsessionuuid"], text=True
        ).strip(),
        utc=time.time_ns(),
    )


def invoke(work, name, *args):
    env = dict(
        os.environ,
        B=str(work),
        W=str(W),
        PYTHONPATH=os.pathsep.join(
            str(W / d) for d in ("scripts/zahir_gateway_response", "qa", "qa/channels")
        ),
    )
    with (
        (work / (name + ".stdout")).open("xb") as out,
        (work / (name + ".stderr")).open("xb") as err,
    ):
        subprocess.run(
            [sys.executable, "-B", work / (name + ".py"), *map(str, args)],
            env=env,
            stdout=out,
            stderr=err,
            check=True,
        )


def inputs():
    return (
        {"plain/server", "instrumented/server", "clean-root", "diag-root"}
        | {"target/release/" + k for k in PROVIDERS}
        | {k + ".py" for k in SCRIPTS}
    )


def outputs(names):
    return {k + s for k in names for s in (".stdout", ".stderr")}


def controls(path, reg, live, seen):
    work = path / "cases"
    files = inputs() | outputs(SCRIPTS) | {"validated/diagnostic.tsv"}
    if live:
        shutil.copytree(
            path.parent / "register/inputs",
            work,
            ignore=shutil.ignore_patterns("*.stdout", "*.stderr"),
        )
        for prefix in ("clean", "diag"):
            invoke(work, prefix + "-fixture", "verify")
        for name, seq in SIZES.items():
            invoke(
                work,
                PROBES[name],
                "plain" if name in ("feasible1", "rmap2") else "instrumented",
                name,
                *seq,
            )
        invoke(work, "ack-read", "diag3", "map3")
        invoke(work, "validate-role", "validated")
        invoke(work, "inventory", "audit", "feasible1", "diag3")
    require(
        len((work / "validated/diagnostic.tsv").read_text().splitlines()) == 351,
        "marker count",
    )
    for name, seq in SIZES.items():
        for i, n in enumerate(seq):
            key = f"{name}/{i}-{n}"
            d = work / key
            diag = name in ("diag3", "map3")
            identity = load(d / "identity.json")
            launch = load(d / "launch.json")
            pid = identity["pid"]
            require(
                identity["count"] == n
                and launch["hash"] == (DIAG if diag else A)
                and load(d / "exit.json")["exit"] == 0
                and ("pid", pid) not in seen
                and launch["start"] > reg["start"],
                "control identity",
            )
            require(
                load(d / "exit.json")["pid"] == pid
                and file_hash(d / "initial.toml") == launch["config"],
                "control provenance",
            )
            seen["pid", pid] = True
            names = "end.toml exit.json frames.gz identity.json initial.toml launch.json server.log steady.json stop.json success.json".split()
            if diag:
                names.append("service.out")
            if name in ("feasible1", "diag3"):
                names.extend(["audit/responses.tsv", "audit/rows.tsv"])
            files.update(key + "/" + f for f in names)
    return {"cases/" + f for f in files}


def execute(path, lab, state, live):
    stage = path.name
    files = {"decision.json"}
    seen = state.setdefault("seen", {})
    status = "pass"
    data = {}
    arms = []
    if stage == "register":
        reg = prepare(path, lab) if live else load(path / "registration.json")
        if live:
            write(path / "registration.json", reg)
        require(
            reg["source"]["pin"] == BASE
            and reg["seed"] == 20261215
            and encoded(reg["vectors"]) == encoded(VECTORS),
            "registration",
        )
        work = path / "inputs"
        for p, h in (
            [("plain/server", A), ("instrumented/server", DIAG)]
            + [("target/release/" + k, reg["providers"][k]) for k in PROVIDERS]
            + [(k + ".py", reg["scripts"][k]) for k in SCRIPTS]
        ):
            require(file_hash(work / p) == h, "registered input")
        require(
            all(file_hash(W / p) == h for p, h in reg["source"]["files"].items()),
            "tool mismatch",
        )
        state["reg"] = reg
        files.add("registration.json")
        files.update(
            "inputs/" + f for f in inputs() | outputs(["clean-fixture", "diag-fixture"])
        )
    reg = state["reg"]

    def acquire(v, c, i, label, attempt=0):
        mode = {"controls": "delay", "estimate": "estimate"}.get(stage, "natural")
        t = {"delay": 60000000, "estimate": 100000000}.get(
            mode, state.get("periods", {}).get(c)
        )
        name = f"arm-{len(arms):02}"
        p = path / name
        spec = dict(
            stage=stage,
            condition=c,
            index=i,
            label=label,
            attempt=attempt,
            mode=mode,
            vector=v,
            server=reg["server"],
            home=reg["home"],
            binary=A,
            schedule=dict(t=t, rounds={"delay": 4, "estimate": 35}.get(mode, 405)),
            registration=state["registration"],
        )
        if live:
            require(file_hash(Path(reg["server"])) == A, "fixture changed")
            with monitoring(path / (name + ".env")):
                asyncio.run(capture(spec, p))
        env = load(path / (name + ".env"))
        reasons = environment(env)
        arm = analyze(p, spec)
        identity = arm["identity"]
        claim(seen, arm)
        require(
            identity["boot"] == reg["boot"]
            and state.get("last", reg["start"])
            < env[0]["ts"]
            <= identity["start"]
            < env[-1]["ts"],
            "lifetime",
        )
        state["last"] = env[-1]["ts"]
        reasons = sorted(set(reasons).union(arm.pop("service_incidents")))
        arm["incidents"] = reasons
        arms.append(arm)
        files.add(name + ".env")
        files.update(name + "/" + f for f in STOCK)
        if stage != "aa":
            require(not reasons, "environment " + str(reasons))
        return arm

    if stage == "controls":
        with monitoring(path / "controls.env") if live else nullcontext():
            files.update(controls(path, reg, live, seen))
        files.add("controls.env")
        require(not environment(load(path / "controls.env")), "controls environment")
        for i, c in enumerate((0, 128, 128, 0)):
            a = acquire(None, c, i, "control")
            require({-3, 3} <= a["proof"]["strata"].keys(), "delay coverage")
    elif stage == "estimate":
        for item in order(stage):
            acquire(*item)
        data = state["periods"] = {
            a["condition"]: period([w["end"] - w["start"] for w in a["writes"]])
            for a in arms
        }
    elif stage == "selection":
        for item in order(stage):
            acquire(*item)
        state["selection"] = arms
    elif stage == "freeze":
        data = state["freeze"] = select(state["selection"])
        status = data["status"]
    elif stage in ("holdout", "validated"):
        f = state["freeze"]
        if stage == "holdout":
            for _, c, i, label in order("validation"):
                acquire(f["winner"], c, i, label)
                data = validate(f, arms)
                if data["status"] == "stop":
                    break
            state["held"] = arms
        else:
            data = validate(f, state["held"])
        status = data["status"]
    elif stage == "aa":
        pairs = state["pairs"] = {0: [], 128: []}
        f = state["freeze"]
        seq = order("calibration")
        for j in range(0, 20, 2):
            c = seq[j][1]
            for attempt in range(3):
                pair = sorted(
                    [
                        acquire(f["winner"], n, i, label, attempt)
                        for _, n, i, label in seq[j : j + 2]
                    ],
                    key=lambda a: a["label"],
                )
                pairs[c].append(pair)
                data = admission(f, state["held"], pairs)
                incidents = set(pair[0]["incidents"] + pair[1]["incidents"])
                if data["reasons"]:
                    status = "stop"
                    break
                if not incidents:
                    break
                if not retry(attempt, incidents, True):
                    status = "stop"
                    data["reasons"].append("attempt exhaustion")
                    break
                pairs[c].pop()
            if status == "stop":
                break
    elif stage == "eligibility":
        data = calibrate(state["freeze"], state["held"], state["pairs"])
        status = data["status"]
    return dict(status=status, stage=stage, data=data, arms=arms), files


def run_chain(root, roots, stage=None, lab=None, report=None):
    require(
        not roots.is_symlink()
        and (root / "stages").resolve() == (root / "stages").absolute(),
        "unsafe campaign path",
    )
    entries = load(roots) if roots.exists() else []
    state = {}
    previous = "0" * 64
    require(isinstance(entries, list) and len(entries) <= len(STAGES), "root count")
    if stage:
        require(
            len(entries) < len(STAGES) and STAGES[len(entries)] == stage, "stage order"
        )
    require(
        {p.name for p in (root / "stages").iterdir()} == set(STAGES[: len(entries)]),
        "unexpected stage",
    )
    for i, entry in enumerate(entries):
        p = root / "stages" / STAGES[i]
        require(entry["stage"] == p.name, "stage")
        verify(p, previous, set(entry["files"]), entry["digest"])
        decision, files = execute(p, None, state, False)
        require(
            sorted(files) == entry["files"]
            and encoded(serial(decision)) == (p / "decision.json").read_bytes(),
            "replay mismatch",
        )
        if report:
            report(decision, state)
        previous = entry["digest"]
        state.setdefault("registration", previous)
        require(
            decision["status"] == "pass" or (not stage and i == len(entries) - 1),
            "blocked predecessor",
        )
    if not stage:
        require(
            entries and (decision["status"] == "stop" or len(entries) == len(STAGES)),
            "incomplete",
        )
        return decision
    if entries:
        require(serial(software()) == state["reg"]["source"], "source change")
    path = root / "stages" / stage
    path.mkdir()
    try:
        decision, files = execute(path, lab, state, True)
        write(path / "decision.json", decision)
        digest = seal(path, previous, files)
        entries.append(dict(stage=stage, files=sorted(files), digest=digest))
        tmp = roots.with_suffix(".next")
        write(tmp, entries)
        tmp.replace(roots)
        print(stage, decision["status"], digest, flush=True)
        return 0 if decision["status"] == "pass" else 2
    except BaseException:
        (path / "failure.txt").write_text(traceback.format_exc())
        raise


def advance(root, stage, lab):
    roots = Path(str(root) + ".roots.json")
    if stage == "register":
        require(not roots.exists() and not root.exists(), "occupied")
        root.mkdir(mode=0o700)
        (root / "stages").mkdir()
        shutil.copytree(lab / "development", root / "development")
    require(
        (root / "stages").is_dir() and (stage == "register" or roots.is_file()),
        "missing predecessor",
    )
    return run_chain(root, roots, stage, lab)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--stage", choices=STAGES, required=True)
    parser.add_argument("--lab", type=Path, required=True)
    args = parser.parse_args()
    raise SystemExit(advance(args.root, args.stage, args.lab))
