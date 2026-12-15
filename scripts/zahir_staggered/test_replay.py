import unittest
from replay import verify, verify_trace, validate, union, quantiles


def example():
    row = dict(
        schema=7,
        pid=11,
        i=0,
        n=2,
        warm=True,
        mode="sync",
        mount=False,
        epoch=100,
        t=0,
        diag=True,
        events=1,
        changed=2,
        leaked=0,
        stale_accepted=0,
        writes=[
            dict(
                start=102,
                end=145,
                writer=0,
                cpu=4,
                ok=True,
                trace=dict(
                    commits=1,
                    built=2,
                    calls=2,
                    install=2,
                    notify=1,
                    prev=8,
                    rev=9,
                    g0=3,
                    g1=4,
                    b0=3,
                    b1=5,
                    drops=2,
                    acquired=109,
                    release=124,
                ),
            )
        ],
    )

    def read(r, a, b, rev):
        return dict(
            pid=11,
            reader=r,
            connection=r,
            seq=0,
            plan=100,
            launch=a,
            cpu=4,
            start=a,
            mapped=b - 2,
            end=b,
            lag=a - 100,
            backlog=False,
            sent=True,
            error=False,
            timeout=False,
            overlap=a < 145 and 102 < b,
            rows=2,
            bytes=120,
            cursor=0,
            digest="a" * 64,
            ids=[
                "aleph/search/providers/test-0000",
                "aleph/search/providers/test-0001",
            ],
            v=[rev] * 2,
            trace=dict(
                request=a,
                acquired=a + 1,
                mapped=a + 3,
                sort=a + 4,
                sorted=a + 5,
                rev=rev,
                tree_reads=2,
            ),
            waits=[["entry", a, a], ["row", a + 1, a + 2], ["row", a + 2, a + 3]],
        )

    row.update(
        before=read(9, 10, 25, 8),
        after=read(10, 150, 165, 9),
        reads=[read(r, 126, 140, 9) for r in range(3)],
    )
    return row


class Counterexamples(unittest.TestCase):
    def test_plain_writer_clock(self):
        row = example()
        row["diag"] = False
        writer = row["writes"][0]
        writer.update(cpu=12, trace={})
        for read in [row["before"], *row["reads"], row["after"]]:
            read.update(trace={}, waits=[])
        validate(row)
        for bad in (dict(start=99), dict(cpu=-1)):
            with self.subTest(change=bad), self.assertRaises(ValueError):
                validate(dict(row, writes=[writer | bad]))

    def test_good(self):
        validate(example())

    def test_read(self):
        for key, value in dict(
            pid=55,
            reader=1,
            connection=1,
            plan=98,
            seq=3,
            lag=0,
            backlog=True,
            sent=False,
            error=True,
            timeout=True,
            overlap=False,
            rows=1,
            bytes=1,
            cursor=-1,
            digest="b" * 64,
            ids=["z", "b"],
            v=[8, 9],
            start=140,
            end=120,
            mapped=127,
            trace={},
            waits=[],
        ).items():
            with self.subTest(key=key), self.assertRaises(ValueError):
                row = example()
                row["reads"][0][key] = value
                validate(row)

    def test_bad_trace(self):
        for k, v in dict(
            acquired=144,
            request=102,
            mapped=141,
            sort=120,
            sorted=150,
            rev=8,
            tree_reads=0,
        ).items():
            with self.subTest(key=k), self.assertRaises(ValueError):
                row = example()
                row["reads"][0]["trace"][k] = v
                validate(row)

    def test_write(self):
        for k, v in dict(
            commits=2, calls=3, built=0, install=1, notify=0, rev=10, release=80
        ).items():
            with self.subTest(key=k), self.assertRaises(ValueError):
                row = example()
                row["writes"][0]["trace"][k] = v
                validate(row)

    def test_bad_group(self):
        for k, v in dict(
            events=2, leaked=1, stale_accepted=1, changed=1, reads=[], mode="idle"
        ).items():
            with self.subTest(key=k), self.assertRaises(ValueError):
                row = example()
                row[k] = v
                validate(row)

    def test_union(self):
        self.assertEqual(union(2, 10, [(1, 5), (3, 6), (8, 13), (2, 3)]), 6)
        self.assertEqual(quantiles(range(1, 31)), [15, 29, 30])


