"""Negative controls for the live context evidence validator."""

import unittest

from context_layers_dual import (
    Observation,
    Script,
    approve_off,
    distribution,
    validate_tools,
    validate_trace,
)


def sample():
    def event(phase, version=None, continued=False):
        return {
            'session_key': 's',
            'run_id': 'r',
            'request_id': 'req',
            'phase': phase,
            'version': version,
            'continued': continued,
            'estimated': True,
            'reason': None,
            'saved_tokens': 10 if version else None,
            'before_tokens': 14 if version else None,
            'after_tokens': 4 if version else None,
        }

    def events():
        return [event('queued'), event('running'), event('committed', 3), event('committed', 3, True)]

    receipt = dict(event('committed', 3), run_id=None, before_tokens=None, after_tokens=None)
    return {
        'session_key': 's',
        'ipc_run': 'r',
        'web_observed_run': 'r',
        'ipc': events(),
        'web': events(),
        'reconnect': receipt,
        'restart': receipt.copy(),
        'other_session_progress': None,
        'side_effects': 1,
        'post_shutdown_ipc': True,
        'post_restart_ipc': True,
        'off_summary_calls': 0,
        'off_reason': 'disabled',
        'summary_calls': 1,
        'original_bytes': '雪🙂'.encode(),
        'recovered_bytes': '雪🙂'.encode(),
    }


