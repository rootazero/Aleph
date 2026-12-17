import unittest

from mode_round2.workspace import verify_outputs


class WorkspaceTests(unittest.TestCase):
    listing = "a: test\nb: test\n\n2 tests, 0 benchmarks\n"
    skipped = "b: test\n\n1 test, 0 benchmarks\n"
    output = (
        "running 2 tests\ntest a - should panic ... ok\ntest b ... ignored, offline\n"
        "test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
    )

    def test_empty_and_multiple_doc_targets(self):
        empty = "0 tests, 0 benchmarks\n"
        zero = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
        verify_outputs(empty + self.listing, empty + self.skipped, zero + self.output)

    def test_merged_rustdoc_timing_between_targets(self):
        timing = "all doctests ran in 0.17s; merged doctests compilation took 0.16s\n"
        lines = (self.listing, self.skipped, self.output)
        verify_outputs(*(s + timing + s + timing for s in lines))
        with self.assertRaises(ValueError):
            verify_outputs(self.listing, self.skipped, self.output + timing + "error\n")

    def test_success_cannot_hide_incomplete_execution(self):
        for bad in (
            self.output.replace("test a", "test b"),
            self.output.replace("test b", "test c"),
            self.output.replace("ignored, offline", "ok"),
            self.output.split("test b")[0],
            "",
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                verify_outputs(self.listing, self.skipped, bad)
        with self.assertRaises(ValueError):
            verify_outputs(self.listing, self.skipped.replace("b:", "a:"), self.output)
