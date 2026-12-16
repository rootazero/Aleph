import unittest
import tempfile
import shutil
from unittest.mock import patch
from pathlib import Path
from replay10 import replay, independent
from campaign10 import STAGES, write, seal, encoded
from statistics9 import HALF


class Portable(unittest.TestCase):
    def test_mass(self):
        rows = [(-1, 2), (0, 8), (1, 99)]
        self.assertEqual(independent(rows, HALF, 99), 8)
        self.assertEqual(independent(rows, None, 99), 99)
        self.assertIsNone(independent(rows[:1], HALF, 99))

    def test_relocated_replay(self):
        for stop in ("freeze", "holdout", "aa", "eligibility"):
            with tempfile.TemporaryDirectory() as t:
                parent = Path(t).resolve()
                src = parent / "old"
                moved = parent / "new"
                roots = parent / "roots"
                fresh = parent / "out"
                entries = []
                prev = "0" * 64

                def fixture(p, *args):
                    return dict(
                        stage=p.name,
                        status="stop"
                        if p.name == stop and stop != "eligibility"
                        else "pass",
                        arms=[],
                    ), {"decision.json"}

                for s in STAGES:
                    p = src / "stages" / s
                    p.mkdir(parents=True)
                    d, files = fixture(p)
                    write(p / "decision.json", d)
                    prev = seal(p, prev, files)
                    entries.append(dict(stage=s, digest=prev, files=sorted(files)))
                    if s == stop:
                        break
                write(roots, entries)
                shutil.move(src, moved)
                expected = encoded(d)
                with patch("campaign10.execute", side_effect=fixture):
                    self.assertEqual(replay(moved, roots, fresh), 0)
                    self.assertEqual((fresh / "decision.json").read_bytes(), expected)
                    self.assertRaises(ValueError, replay, moved, roots, fresh)
                    (moved / "stages" / stop / "decision.json").write_bytes(b"{}")
                    self.assertRaises(
                        ValueError, replay, moved, roots, parent / "other"
                    )
