"""Reject broken counters and stale replies before comparing durations."""

import unittest

from measure_lease_identity import check_row


class LeaseReceipts(unittest.TestCase):
    def test_missing_duplicate_or_misdirected_calls_invalidate_the_pair(self):
        for phase, row in [('stable', '4 0 A 0 0'), ('stable', '9 0 B 0 1'),
                           ('rotate', '9 4 B 1 1'), ('rotate', '9 4 denied 0 0'),
                           ('rotate', '9 0 B 0 1'), ('denied', '9 0 denied 0 1')]:
            with self.subTest(row=row), self.assertRaises(ValueError):
                check_row('head', phase, 0, row)

    def test_post_publication_latency_excludes_publication(self):
        for index, result in enumerate(('B 0 1', 'A 1 0')):
            row = check_row('head', 'rotate', index, f'9 4 {result}')
            self.assertEqual((row['elapsed_ns'], row['publish_ns'], row['total_ns']), (9, 4, 13))
            self.assertEqual(check_row('base', 'rotate', index, '9 4 denied 0 0')['outcome'], 'denied')


if __name__ == '__main__':
    unittest.main()