def series():
    for i in range(6):
        row = example()
        row["i"] = i
        row["warm"] = i < 5
        for r in [row["before"], *row["reads"], row["after"]]:
            r["seq"] = i
            r["v"] = [x + i for x in r["v"]]
            r["trace"]["rev"] += i
            for k in ("plan", "launch", "start", "mapped", "end"):
                r[k] += 200 * i
            for k in ("request", "acquired", "mapped", "sort", "sorted"):
                r["trace"][k] += 200 * i
            for w in r["waits"]:
                w[1] += 200 * i
                w[2] += 200 * i
        row["epoch"] += 200 * i
        w = row["writes"][0]
        for k in ("prev", "rev"):
            w["trace"][k] += i
        for k in ("start", "end"):
            w[k] += 200 * i
        for k in ("acquired", "release"):
            w["trace"][k] += 200 * i
        yield row


class TestStream(unittest.TestCase):
    def test_ok(self):
        self.assertEqual(len(list(verify(series(), "sync", 1, False, 0))), 6)

    def test_corrupt(self):
        for k in (
            "missing",
            "duplicate",
            "wrong",
            "time",
            "version",
            "bad_mount",
            "wrong_t",
            "mixed_pid",
        ):
            with self.subTest(k=k), self.assertRaises(ValueError):
                rows = list(series())
                if k == "missing":
                    rows.pop()
                if k == "duplicate":
                    rows.append(rows[-1])
                if k == "wrong":
                    rows.reverse()
                if k == "time":
                    rows[4]["before"]["start"] = 5
                if k == "version":
                    rows[3]["before"]["v"] = [2, 2]
                if k == "bad_mount":
                    rows[4]["mount"] = True
                if k == "wrong_t":
                    rows[4]["t"] = 44
                if k == "mixed_pid":
                    rows[2]["pid"] = 99
                list(verify(rows, "sync", 1, False, 0))


class Gaps(unittest.TestCase):
    def test_missing_access(self):
        for case in (
            "early",
            "launch",
            "cpu",
            "nested",
            "same_batch",
            "drops",
            "tokens",
            "generation",
            "request_timeout",
        ):
            with self.subTest(case=case), self.assertRaises(ValueError):
                row = example()
                r = row["reads"][1]
                t = row["writes"][0]["trace"]
                if case == "early":
                    r["waits"] = [x for x in r["waits"] if x[0] == "row"]
                if case == "launch":
                    r["launch"] = 500
                if case == "cpu":
                    r["cpu"] = -1
                if case == "nested":
                    r["waits"][-1] = r["waits"][-2]
                if case == "same_batch":
                    row["before"]["v"] = [8]
                if case == "drops":
                    t["drops"] = 3
                if case == "tokens":
                    t["b1"] = 20
                if case == "generation":
                    t["g1"] = 20
                if case == "request_timeout":
                    r["end"] += 6_000_000_000
                    row["after"]["start"] += 6_000_000_000
                    row["after"]["end"] += 6_000_000_000
                    row["after"]["mapped"] += 6_000_000_000
                validate(row)


class Integrity(unittest.TestCase):
    def test_timing(self):
        self.assertEqual(union(0, 10, [(1, 5), (3, 8)]), 7)
        with self.assertRaises(ValueError):
            list(verify(series(), "sync", 100, False, 0))
        for key in ("rev", "sent", "cursor", "digest"):
            row = example()
            r = row["reads"][1]
            if key == "rev":
                r["trace"]["rev"] = 85
            else:
                r.pop(key)
            with self.assertRaises((ValueError, KeyError)):
                validate(row)

    def test_nested(self):
        row = example()
        row["writes"] = []
        for r in [row["before"], *row["reads"], row["after"]]:
            r["trace"].update(
                consistent=r["start"],
                response=r["mapped"] - 3,
                assemble=r["mapped"],
                lookup=0,
                clone=0,
                wire=1,
                schema=1,
                status=1,
            )
        verify_trace(row)
        row["reads"][0]["trace"]["schema"] = 2
        with self.assertRaises(ValueError):
            verify_trace(row)
