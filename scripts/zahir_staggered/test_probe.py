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

    def test_assembly_overlay(self):
        from probe import diagnostic

        schema = "description_row(descriptor, (*row.contract.schema).clone())"
        self.assertIn(schema.encode().split(b",")[0], diagnostic(schema))
        with self.assertRaises(ValueError):
            diagnostic(schema + schema)
        with self.assertRaises(ValueError):
            diagnostic("description_row(descriptor, missing)")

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
