import unittest
import itertools
import random
from history import judge


def oracle(c):
    answers = set()
    writes = c["operations"]
    reads = c["reads"]
    items = writes + reads
    for perm in itertools.permutations(items):
        if any(
            b["end"] + 2 < a["start"]
            or (a["socket"] == b["socket"] and a["position"] > b["position"])
            or (b["id"], a["id"]) in c["edges"]
            for i, a in enumerate(perm)
            for b in perm[i + 1 :]
        ):
            continue
        state = c["anchor"].copy()
        order = []
        a = {}
        for item in perm:
            if item in writes:
                if item.get("status", "applied") == "applied":
                    order.append(item["id"])
                    state.update(item["delta"])
            elif item["rows"] != state:
                break
            else:
                a[item["id"]] = len(order)
        else:
            answers.add((tuple(order), tuple(sorted(a.items()))))
    return dict(
        verdict=["violation", "unique", "unknown"][min(len(answers), 2)],
        answers=answers,
    )


def case(vals=(1, 2, 3), observed=(1,), writer=False):
    def op(i, s, p):
        return dict(id=i, socket=s, position=p, start=0, end=100, epoch="e")

    return dict(
        anchor={"a": 0, "b": 4},
        epoch="e",
        edges=[],
        resolution=1,
        operations=[
            dict(**op(i, i if writer else 0, i), delta={"a": v})
            for i, v in enumerate(vals, 1)
        ],
        reads=[
            dict(**op(10 + i, 8, i), rows={"a": v, "b": 4}, write=len(vals))
            for i, v in enumerate(observed)
        ],
    )


class History(unittest.TestCase):
    def test_oracle(self):
        r = random.Random(20261215)
        for i in range(150):
            c = case(
                [r.randrange(3) for j in range(i % 3 + 1)],
                [r.randrange(3) for j in range(i // 3 % 3 + 1)],
                i % 2,
            )
            for o in c["operations"] + c["reads"]:
                o.update(start=r.randrange(10), end=r.randrange(6, 18))
                o["end"] = max(o["start"], o["end"])
            result = judge(c)
            expected = oracle(c)
            self.assertEqual(result["verdict"], expected["verdict"])
            self.assertEqual(
                {
                    (tuple(x["commits"]), tuple(map(tuple, x["reads"])))
                    for x in result["alternatives"]
                },
                expected["answers"],
            )

    def test_cross_round(self):
        self.assertEqual(judge(case())["strata"], {-2: 1})
        c = case(observed=(3,))
        c["reads"][0]["write"] = 2
        self.assertEqual(judge(c)["strata"], {1: 1})
        self.assertEqual(judge(case(range(1, 9)))["strata"], {-7: 1})
        self.assertEqual(judge(case((1, 2, 1)))["verdict"], "unknown")
        self.assertEqual(judge(case(writer=True))["verdict"], "unknown")
        self.assertEqual(judge(case(), budget=1)["verdict"], "unknown")
        c = case()
        c["operations"][1]["end"] = 80
        self.assertEqual(judge(c)["verdict"], "unique")
        c["reads"][0]["start"] = 82
        self.assertEqual(judge(c)["verdict"], "unique")
        c["reads"][0]["start"] = 83
        self.assertEqual(judge(c)["verdict"], "violation")

    def test_cycle(self):
        c = case(observed=(2, 1))
        result = judge(c)
        self.assertEqual(result["verdict"], "violation")
        self.assertTrue(result["conflicts"])
        for bad in [
            dict(rows={"a": 1}),
            dict(rows={"a": 1, "b": 6}),
            dict(epoch="old"),
            dict(id=3),
            dict(rows={"a": 4, "b": 4}),
        ]:
            c = case()
            c["reads"][0].update(bad)
            self.assertEqual(judge(c)["verdict"], "violation")
        c = case()
        c["reads"][0]["end"] = 1
        c["operations"][0]["start"] = 4
        self.assertEqual(judge(c)["verdict"], "violation")
        c = case()
        c["operations"][1].update(status="rollback", verified=True)
        self.assertEqual(judge(c)["verdict"], "unique")
        c["operations"][1]["verified"] = False
        self.assertEqual(judge(c)["verdict"], "unknown")
        c = case()
        c["operations"][2]["position"] = 1
        self.assertEqual(judge(c)["verdict"], "violation")
