import tempfile
import unittest
from pathlib import Path
from probe import anchor, inventory, verify_binary


class Identity(unittest.TestCase):
    def test_unique(self):
        self.assertEqual(anchor("abc", "b", "X"), "aXc")
        for s in ("ac", "abbc"):
            with self.assertRaises(ValueError):
                anchor(s, "b", "X")

    def test_stale(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            p = root / "probe"
            p.write_bytes(b"A")
            a = inventory(root)
            verify_binary(p, a["probe"])
            p.write_bytes(b"B")
            self.assertNotEqual(a, inventory(root))
            with self.assertRaises(ValueError):
                verify_binary(p, a["probe"])
