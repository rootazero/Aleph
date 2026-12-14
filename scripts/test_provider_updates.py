import copy
import hashlib
import unittest

import provider_replay
from provider_replay import validate


def sample():
    digest = hashlib.sha256(b"fixture").hexdigest()
    batch = dict(v=[4, 4], rows=2, cursor=0, digest=digest, bytes=1200)
    read = dict(
        batch,
        pid=9,
        reader=0,
        seq=0,
        start=1,
        end=8,
        overlap=True,
        error=None,
        timeout=False,
        trace={},
    )
    return dict(
        schema=1,
        pid=9,
        n=2,
        mode="noop",
        i=0,
        before=dict(
            batch,
            pid=9,
            seq=0,
            reader=9,
            start=-2,
            mapped=-1,
            end=0,
            error=False,
            timeout=False,
        ),
        after=dict(
            batch,
            pid=9,
            seq=0,
            reader=10,
            start=9,
            mapped=10,
            end=11,
            error=False,
            timeout=False,
        ),
        reads=[read, dict(read, reader=1), dict(read, reader=2)],
        writes=[
            dict(
                start=2,
                end=7,
                ok=True,
                trace=dict(
                    request=2,
                    acquired=3,
                    tree_request=3,
                    tree_acquired=4,
                    bound=5,
                    release=6,
                    calls=0,
                    built=0,
                    commits=0,
                    notify=0,
                    gen=0,
                    tokens=0,
                    install=0,
                    drops=0,
                    remove=0,
                    failed=0,
                    retained=2,
                    rev=4,
                    prev=4,
                ),
            )
        ],
        stale_accepted=0,
        leaked=0,
        changed=0,
        events=0,
    )


