"""Run from the isolated checkout with python3 -B."""

import fcntl
import json
import mmap
import os
import platform
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from edits import (
    ROOT,
    BASE,
    RPC,
    Transaction,
    digest,
    git,
    manifest,
    restore,
    save,
    variants,
)
from evidence import pairs, stats, validate

COMMANDS = {
    "server": "-p alephcore --bin aleph-server",
    "lib": "-p alephcore --lib",
    "cli": "-p aleph-cli",
    "tui": "-p aleph-tui",
    "nsh": "-p aleph-nsh-shell --features tsx-panel",
}
BLOBS = {
    "old": "b5be8e62bfdc302f9a04351d9037546ed077a75c",
    "new": "96b194d42365d92218c7ed36d139c383406d35c0",
}
HERE = Path(__file__).resolve()


def schedule():
    rows = []
    for target in COMMANDS:
        core = target in ("server", "lib")
        versions = ["new"] if core else ["old", "new"]
        single = ["hot"] + (["prompt", "dispatch", "gateway"] if core else [])
        if target == "nsh":
            single.append("shell")
        for edit in single:
            for version in versions if edit == "hot" else ["new"]:
                for index in range(1, 8):
                    rows.append(
                        dict(
                            target=target,
                            edit=edit,
                            version=version,
                            index=index,
                            order="single",
                        )
                    )
        if not core:
            for edit in ("client", target):
                for order, sequence in [
                    ("forward", versions),
                    ("reverse", versions[::-1]),
                ]:
                    for index in range(1, 8):
                        for version in sequence:
                            rows.append(
                                dict(
                                    target=target,
                                    edit=edit,
                                    version=version,
                                    index=index,
                                    order=order,
                                )
                            )
    return rows


def key(row):
    return "-".join(
        str(row[k]) for k in ("target", "edit", "order", "version", "index")
    )


def hashes(archive, paths):
    return {str(p.relative_to(archive)): digest(p.read_bytes()) for p in paths}


def record(archive, row, paths):
    save(archive / (key(row) + ".json"), dict(row=row, files=hashes(archive, paths)))


def pending(rows, archive):
    todo = []
    for r in rows:
        path = archive / (key(r) + ".json")
        if not path.exists():
            todo.append(r)
            continue
        data = json.loads(path.read_bytes())
        if any(data["row"][k] != v for k, v in r.items()) or data["files"] != hashes(
            archive, [archive / p for p in data["files"]]
        ):
            raise ValueError("archive changed: " + str(path))
    return todo


def load(path):
    return json.loads(path.read_bytes())


def inspect_build(folder, name, expected, status=0):
    err = (folder / (name + ".err")).read_text()
    if "Blocking waiting for file lock" in err:
        raise ValueError("lock wait")
    with (folder / (name + ".jsonl")).open() as f:
        return validate(f, status, expected)


def hook(action, folder):
    ctx = load(folder / "context")
    t = Transaction.__new__(Transaction)
    t.root, t.log = ROOT, folder.parent / "journal"
    t.state = load(t.log)
    t.verify()
    phase = "formal" if (folder / "warm.jsonl").exists() else "warm"
    if action == "prepare":
        if (folder / (phase + ".jsonl")).exists():
            raise ValueError("extra prepare")
        if ctx["path"]:
            spec = ctx["spec"]
            data = (folder / ("first" if phase == "formal" else "second")).read_bytes()
            if digest(data) != spec[phase]:
                raise ValueError("variant changed")
            t.put(ctx["path"], data)
    else:
        for ext in (".jsonl", ".err"):
            (folder / ("cargo" + ext)).rename(folder / (phase + ext))
        inspect_build(folder, phase, set(map(tuple, ctx["expected"])))
        save(
            folder / (phase + ".sha"), {k: v["allowed"][0] for k, v in t.state.items()}
        )


def probe(cmd, folder, name, expected=None):
    with (
        (folder / (name + ".jsonl")).open("w") as out,
        (folder / (name + ".err")).open("w") as err,
    ):
        p = subprocess.run(cmd, stdout=out, stderr=err)
    return inspect_build(folder, name, expected, p.returncode)


