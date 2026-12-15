"""Bind each R7 capture immediately after the timed process exits."""

from hashlib import sha256
import json
from pathlib import Path
import re

from replay import check, parse_json

LAUNCH = ["/bin/sh", str(Path(__file__).with_name("launch.sh").resolve())]


def receipt(root, job):
    name = job["name"]
    check(re.fullmatch(r"[a-zA-Z0-9-]+", name), "stream name")
    return root.parent / "streams" / root.name / (name + ".json")


def identify(root, job, legacy):
    name = job["name"]
    pid = job["pid"]
    with (root / (name + ".log")).open("rb") as log:
        first = log.readline()
        check(
            first.startswith(b"R7 ") and parse_json(first[3:])["pid"] == pid,
            "capture pid",
        )
        digest = sha256(first)
        for part in iter(lambda: log.read(1 << 20), b""):
            digest.update(part)
    err = (root / (name + ".err")).read_text()
    ids = re.findall(r"^R7_EXEC_PID=(\d+)$", err, re.MULTILINE)
    check(ids == ([] if legacy else [str(pid)]), "resource process")
    meta = (root / (name + ".json")).read_bytes()
    check(parse_json(meta)["rc"] == 0, "capture exit")
    return dict(
        pid=pid,
        legacy=legacy,
        log=digest.hexdigest(),
        err=sha256(err.encode()).hexdigest(),
        meta=sha256(meta).hexdigest(),
    )


def bind(root, job, *, legacy=False):
    path = receipt(root, job)
    record = identify(root, job, legacy)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x") as f:
        json.dump(record, f, sort_keys=True)


def verify(root, job):
    path = receipt(root, job)
    check(path.is_file(), "missing stream receipt")
    record = parse_json(path.read_bytes())
    check(record == identify(root, job, record["legacy"]), "stream mismatch")
    return not record["legacy"]
