import unittest
from pathlib import Path
from unittest.mock import patch

import session_restart as restart


class LandingTests(unittest.TestCase):
    def open_panel(self, labels):
        actions = []
        overview = {'desktop-ipc', 'Sessions'}

        def observe(helper, pid, evidence, predicate):
            state = {'a-landing': labels, 'a-more': {'更多：仪表盘'}, 'a-overview': overview}[evidence.stem]
            self.assertTrue(predicate(state), state)
            return state

        with patch.object(restart, 'launch_shell', return_value=123), \
             patch.object(restart, 'stop_shell'), patch.object(restart, 'wait_for', observe), \
             patch.object(restart, 'native', lambda *args: actions.append(args[-1])):
            self.assertEqual(restart.open_native_panel(None, None, 'a', None, {}, None,
                                                      Path('.'), {}, ['Sessions']), (123, overview))
        return actions

    def test_reveal_does_not_open_chat_before_delete(self):
        actions = []
        def native(helper, *args):
            actions.append(args)
            return '[]'
        with patch.object(restart, 'native', native), patch.object(restart, 'wait_for'):
            restart.reveal_action(None, 123, Path('.'), 'Delete', restart.TITLE)
        self.assertEqual(actions[1:], [('hover', 123, f'Open chat {restart.TITLE}'),
                                       ('press', 123, f'Delete {restart.TITLE}')])

    def test_localized_actions_preserve_exact_title(self):
        title = restart.TITLE
        self.assertEqual(restart.action_labels([{'labels': [f'打开聊天 {title}', '允许一次']}]),
                         {f'Open chat {title}': f'打开聊天 {title}', 'Allow once': '允许一次'})
        self.assertNotIn(f'Open chat {title}', restart.action_labels([{'labels': [f'打开聊天 {title} 2']}]))

    def test_ready_overview_ignores_unrelated_more_button(self):
        self.assertEqual(self.open_panel({'desktop-ipc', 'Sessions', 'More'}), [])

    def test_specific_switcher_precedes_more(self):
        self.assertEqual(self.open_panel({'聊天工具与页面', '更多'}), ['聊天工具与页面', '更多：仪表盘'])

    def test_compact_switcher(self):
        self.assertEqual(self.open_panel({'更多'}), ['更多', '更多：仪表盘'])
