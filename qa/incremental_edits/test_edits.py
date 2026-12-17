import tempfile
import unittest
from pathlib import Path
from edits import variants, restore, Transaction, digest, manifest


class Edits(unittest.TestCase):
    def test_unique(self):
        for raw in (b"xx", b"y"):
            with self.assertRaises(ValueError):
                variants(raw, dict(sha=digest(raw), anchor="x"))
        with self.assertRaises(ValueError):
            variants(b"xy", dict(sha=digest(b"x"), anchor="x"))
        for spec in manifest().values():
            a, b = variants(spec["original"], spec)
            self.assertNotEqual(a, b)
            self.assertEqual(len(a), len(b))

    def test_interrupted(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            path, log = root / "x", root / "log"
            path.write_bytes(b"old")
            t = Transaction(root, log, {"x": b"old"})
            t.put("x", b"new")
            restore(root, log)
            restore(root, log)
            self.assertEqual(path.read_bytes(), b"old")
            t = Transaction(root, log, {"x": b"old"})
            t.put("x", b"new")
            path.write_bytes(b"foreign")
            with self.assertRaises(ValueError):
                restore(root, log)
            self.assertEqual(path.read_bytes(), b"foreign")
            with self.assertRaises(ValueError):
                t.put("x", b"old")
            with self.assertRaises(ValueError):
                Transaction(root, root / "other", {"../x": b"old"})
