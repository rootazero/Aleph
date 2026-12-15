import unittest
from statistics9 import F, HALF, quantile
from support10 import support, metrics


def arm(v=0, c=0, i=1):
    rows = []
    for j in range(1200):
        r = 5 + j // 3
        s = 1 + j % 3
        start = 1000 * r + s * 100
        rows.append(
            dict(
                id=4 * r + s,
                round=r,
                socket=s,
                start=start,
                plan=start,
                end=start + 100,
                k=-(j % 2),
                backlog=j % 2,
                resolution=1,
                write_start=1000 * r,
                write_end=1000 * r + 250,
            )
        )
    return dict(
        reads=rows[::-1], writes=[], vector=v, condition=c, index=i, mode="natural"
    )


class Windows(unittest.TestCase):
    def test_boundaries(self):
        for n, b, ok in [
            (1200, 253, False),
            (1200, 254, True),
            (600, 126, False),
            (600, 127, True),
        ]:
            for x in (b, n - b):
                self.assertEqual(support({-1: n - x, 0: x}, HALF, n == 600), ok)
        self.assertTrue(support({-1: 600, 0: 540, 1: 60}, HALF, False))
        self.assertEqual(quantile([(-1, 2), (0, 8), (1, 99)], HALF, F(99, 100)), 8)

    def test_edges(self):
        a = arm()
        rows = a["reads"][::-1]
        for j, r in enumerate(rows):
            r["write_end"] = r["start"] + (3 if j < 120 else -3 if j < 180 else 2)
            r["plan"] -= 1000000
        m = metrics(a, HALF)["first"]
        self.assertEqual(
            (m["in_flight"], m["after"], m["lag_rate"]), (F(1, 5), F(1, 10), 0)
        )
        self.assertTrue(m["eligible"])
        for j in (0, 120):
            r = rows[j]
            old = r["write_end"]
            r["write_end"] = r["start"] + 2
            self.assertFalse(metrics(a, HALF)["first"]["eligible"])
            r["write_end"] = old
        for r in rows[:300]:
            r["k"] = 0
        self.assertIsNone(metrics(a, HALF)["prefix"]["tails"]["actual"]["adjacent"][99])
