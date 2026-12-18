import os, shlex, shutil, signal, subprocess, sys, time, uuid
from pathlib import Path
from . import storage as s, proof as p
from .matrix import schedule, PATHS
from .storage import save, load, check, env, ROOT, ORIG, digest
from .proof import states

ARGS = "--locked -p aleph-nsh-shell --features tsx-panel".split()
CMD = ["cargo", "build", *ARGS, "--message-format=json"]


def stamp():
    return dict(
        time=time.time(), load=os.getloadavg(), free=shutil.disk_usage(ROOT).free
    )


def hashes():
    return {e: digest(s.current(e)) for e in PATHS}


def guard(a, b):
    s.slots(a)
    check(s.tree(ROOT / s.PANEL), b["inputs"]["panel"])
    check(digest((ROOT / "Cargo.lock").read_bytes()), b["inputs"]["lock"])


def build(f, name, b, edit=None):
    with (
        (f / (name + ".jsonl")).open("xb") as out,
        (f / (name + ".err")).open("xb") as err,
    ):
        rc = subprocess.run(
            CMD + (["--timings"] if edit else []), stdout=out, stderr=err
        ).returncode
    save(f / (name + ".status"), rc)
    return p.read_build(f, name, b["inputs"]["ids"], edit)


def fresh(a, f, name, b, state):
    guard(a, b)
    s.install(a, state)
    for i in range(4):
        key = name + str(i)
        _, changed = build(f, key, b)
        s.verify(state)
        if not changed:
            return key
    raise p.ScopeError("never fresh")


def hook(action, f):
    a = f.parents[3]
    b = load(a / "batch.json")
    ctx = load(f / "context.json")
    check(ctx["batch"], b["id"])
    row = ctx["row"]
    start, end = states(row)
    name = "formal" if (f / "warm.proof").exists() else "warm"
    record = f / (name + ".proof")
    if record.exists():
        raise ValueError("extra hook")
    if action == "prepare":
        before = stamp()
        key = fresh(a, f, name + "-base", b, start)
        initial = hashes()
        s.install(a, end)
        save(
            f / "pending.json", dict(begin=before, fresh=key, start=initial, **stamp())
        )
        return
    for ext in (".jsonl", ".err", ".status"):
        (f / ("cargo" + ext)).rename(f / (name + ext))
    s.verify(end)
    guard(a, b)
    events, actual = p.read_build(f, name, b["inputs"]["ids"], row["edit"])
    save(
        record,
        load(f / "pending.json")
        | dict(end=hashes(), rebuilt=actual, marker=p.marker(events, row)),
    )


def sample(archive, row):
    f = archive
    a = f.parents[3]
    b = load(a / "batch.json")
    save(f / "context.json", dict(row=row, batch=b["id"]))
    hooks = [sys.executable, "-B", "-m", __spec__.name]
    quote = shlex.quote
    cmd = (
        shlex.join(CMD)
        + " >"
        + quote(str(f / "cargo.jsonl"))
        + " 2>"
        + quote(str(f / "cargo.err"))
        + '; rc=$?; echo "$rc" >'
        + quote(str(f / "cargo.status"))
        + '; exit "$rc"'
    )
    hf = [
        "hyperfine",
        "--shell=sh",
        "--warmup",
        "1",
        "--runs",
        "1",
        "--prepare",
        shlex.join(hooks + ["prepare", str(f)]),
        "--conclude",
        shlex.join(hooks + ["conclude", str(f)]),
        "--export-json",
        str(f / "bench.json"),
        cmd,
    ]
    with (f / "hyper.out").open("wb") as out, (f / "hyper.err").open("wb") as err:
        rc = subprocess.run(
            hf, env=env(a, row["slot"]), stdout=out, stderr=err
        ).returncode
    save(f / "hyper.status", rc)
    if (f / "fatal").exists():
        raise p.ScopeError((f / "fatal").read_text())
    if rc:
        raise ValueError("hyperfine failed " + str(f))
    save(
        f / "switch.json",
        {
            name: load(f / (name + ".proof"))["time"]
            - load(f / (name + ".proof"))["begin"]["time"]
            for name in ["warm", "formal"]
        },
    )
    p.verify(f, row, b)


