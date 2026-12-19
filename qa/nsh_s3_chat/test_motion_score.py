import unittest

from motion_score import assess, resources, summarize


class MotionTest(unittest.TestCase):
    def test_missing_frame(self):
        samples = [{'ms': 0, 'phase': 'moving'}, {'ms': 32, 'phase': 'moving'}]
        self.assertEqual(summarize(samples, 16)['missed'], 1)
        samples[1]['phase'] = 'idle'
        self.assertEqual(summarize(samples, 16)['missed'], 0)

    def test_stationary_samples_within_motion_and_capture_gaps(self):
        samples = [dict(ms=i * 16, dy=d) for i, d in enumerate([1, 0, 0, 1])]
        self.assertEqual(summarize(samples, 16)['intervals'], 3)
        samples[2].update(dropped=True, dy=None)
        result = summarize(samples, 16)
        self.assertEqual((result['capture_gaps'], result['excluded_intervals']), (1, 2))
        self.assertEqual(result['missed'], 0)

    def test_unknown_is_not_motion(self):
        samples = [{'ms': 0, 'dy': 5}, {'ms': 80, 'dy': None}, {'ms': 96, 'dy': -2}]
        result = summarize(samples, 16)
        self.assertEqual(result['down'], 1)
        self.assertFalse(result['intervals'])

    def test_wrong_digest(self):
        for digests in (['a', 'b'], ['a', None], []):
            with self.assertRaises(ValueError):
                assess([1, 2], [[3] * 5, [4] * 5], digests, 0)

    def test_repeat_regression(self):
        def compare(a, b):
            return assess([1, -2], [[a] * 5, [b] * 5], ['abc'] * 2, 0)
        self.assertEqual(compare(3, 1), 'uncertain')
        self.assertEqual(compare(3, 4), 'regressed')
        self.assertEqual(compare(-3, -4), 'improved')
        self.assertEqual(compare(2, -1), 'within_noise')

    def test_incomplete(self):
        with self.assertRaises(ValueError):
            assess([0], [[0], [0]], ['abc'], 0)

    def test_restart_needs_matching_core_event(self):
        rows = [dict(ms=i * 100, role='core', cpu_ns=(i % 2) * 50000000,
                     rss_bytes=100 - i, pid=i // 2 + 1) for i in range(4)]
        with self.assertRaises(ValueError):
            resources(rows)
        result = resources(rows, [2])['core']
        self.assertEqual(result['cpu_ms'], 100)
        self.assertEqual(result['peak_bytes'], 100)
        self.assertEqual(result['end_bytes'], 97)

    def test_process_cost(self):
        rows = [{'ms': i * 100, 'role': 'shell', 'cpu_ns': i * 50000000, 'rss_bytes': 100 - i} for i in range(4)]
        self.assertEqual(resources(rows)['shell']['cpu_percent'], 50)
        self.assertEqual(resources(rows)['shell']['peak_bytes'], 100)
        self.assertEqual(resources(rows)['shell']['end_bytes'], 97)
