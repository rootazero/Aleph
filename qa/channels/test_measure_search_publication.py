import unittest

from measure_search_publication import publication_window


class PublicationWindow(unittest.TestCase):
    def test_patch_overlap_alone_is_insufficient(self):
        reads = [(0, 2, 4), (3, 5, 4), (6, 9, 6)]
        self.assertEqual(publication_window(1, 10, 4, 6, reads), (3, 9, []))

    def test_old_and_new_calls_can_each_span_publication(self):
        reads = [(3, 12, 4), (0, 9, 6), (4, 10, 6)]
        self.assertEqual(publication_window(1, 10, 4, 6, reads), (3, 9, [0, 1]))

    def test_reject_inconsistent_evidence(self):
        for new, reads in [
            (4, [(0, 3, 4)]),
            (6, [(0, 3, 5)]),
            (6, [(3, 4, 4), (0, 3, 6)]),
            (6, [(3, 3, 4)]),
        ]:
            with self.subTest(new=new, reads=reads), self.assertRaises(ValueError):
                publication_window(1, 10, 4, new, reads)
