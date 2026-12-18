import unittest, tempfile
from pathlib import Path
from unittest.mock import patch
from qa.incremental_edits.crossover import storage as s
from qa.incremental_edits.crossover.matrix import PATHS, sources


class Storage(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.root = Path(t.name).resolve()
        self.a = self.root / "archive"
        self.a.mkdir()
        p = patch.object(s, "ROOT", self.root)
        p.start()
        self.addCleanup(p.stop)
        for e, path in PATHS.items():
            f = self.root / path
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(sources()[e][s.ORIG[e]])

    def test_recover(self):
        a = self.a
        f = self.root / PATHS["N"]
        s.install(a, {"N": "A"})
        s.restore(a)
        self.assertEqual(f.read_bytes(), sources()["N"]["original"])
        s.install(a, {"N": "B"})
        f.write_bytes(b"unknown")
        with self.assertRaises(ValueError):
            s.restore(a)
        self.assertEqual(f.read_bytes(), b"unknown")
        self.assertTrue((a / "journal.json").exists())

    def test_identity(self):
        with s.exclusive(self.a):
            with self.assertRaises(BlockingIOError):
                with s.exclusive(self.a):
                    pass
        with self.assertRaises(ValueError):
            s.check({"uuid": "one"}, {"uuid": "two"})

    def test_swap(self):
        a = self.a
        s.make_slots(a)
        (a / "X" / "data").write_text("x")
        with self.assertRaises(ValueError):
            s.swap(a)
        s.save(a / "sealed.json", {"phase": 1})
        (a / "Y").rename(a / "foreign")
        (a / "Y").symlink_to(a / "foreign")
        sentinel = a / "foreign" / "keep"
        sentinel.touch()
        with self.assertRaises(ValueError):
            s.swap(a)
        self.assertTrue(sentinel.exists())
        (a / "Y").unlink()
        (a / "foreign").rename(a / "Y")
        s.swap(a)
        self.assertFalse((a / "X" / "data").exists())
        with self.assertRaises(ValueError):
            s.swap(a)
