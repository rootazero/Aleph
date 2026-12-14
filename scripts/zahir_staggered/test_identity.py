from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from compare import validate_job, eligible


class JobTest(unittest.TestCase):
    def test_evidence_binding(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "A-plain-opt"
            sha = "a" * 64
            (root / "hash-A-plain.log").write_text(f"{sha}  {path}\n")
            record = {
                "rc": 0,
                "argv": [str(path), "r7"],
                "health": [{"time": 1}, {"time": 2}],
            }
            job = {"sha": sha, "pid": 72}
            validate_job(root, "A", job, record)
            with self.assertRaises(ValueError):
                validate_job(root, "A", dict(job, sha="b" * 64), record)
            with self.assertRaises(ValueError):
                validate_job(
                    root, "A", job, dict(record, argv=["/wrong/A-plain-opt", "r7"])
                )
            with self.assertRaises(ValueError):
                validate_job(root, "A", job, dict(record, health=[]))

    def test_selection_is_stricter_than_screen(self):
        ok = dict(advance=True, stable=True, adjacent=True)
        self.assertTrue(eligible("screen", dict(ok, stable=False, adjacent=False)))
        for k in ok:
            self.assertFalse(eligible("formal", dict(ok, **{k: False})))
            self.assertFalse(eligible("repeat", dict(ok, **{k: False})))
