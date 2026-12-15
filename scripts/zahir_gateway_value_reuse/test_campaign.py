import unittest
import tempfile
from pathlib import Path
from campaign import advance, group, environment, unique, manifest, verify_manifest


class Campaign(unittest.TestCase):
    def test_blocked_stage(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertEqual(advance(root, "aa", root, root / "missing", root), 2)
            folder = root / "freeze"
            folder.mkdir()
            f = folder / "protocol.json"
            f.write_text("a")
            manifest(folder)
            verify_manifest(folder)
            f.write_text("b")
            with self.assertRaises(ValueError):
                verify_manifest(folder)
        ids = set()
        unique(ids, dict(pid=1, boot="a"))
        with self.assertRaises(ValueError):
            unique(ids, dict(pid=1, boot="b"))

    def test_control(self):
        from service import schedule

        slots = schedule(0, 60000000, 4, "delay")
        self.assertEqual(
            {s["id"]: s["after"] for s in slots if "after" in s},
            {10000: 10009, 10003: 10012},
        )

    def test_exclusions(self):
        sample = dict(swap=10, pressure=1, compile=[], nice=0, ts=1)
        self.assertFalse(
            environment([sample, dict(sample, ts=2, compile=["cargo --version"])])
        )
        for change in (
            dict(swap=11),
            dict(pressure=4),
            dict(compile=["rustc --crate-name"]),
            dict(nice=1),
        ):
            self.assertTrue(environment([sample, dict(sample, ts=2, **change)]))
        with self.assertRaises(ValueError):
            environment([])
        attempts = []

        def run(i):
            attempts.append(i)
            return ["swap"]

        self.assertFalse(group(run, True))
        self.assertEqual(attempts, [0, 1, 2])
        attempts.clear()
        self.assertFalse(group(run, False))
        self.assertEqual(attempts, [0])
        attempts.clear()

        def corrupt(i):
            run(i)
            raise ValueError("missed request")

        with self.assertRaises(ValueError):
            group(corrupt, True)
        self.assertEqual(attempts, [0])
