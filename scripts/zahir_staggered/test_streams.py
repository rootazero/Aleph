import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase
from replay import parse_json
from streams import bind, verify


class StreamTests(TestCase):
    def test_duplicates(self):
        with self.assertRaises(ValueError):
            parse_json('{"trace":{"mapped":-10,"mapped":51}}')

    def test_binding(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp) / "screen-B-0"
            root.mkdir()

            def create(pid):
                name = str(pid)
                (root / (name + ".json")).write_text(json.dumps({"rc": 0, "pid": pid}))
                (root / (name + ".log")).write_text(
                    "R7 " + json.dumps({"pid": pid}) + "\n"
                )
                (root / (name + ".err")).write_text(
                    f"R7_EXEC_PID={pid}\n {pid * 200}  maximum resident set size\n"
                )
                return dict(name=name, pid=pid)

            a, b = create(1), create(2)
            for job in (a, b):
                bind(root, job)
                self.assertTrue(verify(root, job))
            for ext in (".err", ".log", ".json"):
                f = root / ("1" + ext)
                saved = f.read_bytes()
                f.write_bytes((root / ("2" + ext)).read_bytes())
                with self.assertRaises(ValueError):
                    verify(root, a)
                f.write_bytes(saved)
            c = create(3)
            (root / "3.err").write_bytes((root / "2.err").read_bytes())
            with self.assertRaises(ValueError):
                bind(root, c)
            (root / "3.err").write_text(" 500 maximum resident set size\n")
            with self.assertRaises(ValueError):
                bind(root, c)
            bind(root, c, legacy=True)
            self.assertFalse(verify(root, c))
