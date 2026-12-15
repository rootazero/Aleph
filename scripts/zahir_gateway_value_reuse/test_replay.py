import unittest
import tempfile
from pathlib import Path
from records9 import dump, parse
from campaign import manifest
from replay import legacy, replay, ack, check_diagnostic


class Replay(unittest.TestCase):
    def test_legacy_21(self):
        row = legacy(
            21,
            12,
            [dict(start=i, end=i + 1) for i in range(9)]
            + [dict(start=10, end=50), dict(start=14, end=45)],
            12,
            19,
        )
        self.assertEqual(
            (row["seen"], row["bounds"], row["verdict"]), (21, [21, 23], "unknown")
        )

    def test_relocated(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            root = p / "first"
            r = root / "register"
            r.mkdir(parents=True)
            samples = [
                dict(nice=0, compile=[], pressure=1, swap=0, ts=i) for i in range(2)
            ]
            dump(r / "environment.json", samples)
            dump(
                r / "registration.json",
                dict(conditions=[0, 128], seed=20261215, rounds=[5, 400]),
            )
            manifest(r)
            replay(root, p / "one")
            root.rename(p / "later")
            replay(p / "later", p / "two")
            self.assertEqual(
                (p / "one/decision.json").read_bytes(),
                (p / "two/decision.json").read_bytes(),
            )
            with self.assertRaises(FileExistsError):
                replay(p / "later", p / "two")
            r = p / "later/register"
            (r / "SHA256SUMS").unlink()
            (r / "environment.json").unlink()
            samples[1]["swap"] = 2
            dump(r / "environment.json", samples)
            manifest(r)
            replay(p / "later", p / "stopped")
            self.assertIn("swap", (p / "stopped/decision.json").read_text())
            (r / "fake").symlink_to(p / "one")
            with self.assertRaises(ValueError):
                replay(p / "later", p / "forged")
            (r / "fake").unlink()
            (r / "SHA256SUMS").write_text("00  ../missing")
            with self.assertRaises(ValueError):
                replay(p / "later", p / "forged2")

    def test_forgeries(self):
        with self.assertRaises(ValueError):
            parse('{"id":1,"id":2}')
        t = dict(seq=1, mount="m", ns=5)
        u = dict(t, applied=2, ns=7)
        ack(t, u, {("m", 2): 6})
        for v in (dict(u, seq=2), dict(u, mount="x"), dict(u, applied=0)):
            with self.assertRaises(ValueError):
                ack(t, v, {("m", 2): 6})
        for changes in (
            dict(wait=1),
            dict(deducted=10),
            dict(cursor=8),
            dict(cpu=-1),
            dict(events=[1, 1]),
            dict(length=2),
            dict(socket=1),
        ):
            with self.assertRaises(ValueError):
                check_diagnostic(
                    dict(
                        dict(cpu=1, cursor=9, length=3, socket=0, events=[1]), **changes
                    ),
                    3,
                    0,
                )
