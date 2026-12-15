import unittest
import tempfile
from pathlib import Path
from unittest.mock import patch
from campaign10 import advance, retry
from campaign import environment


class Campaign(unittest.TestCase):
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
