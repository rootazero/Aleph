import unittest
import report


class Analysis(unittest.TestCase):
    def test_repeat(self):
        rows = report.recheck()
        self.assertEqual(len(rows), 28)
        self.assertEqual({r["index"] for r in rows}, set(range(9, 16)))
        self.assertEqual({r["edit"] for r in rows}, {"nsh"})
        self.assertEqual([r["version"] for r in rows[14:16]], ["new", "old"])

    def test_scope(self):
        self.assertEqual(
            report.rpc_diff(),
            "3a3549320684685c46486bedca3ded1e9063039de7d4a758411a53091bf205f0",
        )
