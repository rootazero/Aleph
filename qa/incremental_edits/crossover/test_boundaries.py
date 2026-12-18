import tempfile, unittest
from pathlib import Path
from unittest.mock import patch
from qa.incremental_edits.crossover import storage as s, run, report
from qa.incremental_edits.crossover.matrix import schedule, PATHS, sources


class Boundaries(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.root = Path(t.name).resolve()
        self.a = self.root / "aleph-nsh-rpc-test"
        self.a.mkdir()

    def test_swap_race(self):
        a = self.a
        s.make_slots(a)
        s.save(a / "sealed.json", dict(phase=1))
        external = self.root / "external"
        external.mkdir()
        sentinel = external / "keep"
        sentinel.touch()
        original = s.slots
        calls = []

        def replace_after_check(path):
            state = original(path)
            calls.append(1)
            if len(calls) == 2:
                (a / "X").rename(a / "saved")
                (a / "X").symlink_to(external)
            return state

        with patch.object(s, "slots", replace_after_check):
            with self.assertRaises((OSError, ValueError)):
                s.swap(a)
        self.assertTrue(sentinel.exists())

    def test_sealed_resume(self):
        a = self.a
        s.save(
            a / "batch.json",
            dict(uuid="test", id="test-" + s.digest(s.encoded({})), inputs={}),
        )
        s.save(a / "sealed.json", {})
        (a / "phase2").mkdir()
        with (
            patch.object(s, "restore"),
            patch.object(s, "clean"),
            patch.object(s, "identity", return_value={}),
            patch.object(run, "once", return_value=[]) as once,
        ):
            with self.assertRaises(ValueError):
                run.run(a)
            once.assert_not_called()

    def test_decimal(self):
        rows = []
        for r in schedule():
            x = (
                (0.3 if r["round"] <= 3 else 0.4)
                if r["edit"] == "hot"
                else (2.0 if r["version"] == "old" else 2.1)
            )
            rows.append(r | dict(seconds=x, rebuilt=[]))
        self.assertFalse(report.summarize(rows)["gate"])

    def test_interrupted(self):
        with patch.object(s, "ROOT", self.root):
            for e, path in PATHS.items():
                f = self.root / path
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_bytes(sources()[e][s.ORIG[e]])
            f = self.root / PATHS["N"]
            f.write_bytes(sources()["N"]["A"])
            s.save(
                self.a / "journal.json",
                dict(before=s.ORIG, after=s.ORIG | {"N": "A"}, editing="N"),
            )
            f.write_bytes(b"changed")
            with self.assertRaises(ValueError):
                s.restore(self.a)
            self.assertEqual(f.read_bytes(), b"changed")
