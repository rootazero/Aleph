from unittest import TestCase
from compare import environment, ensure_distinct, T


class CaptureTests(TestCase):
    def test_noise_control_parameters(self):
        valid = dict(
            R6_MOUNT="extra", R7_MODE="stagger", R7_COUNT="100", R7_T=str(T["extra"])
        )
        environment(valid, "extra", "stagger", 100)
        for key, value in [
            ("R6_MOUNT", "default"),
            ("R7_MODE", "sync"),
            ("R7_COUNT", "99"),
            ("R7_T", "0"),
        ]:
            with self.assertRaises(ValueError):
                environment(dict(valid, **{key: value}), "extra", "stagger", 100)

    def test_reused_across_blocks(self):
        seen = set()
        ensure_distinct(seen, [{"pid": 191}, {"pid": 192}])
        with self.assertRaises(ValueError):
            ensure_distinct(seen, [{"pid": 191}])
        with self.assertRaises(ValueError):
            ensure_distinct(seen, [{"pid": 12}, {"pid": 12}])
