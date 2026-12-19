"""Regression tests for the collaboration acceptance checks."""
import unittest

import collaboration as qa


class CollaborationChecks(unittest.TestCase):
    def test_matching_role_does_not_hide_tool_failure(self):
        for statuses in ([], ['failed'], ['succeeded', 'failed'], ['succeeded']):
            with self.subTest(statuses=statuses):
                case = dict(expected='verify', agent_type=['verify'], actual=['verify'], status=statuses)
                qa.score_role(case)
                self.assertTrue(case['role_correct'])
                self.assertEqual(case['execution_succeeded'], statuses == ['succeeded'])
                if statuses != ['succeeded']:
                    with self.assertRaises(AssertionError):
                        qa.check_roles([case])

    def test_same_goal_and_step_count_use_returned_evidence(self):
        for result, action in [('4,6', 'add'), ('4,4', 'summarize')]:
            state = dict(goal='Compare the two measurements', version=3, executors=['researcher', 'verify'],
                         tasks=[dict(step='sample', status='completed', result=result)])
            change = qa.propose(state)['changes'][0]
            self.assertEqual(change['action'], action)
            if action == 'add':
                self.assertEqual(change['step'], 'crosscheck')

    def test_notices_require_publication_and_one_delivery_per_run_version(self):
        notices = [('a', 1, 'started', 1), ('b', 1, 'started', 1)]
        deliveries = [('a', 1), ('b', 1)]
        qa.check_notices(notices, deliveries)
        for rows, history in [
            (notices + notices[:1], deliveries),
            (notices[:1] + [('b', 1, 'started', 0)], deliveries),
            (notices, deliveries + [('a', 1)]),
            (notices, deliveries[:1]),
            (notices, [('a', 1), ('b', 2)]),
        ]:
            with self.subTest(rows=rows, history=history), self.assertRaises(AssertionError):
                qa.check_notices(rows, history)
