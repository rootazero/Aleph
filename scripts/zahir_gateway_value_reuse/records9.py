import gzip
import hashlib
import json
import math
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def parse(raw):
    def obj(pairs):
        d = dict(pairs)
        require(len(d) == len(pairs), "duplicate key")
        return d

    def finite(s):
        x = float(s)
        require(math.isfinite(x), "nonfinite")
        return x

    return json.loads(
        raw, object_pairs_hook=obj, parse_float=finite, parse_constant=finite
    )


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def file_hash(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def hashes(root):
    entries = {}
    for p in sorted(root.rglob("*")):
        require(not p.is_symlink(), "symlink")
        if p.is_file() and p != root / "hashes.json":
            entries[str(p.relative_to(root))] = file_hash(p)
    return entries


def dump(path, value):
    with path.open("x") as f:
        json.dump(value, f, ensure_ascii=False, allow_nan=False)


def seal(root):
    h = hashes(root)
    path = root / "hashes.json"
    require(not path.is_symlink(), "symlink")
    path.write_text(json.dumps(h))


def verify(root):
    h = hashes(root)
    require(parse((root / "hashes.json").read_bytes()) == h, "file integrity")


def check_frame(frame: dict, run: dict) -> None:
    m = run["manifest"]
    require(
        frame["identity"] == m["identity"] and frame["epoch"] == m["epoch"], "identity"
    )
    slot = run["slots"].get(frame["id"])
    require(
        slot
        and all(frame[k] == v and type(frame[k]) == type(v) for k, v in slot.items()),
        "schedule",
    )
    a, b, c, d, e = (
        frame[k] for k in ["enqueue", "start", "returned", "received", "end"]
    )
    require(
        all(type(x) is int for x in [a, b, c, d, e])
        and slot["plan"] <= a <= b <= d <= e
        and b <= c,
        "clock",
    )
    raw = frame["raw"]
    require(frame["length"] == len(raw.encode()) and sha(raw) == frame["sha"], "bytes")
    req = parse(frame["request"])
    reply = parse(raw)
    for data in (req, reply):
        require(
            data["jsonrpc"] == "2.0"
            and type(data["id"]) is int
            and data["id"] == slot["id"],
            "rpc identity",
        )
    require(
        req["method"] == slot["method"] and req["params"] == slot["params"], "request"
    )
    require("result" in reply and "error" not in reply, "rpc error")


def read_run(root: Path) -> dict:
    verify(root)

    def load(name):
        return parse((root / name).read_bytes())

    def stream(name):
        return [parse(s) for s in (root / name).read_bytes().splitlines()]

    m = load("manifest.json")
    identity = m["identity"]
    exit_record = load("exit.json")
    require(
        m["version"] == "r9-v1" and m["role"] == "operator" and m["resolution"] > 0,
        "version or role",
    )
    require(
        exit_record["identity"] == identity and exit_record["code"] == 0,
        "exit identity",
    )
    resources = stream("resources.jsonl")
    last = -1
    cpu = 0
    for item in resources:
        require(item["identity"] == identity, "resource identity")
        require(
            item["ts"] > last and item["cpu"] >= cpu and item["rss"] > 0,
            "resource clock",
        )
        last = item["ts"]
        cpu = item["cpu"]
    schedule = stream("schedule.jsonl")
    slots = {x["id"]: x for x in schedule}
    require(
        len(slots) == len(schedule) > 0 and len(resources) >= 2, "incomplete manifest"
    )
    frames = []
    seen = set()
    run = dict(
        manifest=m,
        schedule=schedule,
        slots=slots,
        frames=frames,
        resources=resources,
        inventory=load("inventory.json"),
        config={p.name: p.read_text() for p in (root / "config").glob("*.toml")},
    )
    with gzip.open(root / "frames.jsonl.gz") as stream_file:
        for line in stream_file:
            f = parse(line)
            check_frame(f, run)
            require(f["id"] not in seen, "duplicate id")
            seen.add(f["id"])
            frames.append(f)
            require(
                resources[0]["ts"] <= f["start"]
                and max(f["end"], f["returned"]) <= last,
                "resource coverage",
            )
    require(seen == slots.keys(), "missing frame")
    return run
