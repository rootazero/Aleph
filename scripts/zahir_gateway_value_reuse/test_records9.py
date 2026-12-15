import unittest
import tempfile
import json
import gzip
from pathlib import Path
from records9 import read_run, check_frame, parse, sha, seal


def fixture(root):
    identity = dict(pid=77, boot="run1", started="time", binary="a" * 64)
    manifest = dict(
        version="r9-v1",
        identity=identity,
        role="operator",
        epoch="owner1",
        resolution=1,
    )
    slot = dict(
        id=10,
        socket=1,
        write=9,
        plan=100,
        round=1,
        method="capabilities.describe",
        params={},
    )
    raw = '{"id":10,"result":{},"jsonrpc":"2.0"}'
    frame = dict(
        **slot,
        identity=identity,
        epoch="owner1",
        enqueue=101,
        start=500,
        returned=700,
        received=600,
        end=610,
        raw=raw,
        length=len(raw),
        sha=sha(raw),
        request=json.dumps(
            dict(id=10, method=slot["method"], params={}, jsonrpc="2.0")
        ),
    )
    for name, item in [
        ("manifest.json", manifest),
        ("schedule.jsonl", slot),
        ("inventory.json", {}),
        ("exit.json", dict(code=0, identity=identity)),
    ]:
        (root / name).write_text(json.dumps(item))
    (root / "config").mkdir()
    (root / "config/end.toml").write_text("")
    (root / "resources.jsonl").write_text(
        "\n".join(
            json.dumps(dict(identity=identity, ts=t, cpu=1, rss=2)) for t in (1, 800)
        )
    )
    with gzip.open(root / "frames.jsonl.gz", "wt") as f:
        print(json.dumps(frame), file=f)
    seal(root)
    return frame


class Records(unittest.TestCase):
    def test_crossed_rss(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d)
            fixture(p)
            self.assertEqual(len(read_run(p)["frames"]), 1)
            r = p / "resources.jsonl"
            r.write_text(r.read_text().replace("run1", "run2"))
            seal(p)
            with self.assertRaisesRegex(ValueError, "identity"):
                read_run(p)

    def test_mutated_frame(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d)
            f = fixture(p)
            run = read_run(p)
            for field, value in dict(
                id=22,
                socket=2,
                epoch="revoked",
                start=99,
                received=620,
                sha="x",
                length=12,
                plan=40,
                raw="{}",
                write=11,
            ).items():
                with self.subTest(field=field), self.assertRaises(ValueError):
                    check_frame(dict(f, **{field: value}), run)
            for bad in ('{"id":1,"id":1}', "NaN", "1e999"):
                with self.assertRaises(ValueError):
                    parse(bad)
