import unittest

from check_core_regressions import check, required_names


class RegressionGate(unittest.TestCase):
    log = ('running 2 tests\ntest a ... ok\ntest b ... ok\n'
           'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; '
           '0 filtered out; finished in 0.01s\n')

    def test_positive(self):
        check(self.log, {'a', 'b'})

    def test_reject_missing_duplicate_ignored_failed_filtered_or_incomplete(self):
        for log in (
            self.log.replace('test b', 'test c'),
            self.log.replace('running', 'test b ... ok\nrunning'),
            self.log.replace('b ... ok', 'b ... ignored, later'),
            self.log.replace('b ... ok', 'b ... FAILED'),
            self.log.replace('0 filtered', '1 filtered'),
            self.log.replace('result: ok', 'result: FAILED'),
            self.log.split('test result:')[0],
            self.log.replace('2 passed', '1 passed'),
            self.log + 'running 1 test\n',
        ):
            with self.subTest(log=log), self.assertRaises(ValueError):
                check(log, {'a', 'b'})

    def test_outer_results_must_be_complete(self):
        missing = self.log.replace('2 tests', '3 tests').replace('2 passed', '3 passed')
        with self.assertRaises(ValueError):
            check(missing, {'a', 'b'})

    def test_nested_result_cannot_supply_a_missing_outer_pass(self):
        child = ('running 1 test\ntest b ... ok\n\n'
                 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; '
                 '1 filtered out; finished in 0.01s\n\n')
        nested = self.log.replace('test a ... ok', 'test a ... \n' + child + 'ok')
        check(nested, {'a', 'b'})
        with self.assertRaises(ValueError):
            check(nested.replace('test b ... ok\ntest result:', 'test c ... ok\ntest result:'),
                  {'a', 'b'})

    def test_platforms(self):
        for platform, count in [('macOS', 70), ('Linux', 69), ('Windows', 64)]:
            core = required_names('core', platform)
            provider = required_names('provider', platform)
            self.assertEqual(any(n.endswith('::graph_provider_rejects_invalid_response_and_recovers')
                                 for n in core), platform != 'Windows')
            self.assertEqual(len(core), count)
            self.assertEqual(len(provider), 10)
            self.assertLess(provider, core)


if __name__ == '__main__':
    unittest.main()