def marker(folder, spec, tag):
    needle = b"[edit-" + tag + b"] " + spec["anchor"].encode()
    with (folder / "timing.jsonl").open() as f:
        for line in f:
            e = json.loads(line)
            if e.get("fresh") is not False or e["reason"] != "compiler-artifact":
                continue
            for file in e["filenames"]:
                p = Path(file)
                if p.suffix != ".rlib":
                    continue
                dep = p.with_suffix(".d")
                if not dep.exists():
                    dep = p.parent / (p.stem.removeprefix("lib") + ".d")
                if not dep.exists() or spec["path"] not in dep.read_text():
                    continue
                with (
                    p.open("rb") as stream,
                    mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as buf,
                ):
                    if buf.find(needle) >= 0:
                        return [str(dep), str(p)]
    raise ValueError("inactive anchor: " + spec["path"])


def sample(archive, row, specs, originals):
    target, version, edit = row["target"], row["version"], row["edit"]
    core = target in ("server", "lib")
    cache = archive / (target if core else target + "-" + version)
    os.environ["CARGO_TARGET_DIR"] = str(cache)
    cmd = [
        "cargo",
        "build",
        "--locked",
        "--message-format=json",
        *COMMANDS[target].split(),
    ]
    folder = Path(tempfile.mkdtemp(prefix=key(row) + ".", dir=archive))
    print(time.strftime("%F %T"), folder.name, flush=True)
    log = archive / "journal"
    t = Transaction(ROOT, log, originals)
    if version == "old":
        t.put(RPC, git("cat-file", "blob", BLOBS["old"]))
    spec = specs.get(edit)
    ctx = dict(path=None, command=cmd)
    if spec:
        a, b = variants(spec["original"], spec)
        first, second = (a, b) if row["index"] % 2 else (b, a)
        ctx.update(
            path=spec["path"], spec=dict(warm=digest(second), formal=digest(first))
        )
        (folder / "first").write_bytes(first)
        (folder / "second").write_bytes(second)
        t.put(spec["path"], first)
    initial = probe(cmd, folder, "initial")
    t.verify()
    probe(cmd, folder, "fresh", set())
    group = archive / f"{target}-{version}-{edit}.probe"
    if not group.exists():
        if spec:
            t.put(spec["path"], second)
        expected = probe(cmd + ["--timings"], folder, "timing")
        names = {x[1] for x in expected}
        owner = (
            "alephcore"
            if core
            else "aleph_" + ("nsh_shell" if target == "nsh" else target)
        )
        if spec and (
            owner not in names
            or ("aleph_client" in names) != (edit == "client")
            or (not core and "alephcore" in names)
        ):
            raise ValueError(names)
        if not spec and expected:
            raise ValueError(names)
        proof = marker(folder, spec, b"B" if second == b else b"A") if spec else []
        shutil.copy(cache / "cargo-timings/cargo-timing.html", folder / "timing.html")
        if spec:
            t.put(spec["path"], first)
            probe(cmd, folder, "reset", expected)
            probe(cmd, folder, "ready", set())
        save(group, dict(expected=sorted(expected), proof=proof, folder=folder.name))
    ctx["expected"] = load(group)["expected"]
    save(folder / "context", ctx)
    hook_cmd = [sys.executable, "-B", str(HERE)]
    timed = (
        shlex.join(cmd)
        + " >"
        + shlex.quote(str(folder / "cargo.jsonl"))
        + " 2>"
        + shlex.quote(str(folder / "cargo.err"))
    )
    subprocess.run(
        [
            "hyperfine",
            "--shell=sh",
            "--warmup",
            "1",
            "--runs",
            "1",
            "--prepare",
            shlex.join(hook_cmd + ["prepare", str(folder)]),
            "--conclude",
            shlex.join(hook_cmd + ["conclude", str(folder)]),
            "--export-json",
            str(folder / "bench.json"),
            timed,
        ],
        check=True,
        stdout=(folder / "hyper.out").open("w"),
        stderr=(folder / "hyper.err").open("w"),
    )
    (result,) = load(folder / "bench.json")["results"]
    (measurement,) = result["measurements"]
    if measurement["exit_code"] or measurement["time_wall_clock"]["unit"] != "second":
        raise ValueError(measurement)
    for phase in ("warm", "formal"):
        actual = load(folder / (phase + ".sha"))
        if spec and actual[spec["path"]] != ctx["spec"][phase]:
            raise ValueError("source mismatch")
    restore(ROOT, log)
    record(
        archive,
        dict(
            row,
            seconds=measurement["time_wall_clock"]["value"],
            rebuilt=ctx["expected"],
            initial=sorted(initial),
            folder=folder.name,
        ),
        [group, *folder.iterdir()],
    )


