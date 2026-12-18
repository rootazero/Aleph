import unittest, tempfile, json
from pathlib import Path
from qa.incremental_edits.crossover import proof as p, run
from qa.incremental_edits.crossover.storage import save
from qa.incremental_edits.crossover.matrix import schedule


class Run(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.a = Path(t.name).resolve()

    def test_hooks(self):
        for row in schedule():
            first, last = run.states(row)
            if row["edit"] == "hot":
                self.assertEqual(first, last)
            else:
                self.assertEqual(
                    first[row["edit"]] + last[row["edit"]], row["direction"]
                )

    def test_artifacts(self):
        ids = {name: name for name in p.NAMES}
        events = [
            dict(
                reason="compiler-artifact",
                package_id=n,
                target=dict(name=n, kind=[kind]),
                fresh=True,
            )
            for n, kind in p.NAMES.items()
        ] + [dict(reason="build-finished", success=True)]

        def test(e, err=""):
            return p.inspect([json.dumps(x) for x in e], err, 0, ids, "hot")

        test(events)
        for e, err in [
            (events, "Blocking waiting for file lock"),
            (events[:-1], ""),
            (events[1:], ""),
        ]:
            with self.assertRaises(ValueError):
                test(e, err)
        events[0]["fresh"] = False
        with self.assertRaises(ValueError):
            test(events)

    def test_resume(self):
        a = self.a
        row = schedule()[2]
        f = a / "trial"
        f.mkdir()
        save(f / "note", row)
        p.seal(f, "a", [row])
        p.audit(f, "a", [row])
        for key, rows in [("b", [row]), ("a", [row, row])]:
            with self.assertRaises(ValueError):
                p.audit(f, key, rows)
        save(f / "note", {})
        with self.assertRaises(ValueError):
            p.audit(f, "a", [row])
        self.assertEqual(len(p.units(1)), 42)
        self.assertEqual(len(p.units(1)[2]), 2)
        with self.assertRaises(ValueError):
            p.marker([], row)
