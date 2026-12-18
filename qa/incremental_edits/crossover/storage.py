import fcntl, json, os, shutil, subprocess, tempfile, tomllib, uuid
from pathlib import Path
from contextlib import contextmanager, ExitStack
from qa.incremental_edits.edits import ROOT, digest, git
from .matrix import BASE, OLD, NEW, PATHS, sources, manifest, schedule

ORIG = dict(N="original", C="original", rpc="new")
PANEL = Path("interfaces/panel/out-bundle")
HERE = Path(__file__).resolve().parent


def check(a, b):
    if a != b:
        raise ValueError(f"mismatch: {str(a)[:150]} vs {str(b)[:150]}")


def load(p):
    return json.loads(p.read_bytes())


def encoded(obj):
    return (
        json.dumps(obj, sort_keys=True, ensure_ascii=False, indent=2).encode() + b"\n"
    )


def atomic(p, data):
    with tempfile.NamedTemporaryFile(dir=p.parent, delete=False) as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    if p.exists():
        os.chmod(f.name, p.stat().st_mode & 0o777)
    os.replace(f.name, p)
    fd = os.open(p.parent, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def save(p, obj):
    atomic(p, encoded(obj))


@contextmanager
def exclusive(archive):
    with ExitStack() as stack:
        for path in [ROOT, archive]:
            check(path.resolve(), path)
            fd = os.open(path, os.O_RDONLY)
            stack.callback(os.close, fd)
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def current(e):
    p = ROOT / PATHS[e]
    check(p.resolve(), p)
    return p.read_bytes()


def verify(states):
    for e, key in states.items():
        check(digest(current(e)), digest(sources()[e][key]))


def install(archive, states):
    journal = archive / "journal.json"
    prior = load(journal) if journal.exists() else ORIG.copy()
    verify(prior)
    target = ORIG | states
    for e, key in target.items():
        if key == prior[e]:
            continue
        save(journal, dict(before=prior, after=prior | {e: key}, editing=e))
        verify(prior)
        atomic(ROOT / PATHS[e], sources()[e][key])
        prior[e] = key
        verify(prior)
        save(journal, prior)
    return target


def restore(archive):
    journal = archive / "journal.json"
    if journal.exists():
        state = load(journal)
        if "editing" in state:
            e = state["editing"]
            state = (
                state["before"]
                if current(e) == sources()[e][state["before"][e]]
                else state["after"]
            )
            verify(state)
            save(journal, state)
        check(set(state), set(ORIG))
        install(archive, ORIG)
        journal.unlink()
    verify(ORIG)


def inode(p):
    check(p.resolve(), p)
    return [p.stat().st_dev, p.stat().st_ino]


def make_slots(a):
    for slot in "XY":
        (a / slot).mkdir()
    save(
        a / "slots.json",
        dict(root=inode(a), slots={k: inode(a / k) for k in "XY"}, done=[]),
    )


def slots(a):
    state = load(a / "slots.json")
    check(state["root"], inode(a))
    for k in "XY":
        check(state["slots"][k], inode(a / k))
    return state


def swap(a):
    if not (a / "sealed.json").is_file() or (a / "phase2").exists():
        raise ValueError("unsafe swap")
    state = slots(a)
    check(load(a / "sealed.json")["phase"], 1)
    if len(state["done"]) == 2:
        raise ValueError("already swapped")
    for k in "XY":
        if k in state["done"]:
            continue
        slots(a)
        check(shutil.rmtree.avoids_symlink_attacks, True)
        fd = os.open(a / k, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            info = os.fstat(fd)
            check([info.st_dev, info.st_ino], state["slots"][k])
            with os.scandir(fd) as entries:
                for entry in entries:
                    if entry.is_dir(follow_symlinks=False):
                        shutil.rmtree(entry.name, dir_fd=fd)
                    else:
                        os.unlink(entry.name, dir_fd=fd)
        finally:
            os.close(fd)
        slots(a)
        state["done"].append(k)
        save(a / "slots.json", state)


def tree(p):
    check(p.resolve(), p)
    out = {}
    for f in sorted(p.rglob("*")):
        check(f.is_symlink(), False)
        if f.is_file():
            out[str(f.relative_to(p))] = digest(f.read_bytes())
    return out


def seed(a):
    registry = "index.crates.io-1949cf8c6b5b557f"
    src = Path.home() / ".cargo/registry"
    dest = a / "home/registry"
    cache = Path("cache") / registry
    idx = Path("index") / registry
    (dest / cache).mkdir(parents=True)
    (dest / idx).mkdir(parents=True)
    config = load(src / idx / "config.json")
    check(config["dl"], "https://static.crates.io/crates")
    save(dest / idx / "config.json", {"dl": config["dl"], "api": "https://crates.io"})
    for pkg in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]:
        if "source" not in pkg:
            continue
        check(pkg["source"], "registry+https://github.com/rust-lang/crates.io-index")
        n = pkg["name"]
        path = cache / (n + "-" + pkg["version"] + ".crate")
        shutil.copyfile(src / path, dest / path)
        check(digest((dest / path).read_bytes()), pkg["checksum"])
        n = n.lower()
        prefix = (
            str(len(n))
            if len(n) < 3
            else "3/" + n[0]
            if len(n) == 3
            else n[:2] + "/" + n[2:4]
        )
        entry = idx / ".cache" / prefix / n
        (dest / entry).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src / entry, dest / entry)


