import json
import unittest
from types import SimpleNamespace
from unittest.mock import patch

import run


class WorkspaceTests(unittest.TestCase):
    @patch.object(run.time, 'sleep')
    @patch.object(run.subprocess, 'run')
    @patch.object(run.subprocess, 'check_output')
    def test_open_once_after_tail_stops_streaming(self, tree, command, sleep):
        for button, retry in [('Open workspace', 'Retry last prompt'), ('展开工作区', '重试上一条提示')]:
            command.reset_mock()
            tree.reset_mock()
            tree.side_effect = [json.dumps([{'labels': labels}]) for labels in
                                ([button, 'S3 Finish'], [button, 'S3 Finish', retry])]
            run.open_completed_workspace(SimpleNamespace(session_ax='ax'), 42)
            self.assertEqual(tree.call_count, 2)
            command.assert_called_once_with(['ax', 'press', '42', button], check=True, timeout=10)