def summary(archive):
    rows = [load(archive / (key(r) + ".json"))["row"] for r in schedule()]
    groups = {}
    for r in rows:
        k = (r["target"], r["edit"], r["order"])
        groups.setdefault(k, []).append(r)
    report = {}
    for k, group in groups.items():
        result = {}
        for version in sorted({r["version"] for r in group}):
            chunk = [r for r in group if r["version"] == version]
            result[version] = dict(
                stats([r["seconds"] for r in chunk]), rebuilt=chunk[0]["rebuilt"]
            )
        if k[-1] != "single":
            result["paired"] = stats(pairs(group))
            a, b = result["old"]["median"], result["new"]["median"]
            result.update(delta=b - a, percent=100 * (b / a - 1), speedup=a / b)
        report["/".join(k)] = result
    return dict(environment=load(archive / "environment"), groups=report)


def environment():
    bundle = ROOT / "interfaces/panel/out-bundle"
    files = [p for p in bundle.rglob("*") if p.is_file()]
    if not files:
        raise ValueError("missing Panel bundle")
    return dict(
        base=BASE,
        root=str(ROOT),
        os=platform.platform(),
        panel=hashes(ROOT, files),
        lock=digest((ROOT / "Cargo.lock").read_bytes()),
        tools=hashes(ROOT, HERE.parent.glob("*.py")),
        versions={
            c: subprocess.check_output(c.split(), text=True).strip()
            for c in ["rustc -vV", "cargo -V", "hyperfine -V"]
        },
        config={
            k: v
            for k, v in os.environ.items()
            if k
            in (
                "CARGO_HOME",
                "CARGO_NET_OFFLINE",
                "CARGO_BUILD_JOBS",
                "CARGO_INCREMENTAL",
                "RUSTC_WRAPPER",
                "RUSTFLAGS",
                "RUSTC_WORKSPACE_WRAPPER",
            )
        },
        commands=COMMANDS,
    )


def main(action, archive):
    if action in ("prepare", "conclude"):
        return hook(action, archive)
    os.chdir(ROOT)
    if (
        git("rev-parse", "--git-dir").strip() == b".git"
        or not (ROOT / ".git").is_file()
    ):
        raise ValueError("requires isolated worktree")
    if archive.parent != ROOT.parent or not archive.name.startswith(
        "aleph-real-edits."
    ):
        raise ValueError("use a dedicated sibling directory")
    if action not in ("run", "recover", "summarize"):
        raise ValueError(action)
    os.environ.update(
        CARGO_HOME=str(archive / "home"),
        CARGO_NET_OFFLINE="true",
        CARGO_INCREMENTAL="1",
        CARGO_BUILD_JOBS="8",
        RUSTC_WRAPPER="",
    )
    lock = (
        Path(git("rev-parse", "--absolute-git-dir").decode().strip())
        / "real-edits.lock"
    ).open("a")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    env = archive / "environment"
    if action == "summarize":
        if pending(schedule(), archive):
            raise ValueError("incomplete")
        print(json.dumps(summary(archive), indent=2))
        return
    if not env.exists():
        if (
            (archive / "journal").exists()
            or not (archive / "owner").is_file()
            or (archive / "owner").read_text().strip() != str(ROOT)
        ):
            raise ValueError("missing ownership")
        save(env, environment())
    if load(env)["root"] != str(ROOT):
        raise ValueError("wrong checkout")
    restore(ROOT, archive / "journal")
    if action == "recover":
        return
    if load(env) != environment():
        raise ValueError("environment changed")
    if git("status", "--porcelain") or git(
        "diff", BASE, "--", ".", ":!docs", ":!qa/incremental_edits", ":!report.md"
    ):
        raise ValueError("unexpected checkout")
    specs = manifest()
    originals = {s["path"]: s["original"] for s in specs.values()}
    originals[RPC] = git("cat-file", "blob", BLOBS["new"])
    for r in pending(schedule(), archive):
        if shutil.disk_usage(archive).free < 10 * 1024**3:
            raise ValueError("low disk space")
        if git("status", "--porcelain"):
            raise ValueError("checkout changed")
        sample(archive, r, specs, originals)
    if git("status", "--porcelain"):
        raise ValueError("not restored")


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]).resolve())