class Controls(unittest.TestCase):
    def test_bad_events(self):
        import provider_replay

        provider_replay.validate(sample(), True)
        for field, value in [
            ("pid", 10),
            ("seq", 1),
            ("reader", 2),
            ("start", 9),
            ("overlap", False),
            ("cursor", 7),
            ("digest", "0" * 64),
            ("rows", 1),
            ("bytes", 0),
            ("v", [3, 3]),
            ("v", [4, 5]),
            ("timeout", True),
            ("error", "oops"),
        ]:
            row = sample()
            row["reads"][0][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                provider_replay.validate(row, True)
        for field in ["calls", "built", "commits", "notify", "drops", "tokens"]:
            row = sample()
            row["writes"][0]["trace"][field] = 2
            with self.subTest(field=field), self.assertRaises(ValueError):
                provider_replay.validate(row, True)
        for field in ["leaked", "stale_accepted", "events", "changed"]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                provider_replay.validate(dict(sample(), **{field: 1}), True)
        row = sample()
        row["reads"].pop()
        with self.assertRaises(ValueError):
            provider_replay.validate(row, True)
        with self.assertRaises(ValueError):
            provider_replay.sequence([sample()] * 35, 2, "noop")
        with self.assertRaises(ValueError):
            provider_replay.sequence([sample()], 2, "noop")

    def test_hidden_extra_build_or_commit(self):
        import provider_replay

        for key in ["calls", "built", "commits"]:
            row = sample()
            row["writes"][0]["trace"][key] = 1
            with self.assertRaises(ValueError):
                provider_replay.validate(row, True)

    def test_intersection(self):
        import provider_replay

        self.assertEqual(provider_replay.cost(10, 90, 20, 60, 30, 70), (80, 40, 50))
        with self.assertRaises(ValueError):
            provider_replay.cost(10, 90, 20, 99, 30, 70)


class ReviewControls(unittest.TestCase):
    def test_plain_process_rejects_phantom_build(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory

        row = sample()
        row.update(diag=False, reverse=False, warm=True, mount=False, n=1)
        for r in [row["before"], row["after"], *row["reads"]]:
            r.update(trace={}, rows=1, v=[4])
        for r in row["reads"]:
            r["mapped"] = 7
        row["writes"][0].update(trace={"built": 1}, writer=0)
        with TemporaryDirectory() as tmp:
            log = Path(tmp) / "bad.log"
            log.write_text("R6 " + json.dumps(row) + "\n")
            with self.assertRaisesRegex(ValueError, "plain trace"):
                provider_replay.replay(log)

    def test_no_read_regression_before_encoding(self):
        row = sample()
        row.update(mode="all", events=1, changed=2)
        row["writes"][0]["trace"] = {}
        row["after"]["v"] = [5, 5]
        for r in row["reads"]:
            r["mapped"] = 7
        row["reads"][0].update(mapped=4, v=[5, 5])
        provider_replay.validate(row, False)
        row["reads"][1]["start"] = 5
        with self.assertRaisesRegex(ValueError, "publication order"):
            provider_replay.validate(row, False)

    def test_incomplete_factory(self):
        with self.assertRaisesRegex(ValueError, "factory_ns"):
            provider_replay.require_stages({}, True, True)


class Protocol(unittest.TestCase):
    def test_strict(self):
        row = sample()
        row.update(n=2, diag=True, reverse=False, warm=True, mount=False)
        for r in row["reads"]:
            r.update(
                mapped=7,
                waits=[["entry", 2, 2]],
                trace=dict(
                    tree_reads=2,
                    tree_read_ns=1,
                    request=2,
                    acquired=2,
                    mapped=4,
                    sort=5,
                    sorted=6,
                    rev=4,
                ),
            )
        row["writes"][0].update(writer=0)
        row["writes"][0]["trace"].update(
            retained=11,
            input_rows=2,
            handle_request=2,
            handle_acquired=2,
            prepare=2,
            capture=2,
            captured=2,
            compared=2,
            delta=2,
            checked=3,
            tree_done=5,
            callback=5,
            published=5,
            released=6,
            notified=6,
        )
        validate = provider_replay.strict
        validate(row, (2, "noop", 0), False)
        with self.assertRaisesRegex(ValueError, "mount waits"):
            validate(dict(row, mount=True), (2, "noop", 0), False)
        bad = copy.deepcopy(row)
        del bad["writes"][0]["trace"]["capture"]
        with self.assertRaisesRegex(ValueError, "capture"):
            validate(bad, (2, "noop", 0), False)
        for kind, field, value in [
            ("reads", "waits", []),
            ("reads", "waits", [["entry", 2, 4]]),
            ("reads", "mapped", 9),
            ("reads", "mapped", 5),
            ("trace", "tree_reads", 3),
            ("trace", "tree_read_ns", 9),
            ("trace", "request", None),
            ("writes", "retained", 10),
            ("writes", "registry", 1),
            ("writes", "input_rows", 1),
            ("writes", "failed", 1),
            ("writes", "commit", 5),
            ("row", "reverse", True),
        ]:
            bad = copy.deepcopy(row)
            obj = {
                "row": bad,
                "reads": bad["reads"][0],
                "trace": bad["reads"][0]["trace"],
                "writes": bad["writes"][0]["trace"],
            }[kind]
            if value is None:
                obj.pop(field)
            else:
                obj[field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate(bad, (2, "noop", 0), False)
        with self.assertRaises(ValueError):
            validate(row, (2, "single", 0), False)


class Analysis(unittest.TestCase):
    def test_rank(self):
        from measure_provider_updates import pct

        self.assertEqual(pct(list(range(1, 31))), [15, 29, 30])

    def test_reorder(self):
        from measure_provider_updates import adjusted, pct

        data = [
            adjusted(0, d, 2, 2 + w, [(4, 20)])
            for d, w in [(100, 90), (90, 4), (88, 2)]
        ]
        self.assertEqual(pct([x[1] for x in data]), [86, 86, 86])
        self.assertEqual(pct([x[2] for x in data]), [88, 88, 88])

    def test_wrong_replay(self):
        row = sample()
        row["writes"][0]["trace"]["reuse"] = 2
        with self.assertRaisesRegex(ValueError, "reuse"):
            validate(row, True)

    def test_pairs(self):
        from measure_provider_updates import paired

        self.assertEqual(paired([3, 2, 3], [1, 2, 4])["wtl"], [1, 1, 1])
        self.assertFalse(paired([3, 2], [2, 1])["separate"])
        with self.assertRaises(ValueError):
            paired([3], [1, 2])

    def test_no_double_credit(self):
        from measure_provider_updates import adjusted

        self.assertEqual(adjusted(2, 100, 7, 80, [(0, 18), (30, 50)]), (98, 25, 67))
        with self.assertRaises(ValueError):
            adjusted(2, 100, 7, 80, [(0, 18), (17, 50)])


class Tables(unittest.TestCase):
    def test_independent(self):
        from measure_provider_updates import groups

        meta = {}
        for mount in ["default", "extra"]:
            for i in range(5):
                for label in [f"aa-{i}a", f"aa-{i}b", f"diag-{i}"]:
                    meta[f"t-{mount}-{label}"] = dict(
                        pid=len(meta) + 1, reverse=bool(i % 2) ^ label.endswith("b")
                    )
        groups("t", meta)
        with self.assertRaises(ValueError):
            groups("t", dict(list(meta.items())[1:]))
        for k in ["pid", "reverse"]:
            with self.subTest(k=k), self.assertRaises(ValueError):
                groups(
                    "t",
                    dict(
                        meta,
                        **{
                            "t-default-diag-0": dict(meta["t-default-diag-0"], **{k: 1})
                        },
                    ),
                )

    def test_half(self):
        from measure_provider_updates import halves

        self.assertEqual(halves([1, 10, 20], [1, 5, 10]), [True, True])
        self.assertEqual(halves([1, 10, 20], [1, 6, 11]), [False, False])


class Intervals(unittest.TestCase):
    def test_protect_output(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory

        from measure_provider_updates import produce

        with TemporaryDirectory() as tmp, self.assertRaises(FileExistsError):
            produce(Path(tmp), "series", Path(tmp))

    def test_early_wait(self):
        from measure_provider_updates import costs

        self.assertEqual(
            costs(0, 100, [(1, 31), (60, 63)], [(5, 30), (62, 72)]), (100, 67, 74)
        )
        for waits in [[(4, 20), (12, 15)], [(6, 5), (10, 11)], [(0, 101)], []]:
            with self.subTest(waits=waits), self.assertRaises(ValueError):
                costs(0, 100, waits, [(2, 9)])

    def test_bad_process(self):
        frames = [dict(sample(), i=i) for i in range(35)]
        provider_replay.sequence(frames, 2, "noop")
        frames[21]["pid"] = 7
        with self.assertRaises(ValueError):
            provider_replay.sequence(frames, 2, "noop")
