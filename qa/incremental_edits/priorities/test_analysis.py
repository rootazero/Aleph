import unittest

if __package__:
    from .analyze import legacy, summarize
else:
    from analyze import legacy, summarize


class Analysis(unittest.TestCase):
    def test_legacy(self):
        old = legacy()
        self.assertTrue(old["match"])
        self.assertEqual(len(old["both"]), 5)
        self.assertEqual(len(old["autostart"]), 4)
        self.assertEqual(
            [len(old[k]) for k in ("dispatch_only_src", "authority_only_src")], [0, 1]
        )
        self.assertEqual(len(old["literal"]), 1)

    def test_windows(self):
        rows = [
            dict(
                id=str(n),
                scope="package",
                files=[dict(candidate="file")] + [{}] * (n - 1),
            )
            for n in (1, 19, 20)
        ]
        s = summarize(rows)
        self.assertEqual(s["windows"]["200"]["count"], 3)
        self.assertEqual(s["windows"]["50"]["without_bulk"][0]["total"], 2)
        self.assertIsNone(s["top"][0]["seconds"])
        self.assertEqual(s["shortlist"], [])
        self.assertEqual(summarize([])["top"], [])