def probe(a, f, row):
    b = load(a / "batch.json")
    slot = row["slot"]
    base = ORIG | dict(rpc=row["version"])
    save(f / "begin", stamp())
    fresh(a, f, "prime", b, base)
    for name, args in [("tree", []), ("inverse", ["-i", "aleph-client"])]:
        data = subprocess.check_output(["cargo", "tree", *ARGS, "-e", "normal", *args])
        check(b"aleph-client" in data and b"aleph-nsh-shell" in data, True)
        s.atomic(f / name, data)
    for e in "NC":
        r = row | dict(edit=e, direction="AB")
        start, end = states(r)
        fresh(a, f, e + "-base", b, start)
        s.install(a, end)
        events, changed = build(f, e, b, e)
        s.verify(end)
        save(f / (e + ".proof"), dict(marker=p.marker(events, r), rebuilt=changed))
        shutil.copyfile(a / slot / "cargo-timings/cargo-timing.html", f / (e + ".html"))
    fresh(a, f, "reset", b, base)
    save(f / "end", stamp())


def once(a, phase, b):
    root = a / f"phase{phase}"
    root.mkdir(exist_ok=True)
    plans = p.units(phase)
    for slot in "XY":
        dest = root / slot
        previous = list(dest.glob("*/complete.json"))
        if previous:
            check(len(previous), 1)
            p.audit(previous[0].parent, b["id"], [slot, phase])
            continue
        f = dest / str(uuid.uuid4())
        f.mkdir(parents=True)
        row = next(r for r in schedule() if r["phase"] == phase and r["slot"] == slot)
        save(f / "row", row)
        print("probe", phase, slot, f, flush=True)
        try:
            subprocess.run(
                [sys.executable, "-B", "-m", __spec__.name, "probe", str(f)],
                env=env(a, slot),
                check=True,
            )
        finally:
            s.restore(a)
        p.seal(f, b["id"], [slot, phase])
    done = p.completed(a, phase, b)
    for i, rows in enumerate(plans):
        if i in done:
            continue
        for retry in range(2):
            s.clean()
            guard(a, b)
            f = root / f"u{i:02}" / ("try" + str(uuid.uuid4()))
            f.mkdir(parents=True)
            print("unit", phase, i, rows[0], flush=True)
            try:
                for j, row in enumerate(rows):
                    d = f / str(j)
                    d.mkdir()
                    sample(d, row)
            except Exception as exc:
                save(f / "failure.json", dict(error=repr(exc), **stamp()))
                if (
                    retry
                    or isinstance(exc, p.ScopeError)
                    or not isinstance(exc, ValueError)
                ):
                    raise
                continue
            finally:
                s.restore(a)
            s.clean()
            p.seal(f, b["id"], rows)
            break
    return p.replay(a, phase)


def run(archive):
    a = archive
    b = load(a / "batch.json")
    p.fingerprint(b)
    s.restore(a)
    s.clean()
    check(s.identity(a), b["inputs"])
    check(a.name, "aleph-nsh-rpc-" + b["uuid"])
    sealed = (a / "sealed.json").is_file()
    if not sealed and ((a / "phase2").exists() or s.slots(a)["done"]):
        raise ValueError("missing phase 1 seal")
    rows = p.replay(a, 1) if sealed else once(a, 1, b)
    seal = dict(phase=1, batch=b["id"], hash=digest(s.encoded(rows)))
    if sealed:
        check(load(a / "sealed.json"), seal)
    else:
        save(a / "sealed.json", seal)
    if len(s.slots(a)["done"]) < 2:
        s.swap(a)
    once(a, 2, b)
    s.clean()
    print("complete", a)


def main(action, *args):
    if action == "preview":
        print(s.encoded(schedule()).decode())
        return
    if action == "init":
        print(s.init(*map(Path, args)))
        return
    f = Path(args[0]).resolve()
    if action == "probe":
        return probe(f.parents[2], f, load(f / "row"))
    if action in ("prepare", "conclude"):
        try:
            return hook(action, f)
        except Exception as e:
            if isinstance(e, p.ScopeError) or "mismatch:" in str(e):
                s.atomic(f / "fatal", repr(e).encode())
            raise
    with s.exclusive(f):
        if action == "restore":
            s.restore(f)
        elif action == "run":
            run(f)
        else:
            raise ValueError(action)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    main(*sys.argv[1:])
