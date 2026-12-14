import json
from pathlib import Path
import tempfile
import unittest

import dual


def prompt(marker, *results, system='Usage mode: code'):
    return {'model': 'qa', 'stream': True, 'system': system,
            'tools': [{'name': name} for name in ('file_write', 'bash', 'project_manage')],
            'messages': [{'role': 'user', 'content': marker},
                         {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': key,
                                                      'content': '{"success":true}'} for key in results]}]}


def steps(response):
    data = [json.loads(line[6:]) for line in response.decode().splitlines() if line.startswith('data: ')]
    return [frame['content_block'] for frame in data if frame['type'] == 'content_block_start']


class DualTests(unittest.TestCase):
    def test_directory_notice_recognizes_topic_events_for_both_audiences(self):
        payload = {'session_key': 'test', 'revision': 2}
        frame = {'method': 'event', 'params': {'topic': 'sessions.directory.changed', 'data': payload}}
        self.assertEqual(dual.directory_notice(frame), payload)
        self.assertIsNone(dual.directory_notice({'method': 'event', 'params': {'topic': 'other'}}))

    def test_terminal_failure_without_reply_must_match_the_requested_run(self):
        history = {'messages': [{'role': 'user'}],
                   'outcome': {'kind': 'failed', 'result': {'run_id': 'denied'}}}
        self.assertTrue(dual.finished_run(history, 'denied'))
        self.assertFalse(dual.finished_run(history, 'other'))
        self.assertFalse(dual.finished_run(dict(history, active_run='denied'), 'denied'))

    def test_script_requires_both_real_tool_results_before_reply(self):
        turn = dual.Turn('tool', write=True)
        first, = steps(turn.reply(prompt(turn.marker)))
        self.assertEqual(first['name'], 'file_write')
        second, = steps(turn.reply(prompt(turn.marker, first['id'])))
        self.assertEqual(second['name'], 'bash')
        final, = steps(turn.reply(prompt(turn.marker, first['id'], second['id'])))
        self.assertEqual(final['type'], 'text')
        self.assertTrue(turn.done)

    def test_bad_initial_prompt_cannot_be_hidden_by_a_correct_followup(self):
        a = ('QA-LAYER-ROOT', 'QA-LAYER-A')
        b = ('QA-LAYER-B',)
        for label, expected, stale in [('ipc', a, b), ('web', b, a), ('restored', b, b + a)]:
            with self.subTest(label=label):
                turn = dual.Turn(label, write=True, expected_layers=expected)
                with self.assertRaises(AssertionError):
                    turn.reply(prompt(turn.marker, system=' '.join(stale)))
                self.assertEqual(turn.sent, [])
                first, = steps(turn.reply(prompt(turn.marker, system=' '.join(expected))))
                self.assertEqual(first['name'], 'file_write')

    def test_switch_batch_withholds_work_until_a_fresh_prompt(self):
        turn = dual.Turn('continuation', write=True, target=Path('/tmp/b'))
        switch, sibling = steps(turn.reply(prompt(turn.marker, system='QA-LAYER-ROOT QA-LAYER-A')))
        self.assertEqual([switch['name'], sibling['name']], ['project_manage', 'file_write'])
        resumed, = steps(turn.reply(prompt(turn.marker, switch['id'], sibling['id'], system='QA-LAYER-B')))
        self.assertEqual(resumed['name'], 'file_write')
        self.assertNotEqual(resumed['id'], sibling['id'])
        turn.check_prompt(('QA-LAYER-B',))
        with self.assertRaises(AssertionError):
            turn.check_prompt(('QA-LAYER-A',))

    def test_continuation_rejects_a_stale_prompt_before_requesting_a_write(self):
        turn = dual.Turn('stale', write=True, target=Path('/tmp/b'))
        switch, sibling = steps(turn.reply(prompt(turn.marker, system='QA-LAYER-ROOT QA-LAYER-A')))
        with self.assertRaises(AssertionError):
            turn.reply(prompt(turn.marker, switch['id'], sibling['id'], system='QA-LAYER-A'))
        self.assertEqual(turn.sent, [switch['id'], sibling['id']])

    def test_denied_transition_never_generates_another_call(self):
        turn = dual.Turn('deny', target=Path('/tmp/b'), deny=True)
        calls = steps(turn.reply(prompt(turn.marker, system='QA-LAYER-ROOT QA-LAYER-A')))
        final, = steps(turn.reply(prompt(turn.marker, *(c['id'] for c in calls))))
        self.assertEqual(final['type'], 'text')

    def test_effect_requires_correct_subprocess_directory_and_unique_file(self):
        with tempfile.TemporaryDirectory() as root:
            cwd = Path(root) / 'nested'
            cwd.mkdir()
            turn = dual.Turn('pair', write=True)
            (cwd / turn.filename).write_text(turn.marker)
            with self.assertRaises(AssertionError):
                turn.check_files(Path(root), cwd)
            (cwd / turn.pwd_file).write_text(str(cwd) + '\n')
            turn.check_files(Path(root), cwd)
            (Path(root) / turn.filename).write_text(turn.marker)
            with self.assertRaises(AssertionError):
                turn.check_files(Path(root), cwd)

    def test_legacy_artifact_and_shell_have_separate_locations(self):
        with tempfile.TemporaryDirectory() as root:
            cwd = Path(root) / 'legacy'
            documents = cwd / 'output' / 'documents'
            documents.mkdir(parents=True)
            turn = dual.Turn('legacy', write=True)
            (documents / turn.filename).write_text(turn.marker)
            (cwd / turn.pwd_file).write_text(str(cwd) + '\n')
            with self.assertRaises(AssertionError):
                turn.check_files(Path(root), cwd)
            written = turn.check_files(Path(root), cwd, artifact_dir=documents)
            self.assertEqual(written, documents / turn.filename)

    def test_failed_tool_is_not_a_successful_timing_sample(self):
        turn = dual.Turn('failed', write=True)
        first, = steps(turn.reply(prompt(turn.marker)))
        failed = prompt(turn.marker, first['id'])
        failed['messages'][-1]['content'][0]['content'] = '{"success":false,"stderr":"missing provider"}'
        with self.assertRaisesRegex(AssertionError, 'missing provider'):
            turn.reply(failed)
        self.assertNotIn('first_tool_result_ms', turn.times)

    def test_restricted_metadata_and_events_hide_paths(self):
        self.assertEqual(dual.absolute_paths({'message': 'path unavailable', 'revision': 2}), [])
        self.assertEqual(dual.absolute_paths({'event': {'suggestions': ['/tmp/private']}}), ['/tmp/private'])
        self.assertTrue(dual.absolute_paths({'error': 'cannot select C:\\Users\\fixture'}))
        self.assertTrue(dual.absolute_paths({'error': "invalid: '/tmp/project'"}))
        self.assertTrue(dual.absolute_paths({'projects': {'/tmp/private path': 1}}))
        self.assertTrue(dual.absolute_paths({'event': 'cwd:/tmp/private'}))
        self.assertEqual(dual.absolute_paths({'url': 'https://127.0.0.1/ready'}), [])

    def test_journal_rejects_premature_settlement_and_inherited_partition(self):
        start = {'type': 'run_started', 'envelope': {'memory_partition': 'main__u-owner__cwd-a'}}
        end = {'type': 'run_finished'}
        other = {'type': 'run_started', 'envelope': {'memory_partition': 'main__u-owner__cwd-b'}}
        a, b = dual.phase_partitions([start, other, end], 2)
        self.assertNotEqual(a, b)
        for rows in [[start, end, other, end], [start, start, end], [start, other],
                     [start, {'type': 'run_started', 'envelope': {}}, end]]:
            with self.assertRaises(AssertionError):
                dual.phase_partitions(rows, 2)

    def test_unknown_rpc_is_distinct_from_a_crash_or_permission_error(self):
        self.assertTrue(dual.unsupported({'error': {'code': -32601}}))
        self.assertFalse(dual.unsupported({'error': {'code': -32603}}))
        self.assertFalse(dual.unsupported({'error': {'code': -32001}}))