class ContextLayersDual(unittest.TestCase):
    def test_complete_trace(self):
        validate_trace(sample())

    def test_broken_observations(self):
        for field, value in [
            ('ipc_run', 'wrong'),
            ('web_observed_run', None),
            ('side_effects', 0),
            ('side_effects', 2),
            ('post_shutdown_ipc', False),
            ('post_restart_ipc', False),
            ('off_summary_calls', 1),
            ('off_reason', 'failed'),
            ('summary_calls', 0),
            ('recovered_bytes', b'changed'),
            ('other_session_progress', {}),
            ('web', []),
            ('ipc', []),
            ('restart', None),
            ('reconnect', None),
        ]:
            with self.subTest(field=field, value=value), self.assertRaises(AssertionError):
                validate_trace(dict(sample(), **{field: value}))

    def test_terminal_regression_and_duplicates(self):
        for channel in ('ipc', 'web'):
            for index in range(4):
                trace = sample()
                trace[channel].append(trace[channel][index])
                with self.subTest(channel=channel, index=index), self.assertRaises(AssertionError):
                    validate_trace(trace)

    def test_wrong_progress(self):
        for channel in ('ipc', 'web', 'reconnect', 'restart'):
            for change in [
                {'version': 2},
                {'session_key': 'foreign'},
                {'run_id': 'wrong'},
                {'request_id': 'other'},
                {'phase': 'failed'},
                {'summary': 'private'},
            ]:
                trace = sample()
                row = trace[channel]
                (row[2] if isinstance(row, list) else row).update(change)
                with self.subTest(channel=channel, change=change), self.assertRaises(AssertionError):
                    validate_trace(trace)

    def test_missing_continuation(self):
        trace = sample()
        for channel in ('ipc', 'web'):
            trace[channel].pop()
        with self.assertRaises(AssertionError):
            validate_trace(trace)

    def test_same_bad_sequence_on_both_channels(self):
        for change in [
            {'phase': 'running'},
            {'reason': 'disabled'},
            {'before_tokens': 11},
            {'estimated': False},
            {'request_id': 'wrong'},
            {'session_key': 'foreign'},
        ]:
            trace = sample()
            for channel in ('ipc', 'web'):
                for event in trace[channel][2:]:
                    event.update(change)
            with self.subTest(change=change), self.assertRaises(AssertionError):
                validate_trace(trace)

    def test_event_envelopes_and_run_identity(self):
        event = {'kind': 'context_progress', 'progress': sample()['ipc'][0]}
        data = {'run_id': 'r', 'event': event}
        observation = Observation()
        observation.observe({'method': 'stream.agent_trace', 'params': data})
        observation.observe({'method': 'event', 'params': {'topic': 'stream.agent_trace', 'data': data}})
        self.assertEqual(observation.progress, [event['progress']] * 2)
        with self.assertRaises(AssertionError):
            observation.observe({'method': 'stream.agent_trace', 'params': dict(data, run_id='other')})

    def test_window_envelopes_and_final_provider_projection(self):
        script = Script(False)
        script.phase = 'window'
        script.local.main = True
        self.assertEqual(script.response_mode({'messages': []}), 'overflow')
        self.assertIsNone(script.response_mode({'messages': ['History omitted: original rows 3–9. Request authorized pages with session_decompress.']}))
        self.assertEqual(script.windows, [[], [[3, 9]]])
        row = dict(sample()['ipc'][0], phase='window', omitted=script.windows[1], estimated=False)
        observation = Observation()
        data = {'run_id': 'r', 'event': {'kind': 'context_progress', 'progress': row}}
        observation.observe({'method': 'stream.agent_trace', 'params': data})
        observation.observe({'method': 'event', 'params': {'topic': 'stream.agent_trace', 'data': data}})
        self.assertEqual(observation.progress, [row, row])
        for fields in [{'body': 'private'}, {'omitted': [[3, 'private']]}, {'omitted': [[8, 7]]}, {'phase': 'committed'}]:
            data['event']['progress'] = dict(row, **fields)
            with self.assertRaises(AssertionError):
                observation.observe({'method': 'stream.agent_trace', 'params': data})
        script.phase, script.step = 'compact', 3
        self.assertEqual(script.response_mode({'stream': True}), 'no_usage')

    def test_replay_after_restart(self):
        calls = [
            ('r', 'qa_write', 'file_write'),
            ('r', 'qa_status', 'context_status'),
            ('r', 'qa_compact', 'session_compact'),
            ('r', 'qa_read', 'file_read'),
        ]
        desktop = [
            ('a', 'qa_locate', 'Tool'),
            *calls,
            ('b', 'qa_restore', 'Tool'),
            ('c', 'qa_disable', 'Tool'),
            ('c', 'qa_disabled_fold', 'Tool'),
        ]
        trace = {
            'ipc_run': 'r',
            'runs': {'tail': 'a', 'recover': 'b', 'off': 'c'},
            'web_tool_starts': calls,
            'tool_starts': desktop,
        }
        self.assertEqual(validate_tools(trace, False), 1)
        for replay in [('b', 'qa_write', 'Write'), ('b', 'unexpected', 'Write'), calls[2]]:
            with self.subTest(replay=replay), self.assertRaises(AssertionError):
                validate_tools(dict(trace, tool_starts=desktop + [replay]), False)

    def test_off_approval_is_narrow(self):
        resolved = []
        row = {
            'id': 'one',
            'session_key': 's',
            'tool_call_id': 'qa_disable',
            'command': 'context_plugin: action=set_mode mode=off',
        }

        def rpc(method, params):
            if method == 'exec.approvals.pending':
                return {'pending': [{'record': row}]}
            self.assertEqual(method, 'exec.approval.resolve')
            resolved.append(params)
            return {'ok': True}

        self.assertFalse(approve_off(rpc, 'foreign'))
        self.assertTrue(approve_off(rpc, 's'))
        row['command'] += ' plugin_id=another'
        with self.assertRaises(AssertionError):
            approve_off(rpc, 's')
        self.assertEqual(resolved, [{'id': 'one', 'decision': 'allow-once'}])

    def test_search_selects_user_event_not_first_range(self):
        script = Script(False)
        script.phase, script.step = 'tail', 1
        script.next_tool(
            [
                {
                    'content': [
                        {
                            'tool_use_id': 'qa_locate',
                            'content': ('{"results":[{"hits":[{"source":"tool_call:20"},{"source":"user:7"}]}]}'),
                        }
                    ]
                }
            ]
        )
        script.phase, script.step = 'compact', 2
        _, _, args = script.next_tool(
            [
                {
                    'content': [
                        {'tool_use_id': 'qa_status', 'content': ('{"ranges":[[2,2],[7,7]],"revision":"21.rev"}')}
                    ]
                }
            ]
        )
        self.assertEqual(args, {'ranges': [[7, 7]], 'revision': '21.rev'})

    def test_actual_sample_counts(self):
        self.assertEqual(distribution([17]), {'n': 1, 'p50_ms': 17, 'p95_ms': 17})
        self.assertEqual(distribution([32, 7, 22]), {'n': 3, 'p50_ms': 22, 'p95_ms': 32})
