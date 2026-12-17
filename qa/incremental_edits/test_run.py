import tempfile
import unittest
from pathlib import Path
from run import schedule, pending, record, key


class Run(unittest.TestCase):
    def test_order(self):
        rows = schedule()
        self.assertEqual(len(rows), 273)
        self.assertEqual(len(set(map(key, rows))), 273)
        reverse = [r for r in rows if r["order"] == "reverse"]
        self.assertEqual([r["version"] for r in reverse[:2]], ["new", "old"])

    def test_resume(self):
        with tempfile.TemporaryDirectory() as d:
            archive = Path(d)
            a, b = schedule()[:2]
            raw = archive / "data"
            raw.write_text("test")
            record(archive, a, [raw])
            self.assertEqual(pending([a, b], archive), [b])
            record(archive, b, [raw])
            self.assertEqual(pending([a, b], archive), [])
            raw.write_text("changed")
            with self.assertRaises(ValueError):
                pending([a, b], archive)
