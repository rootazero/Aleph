"""Compile isolated baseline functions, then feed them visible synthetic schemas."""

import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import subprocess
from mode_round2 import probe


def extract(path, a, b):
    return chr(10).join((ROOT / "src" / path).read_text("utf8").splitlines()[a - 1 : b])


def build():
    source = (
        Path(__file__)
        .with_name("micro.rs.in")
        .read_text()
        .replace("// TOOLSEARCH", extract("tools/tool_search.rs", 28, 194))
        .replace("// PRESSURE", extract("context/budget/pressure.rs", 5, 254))
    )
    (root / "micro.rs").write_text(source, "utf8")
    for level in [0, 3]:
        subprocess.run(
            [
                "rustc",
                "--edition=2021",
                "-Adead_code",
                "-C",
                f"opt-level={level}",
                str(root / "micro.rs"),
                "-o",
                str(root / f"micro{level}.exe"),
            ],
            check=True,
        )


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("baseline", type=Path)
parser.add_argument("output", type=Path)
args = parser.parse_args()
ROOT = args.baseline.resolve(strict=True)
root = args.output.resolve()
root.mkdir(parents=True)
base = ROOT / "target/debug/aleph-server.exe"
build()
orig = probe.g.desktop_core
samples = {}


@contextmanager
def wrapped(exe, out, reply, *a, **kw):
    def tap(body):
        ts = body.get("tools") or []
        if ts:
            samples.setdefault(len(ts), ts)
        return reply(body)

    with orig(exe, out, tap, *a, **kw) as handles:
        yield handles


probe.g.desktop_core = wrapped
probe.trial(base, root / "replay", "plain")
res = []
for n, ts in samples.items():
    fields = [
        s
        for t in ts
        for s in (
            t["name"],
            t.get("description", ""),
            json.dumps(
                t.get("input_schema"), ensure_ascii=False, separators=(",", ":")
            ),
        )
    ]
    assert all(chr(0) not in s for s in fields)
    wire = (chr(0).join(fields) + chr(0)).encode()
    for level in [0, 3]:
        output = subprocess.run(
            [root / f"micro{level}.exe"], input=wire, capture_output=True, check=True
        ).stdout
        res.append(
            dict(
                tools=n,
                bytes=len(wire),
                opt=level,
                samples=[
                    list(map(int, line.split(b","))) for line in output.splitlines()
                ],
            )
        )
(root / "replay" / "micro.json").write_text(json.dumps(res))
