"""Pinned source variants and crash-safe restoration."""

import hashlib
import json
import os
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASE = "be07c3a5549c55fdba25e1c2b68f7079ab6b63f0"
RPC = "shared/client/src/connection.rs"
POINTS = {
    "prompt": (
        "src/harness/agent/prompt.rs",
        "downgrading orphaned/duplicate tool result",
    ),
    "dispatch": (
        "src/tools/scoped/dispatch.rs",
        "unattended run: auto-denied confirm-gated tool",
    ),
    "gateway": (
        "src/gateway/execution_engine/shell_authority.rs",
        "one approval publication",
    ),
    "shell": (
        "desktop/nsh-shell/src/shell_operator.rs",
        "Aleph could not confirm the binding result.",
    ),
    "client": ("shared/client/src/config.rs", "Failed to read config:"),
    "cli": ("interfaces/cli/src/commands/gateway_cmd.rs", "Invalid JSON params:"),
    "tui": ("interfaces/tui/src/tui/mod.rs", "events.subscribe for TUI topics failed"),
    "nsh": ("desktop/nsh-shell/src/autostart.rs", "NSH login item write failed:"),
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def manifest():
    result = {}
    for name, (path, anchor) in POINTS.items():
        original = git("show", BASE + ":" + path)
        result[name] = dict(
            path=path, anchor=anchor, original=original, sha=digest(original)
        )
    return result


def variants(source, spec):
    anchor = spec["anchor"].encode()
    if digest(source) != spec["sha"] or source.count(anchor) != 1:
        raise ValueError("source or anchor mismatch")
    return tuple(
        source.replace(anchor, tag + anchor) for tag in (b"[edit-A] ", b"[edit-B] ")
    )


def atomic(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    temp = Path(f.name)
    if path.exists():
        temp.chmod(path.stat().st_mode & 0o777)
    temp.replace(path)


def save(path, obj):
    atomic(path, json.dumps(obj, sort_keys=True, ensure_ascii=False).encode())


def checked(root, name, hashes):
    root = root.resolve()
    path = root / name
    if not path.is_relative_to(root) or path.resolve() != path or path.is_symlink():
        raise ValueError(name)
    if digest(path.read_bytes()) not in hashes:
        raise ValueError("unexpected changes: " + name)
    return path


class Transaction:
    def __init__(self, root, log, originals):
        if log.exists():
            raise ValueError("recover first")
        self.root, self.log = root, log
        self.state = {
            k: dict(original=v.decode(), allowed=[digest(v)])
            for k, v in originals.items()
        }
        self.verify()
        save(log, self.state)

    def verify(self):
        for name, entry in self.state.items():
            checked(self.root, name, entry["allowed"])

    def put(self, name, data):
        self.verify()
        entry = self.state[name]
        if entry["allowed"] == [digest(data)]:
            return
        entry["allowed"].append(digest(data))
        save(self.log, self.state)
        path = checked(self.root, name, entry["allowed"][:1])
        atomic(path, data)
        entry["allowed"] = [digest(data)]
        save(self.log, self.state)
        self.verify()


def restore(root, journal):
    if not journal.exists():
        return
    state = json.loads(journal.read_bytes())
    for name, entry in state.items():
        entry["allowed"].append(digest(entry["original"].encode()))
        checked(root, name, entry["allowed"])
    for name, entry in state.items():
        path = checked(root, name, entry["allowed"])
        data = entry["original"].encode()
        if path.read_bytes() != data:
            atomic(path, data)
        checked(root, name, [digest(data)])
    journal.unlink()