def env(a, slot):
    return {
        k: os.environ[k]
        for k in ("PATH", "HOME", "USER", "TMPDIR", "DEVELOPER_DIR", "SDKROOT")
        if k in os.environ
    } | dict(
        CARGO_HOME=str(a / "home"),
        CARGO_TARGET_DIR=str(a / slot),
        CARGO_NET_OFFLINE="true",
        CARGO_BUILD_JOBS="8",
        CARGO_INCREMENTAL="1",
        RUSTC_WRAPPER="",
        RUSTC_WORKSPACE_WRAPPER="",
        RUSTFLAGS="",
        LC_ALL="C",
    )


def identity(a):
    tools = {
        cmd: subprocess.check_output(cmd.split(), stderr=subprocess.STDOUT, text=True)
        for cmd in [
            "sw_vers",
            "uname -m",
            "sysctl hw.memsize hw.ncpu",
            "rustc -vV",
            "cargo -V",
            "hyperfine -V",
            "xcrun ld -v",
        ]
    }
    return dict(
        ids={
            t["name"]: p["id"]
            for p in json.loads(
                subprocess.check_output(
                    "cargo metadata --locked --no-deps --format-version 1".split(),
                    env=env(a, "X"),
                )
            )["packages"]
            for t in p["targets"]
            if p["name"] in ("aleph-client", "aleph-desktop-host", "aleph-nsh-shell")
            and t["name"]
            in (
                "aleph_client",
                "aleph_desktop_host",
                "aleph_nsh_shell",
                "aleph-nsh-shell",
            )
        },
        base=BASE,
        root=str(ROOT),
        archive=str(a),
        env=env(a, "X"),
        panel=tree(ROOT / PANEL),
        lock=digest((ROOT / "Cargo.lock").read_bytes()),
        scripts={
            p.name: digest(p.read_bytes())
            for p in [
                *HERE.glob("*.py"),
                HERE.parent / "edits.py",
                HERE.parent / "evidence.py",
            ]
        },
        tools=tools,
        files=manifest(),
        schedule=schedule(),
        slots=slots(a)["slots"],
    )


def clean():
    check(Path.cwd().resolve(), ROOT)
    check(
        git(
            "diff",
            "--name-only",
            BASE,
            "--",
            ".",
            ":!docs",
            ":!qa/incremental_edits/crossover",
            ":!report.md",
        ),
        b"",
    )
    check(
        git(
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
            ".",
            ":!qa/incremental_edits/crossover",
        ),
        b"",
    )
    verify(ORIG)


def init(parent, panel):
    clean()
    uid = str(uuid.uuid4())
    a = parent.resolve() / ("aleph-nsh-rpc-" + uid)
    a.mkdir(mode=0o700)
    with exclusive(a):
        hashes = tree(panel.resolve())
        check({"bundle.js", "capabilities.json"} <= hashes.keys(), True)
        if not (ROOT / PANEL).exists():
            shutil.copytree(panel, ROOT / PANEL)
        check(tree(ROOT / PANEL), hashes)
        make_slots(a)
        seed(a)
        inputs = identity(a)
        save(
            a / "batch.json",
            dict(
                uuid=uid,
                inputs=inputs,
                id=uid + "-" + digest(encoded(inputs)),
                panel_source=str(panel.resolve()),
                free=shutil.disk_usage(a).free,
                load=os.getloadavg(),
            ),
        )
        atomic(a / "rpc.diff", git("diff", OLD, NEW, "--", PATHS["rpc"]))
    return a
