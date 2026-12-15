import unittest
import tempfile
from pathlib import Path
from unittest.mock import patch
from campaign10 import advance, retry
from campaign import environment


class Campaign(unittest.TestCase):
    @patch("campaign10.claim")
    @patch("campaign10.admission", return_value={"reasons": []})
    def test_priority_replaces_both_arms(self, admission, claim):
        from campaign10 import execute

        reg = dict(boot="boot", start=0, home="tmp", server="a")
        state = dict(
            reg=reg,
            periods={0: 1, 128: 1},
            freeze=dict(winner=0),
            held=[],
            registration="test",
        )

        def clock(path):
            t = int(path.stem.split("-")[1]) * 3 + 1
            return [
                dict(ts=t, nice=0, pressure=1, swap=0, compile=[]) for t in (t, t + 2)
            ]

        def sample(path, spec):
            return dict(
                **spec,
                identity=dict(boot="boot", start=clock(path)[0]["ts"] + 1),
                service_incidents=["priority"] if path.name == "arm-00" else [],
            )

        with patch("campaign10.load", clock), patch("campaign10.analyze", sample):
            decision, _ = execute(Path("aa"), None, state, False)
        self.assertEqual(len(decision["arms"]), 22)
        self.assertEqual([a["attempt"] for a in state["pairs"][0][0]], [1, 1])
        self.assertEqual([a["label"] for a in decision["arms"][:4]], ["A1", "A2"] * 2)

    @patch("campaign10.capture")
    def test_no_preview(self, launcher):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        lab = Path(tmp.name).resolve()
        unfrozen = lab / "a"
        failed = lab / "b"
        failed.mkdir()
        with self.assertRaises(ValueError):
            advance(unfrozen, "holdout", lab)
        with self.assertRaises(ValueError):
            advance(failed, "aa", lab)
        launcher.assert_not_called()
        self.assertTrue(retry(1, {"swap"}, True))
        self.assertFalse(retry(2, {"swap"}, True))
        self.assertFalse(retry(0, {"swap"}, False))
        for cause in ("timeout", "slow", "binary", "missing", "support"):
            self.assertFalse(retry(0, {cause}, True))
        x = dict(pressure=1, swap=0, ts=1, nice=0, compile=["cargo --version"])
        self.assertEqual(environment([x, dict(x, ts=2)]), [])
        self.assertRaises(ValueError, environment, [x, dict(x, ts=2, pressure=None)])
