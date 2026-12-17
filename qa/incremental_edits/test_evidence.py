import json
import unittest
from evidence import validate, stats, pairs


def artifact(name, fresh=False):
    return json.dumps(
        dict(
            reason="compiler-artifact",
            package_id=name,
            fresh=fresh,
            target=dict(name=name, kind=["lib"]),
        )
    )


class Evidence(unittest.TestCase):
    def test_fresh(self):
        end = json.dumps(dict(reason="build-finished", success=True))
        fresh = [artifact("caller", True), end]
        expected = {("caller", "caller", "lib")}
        self.assertEqual(validate(fresh, 0, set()), set())
        dirty = [artifact("caller")] * 2 + [end]
        self.assertEqual(validate(dirty, 0, expected), expected)
        for lines, status in [
            (fresh, 0),
            (dirty, 1),
            (dirty[:-1], 0),
            ([artifact("client")] + dirty, 0),
        ]:
            with self.assertRaises(ValueError):
                validate(lines, status, expected)

    def test_stats(self):
        s = stats([1, 2, 3, 4, 5, 6, 20])
        self.assertEqual((s["iqr"], s["median"], s["outliers"]), (3, 4, [20]))
        old = dict(
            target="cli",
            edit="client",
            order="forward",
            index=1,
            version="old",
            seconds=1,
        )
        new = dict(old, version="new", seconds=1.25)
        self.assertEqual(pairs([new, old]), [0.25])
        for rows in ([old, old], [old, dict(new, index=2)]):
            with self.assertRaises(ValueError):
                pairs(rows)
