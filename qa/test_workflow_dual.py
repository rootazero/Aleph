"""Tests for the workflow dual-transport evidence and scripted provider."""
from contextlib import nullcontext
from http.client import HTTPConnection
import io
import json
from pathlib import Path
import sqlite3
import tempfile
import tomllib
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit

from workflow_dual import (COMMAND, DENIALS, INPUT, TEMPLATE, Evidence, Script, check_denial,
                           check_launch, check_no_team, check_receipt, core, snapshot)


def message(text):
    return {'role': 'user', 'content': [{'type': 'text', 'text': text}]}


class ScriptTest(unittest.TestCase):
    def test_parallel_denials_are_correlated_by_tool_id(self):
        model = Script()
        left, right = DENIALS
        first = [message(DENIALS[left])]
        other = [message(DENIALS[right])]
        search = model.tool_turn(first, {'tool_search'})
        self.assertEqual(search[1:], ('tool_search', {'query': 'workflow'}))
        self.assertIsNone(model.tool_turn(first, {'tool_search'}))
        a = model.tool_turn(first, {'workflow'})
        b = model.tool_turn(other, {'workflow'})
        self.assertNotEqual(a[0], b[0])
        self.assertEqual(a[1:], ('workflow', {'action': 'run', 'name': TEMPLATE, 'input': INPUT}))
        for call, text, conversation in ((b, 'unauthorized', other), (a, 'denied', first)):
            result = {'type': 'tool_result', 'tool_use_id': call[0], 'is_error': True, 'content': text}
            conversation.append({'role': 'user', 'content': [result]})
            self.assertIsNone(model.tool_turn(conversation, {'workflow'}))
        self.assertEqual(model.results[left]['content'], 'denied')
        self.assertEqual(model.results[right]['content'], 'unauthorized')

    def test_loopback_model_emits_real_anthropic_frames(self):
        with tempfile.TemporaryDirectory() as out, patch('workflow_dual.start_desktop',
                return_value=nullcontext((None, None))), core(None, Path(out), Script()) as (home, _, _):
            config = tomllib.loads((home / 'config.toml').read_text())
            self.assertFalse(config['gateway']['network_enabled'])
            self.assertEqual(config['gateway']['host'], '127.0.0.1')
            url = urlsplit(config['providers']['qa-s3']['base_url'])
            self.assertEqual(url.hostname, '127.0.0.1')
            body = {'messages': [message(COMMAND)], 'stream': True, 'model': 'qa-s3-model',
                    'tools': [{'name': 'workflow'}]}
            connection = HTTPConnection(url.hostname, url.port, timeout=3)
            try:
                connection.request('POST', '/v1/messages', json.dumps(body))
                reply = connection.getresponse()
                self.assertEqual(reply.status, 200)
                frames = [json.loads(line[6:]) for line in reply.read().splitlines()
                          if line.startswith(b'data: ')]
            finally:
                connection.close()
            tool, = [f['content_block'] for f in frames if f.get('content_block', {}).get('type') == 'tool_use']
            self.assertEqual(tool['name'], 'workflow')
            args, = [json.loads(f['delta']['partial_json']) for f in frames
                     if 'partial_json' in f.get('delta', {})]
            self.assertEqual(args, {'action': 'run', 'name': TEMPLATE, 'input': INPUT})

    def test_context_and_tool_results_cannot_trigger_launch(self):
        text = next(iter(DENIALS.values()))
        messages = [{'role': 'assistant', 'content': text}, {'role': 'user', 'content': [
            {'type': 'tool_result', 'tool_use_id': 'foreign', 'content': text}]}]
        self.assertIsNone(Script().tool_turn(messages, {'workflow'}))

    def test_classifier_denial_is_distinct_from_an_unrelated_error(self):
        response = Script.reply({'system': 'Classify ONLY this current user message.'})
        self.assertEqual(json.loads(response), {'decision': 'deny'})
        self.assertEqual(check_denial({'is_error': True, 'content':
                         'Current user did not request workflow execution.'}, baseline=False), 'denied')

    def test_only_explicit_request_gets_a_positive_classifier_reply(self):
        from workflow_dual import REQUEST
        system = 'Classify ONLY this current user message.'
        answer = json.loads(Script.reply({'system': system, 'messages': [message(REQUEST)]}))
        self.assertEqual(answer, dict(decision='launch', template=TEMPLATE, input=INPUT, args={}))
        other = Script.reply({'system': system, 'messages': [message('Do not ' + REQUEST)]})
        self.assertEqual(json.loads(other), {'decision': 'deny'})
        self.assertEqual(Script().tool_turn([message(REQUEST)], {'workflow'})[0], 'run_explicit')

    def test_archive_rejects_wrong_session_or_incomplete_capture(self):
        from workflow_dual import check_archive
        child = ('root', 'main', 'child', 'saved', 'gen')
        rows = [('main', 'root'), ('main', 'root')]
        self.assertEqual(check_archive('root', child, rows), 2)
        for invalid in (rows[:1], rows + [('main', 'other')], [('child', 'root')] * 2):
            with self.assertRaises(AssertionError):
                check_archive('root', child, invalid)
        with self.assertRaises(AssertionError):
            check_archive('other', child, rows)

    def test_missing_team_is_not_authorization(self):
        error = {'is_error': True, 'content': 'missing field `team_id`'}
        self.assertEqual(check_denial(error, baseline=True), 'missing_team')
        with self.assertRaises(AssertionError):
            check_denial(error, baseline=False)
        self.assertEqual(check_denial({'is_error': True, 'content': 'workflow unauthorized'},
                                     baseline=False), 'denied')
        for unrelated in (None, {'content': 'started workflow'},
                          {'is_error': True, 'content': 'tool not found'}):
            with self.subTest(result=unrelated), self.assertRaises(AssertionError):
                check_denial(unrelated, baseline=True)


class EvidenceTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        data = self.home / 'data'
        data.mkdir()
        self.coord = sqlite3.connect(data / 'coord.db')
        self.addCleanup(self.coord.close)
        self.coord.execute('CREATE TABLE coord_tasks(id, team_id, owner, status, description, metadata)')
        self.teams = sqlite3.connect(data / 'teams.db')
        self.addCleanup(self.teams.close)
        self.teams.executescript('CREATE TABLE teams(id); CREATE TABLE team_members(team_id, agent_id);')

    def test_no_team(self):
        state = snapshot(self.home)
        member_writes = state['members']
        self.assertEqual(member_writes, [])
        check_no_team(state)
        self.teams.execute("INSERT INTO team_members VALUES ('rogue', 'explore')")
        self.teams.commit()
        with self.assertRaises(AssertionError):
            check_no_team(snapshot(self.home))

    def test_launch_requires_matching_persisted_run_and_task(self):
        meta = json.dumps({'workflow': TEMPLATE, 'workflow_run_id': 'r1', 'workflow_step': 'check'})
        self.coord.execute('INSERT INTO coord_tasks VALUES (?,?,?,?,?,?)',
                           ('t1', None, 'explore', 'pending', 'Inspect ' + INPUT, meta))
        self.coord.commit()
        state = snapshot(self.home)
        check_launch(state, TEMPLATE, None, 'r1', ['t1'])
        with self.assertRaises(AssertionError):
            check_no_team(state)
        for team, run, tasks in [('other', 'r1', ['t1']), (None, 'r2', ['t1']), (None, 'r1', ['bad'])]:
            with self.assertRaises(AssertionError):
                check_launch(state, TEMPLATE, team, run, tasks)
        self.coord.execute('INSERT INTO coord_tasks SELECT * FROM coord_tasks')
        self.coord.commit()
        with self.assertRaises(AssertionError):
            check_launch(snapshot(self.home), TEMPLATE, None, 'r1', ['t1'])

    def test_legacy_receipt_needs_the_enrolled_owner(self):
        self.teams.executescript("INSERT INTO teams VALUES ('team1');"
                                 "INSERT INTO team_members VALUES ('team1', 'main');")
        meta = json.dumps({'workflow': 'qa-legacy', 'workflow_run_id': 'r1', 'workflow_step': 'check'})
        self.coord.execute('INSERT INTO coord_tasks VALUES (?,?,?,?,?,?)',
                           ('t1', 'team1', 'main', 'completed', 'Inspect ' + INPUT, meta))
        self.coord.commit()
        check_launch(snapshot(self.home), 'qa-legacy', 'team1', 'r1', ['t1'])
        self.teams.execute("UPDATE team_members SET agent_id='other'")
        self.teams.commit()
        with self.assertRaises(AssertionError):
            check_launch(snapshot(self.home), 'qa-legacy', 'team1', 'r1', ['t1'])

    def test_candidate_cross_checks_run_against_session(self):
        task = {'id': 'task_1', 'run_id': 'run_20'}
        check_receipt(task, [{'role': 'assistant', 'content': 'started run_20'}], None)
        check_receipt(task, [], {'content': '{"run_id":"run_20"}'})
        with self.assertRaises(AssertionError):
            check_receipt(task, [{'role': 'user', 'content': 'run_20'}], {'content': 'run_21'})
        with self.assertRaises(AssertionError):
            check_receipt(task, [], {'is_error': True, 'content': 'run_20 failed'})
        with self.assertRaises(AssertionError):
            check_receipt(task, [], {'content': 'run_201'})

    def test_jsonl_preserves_failure_before_raising(self):
        output = io.StringIO()
        evidence = Evidence(output, baseline=True)
        with self.assertRaisesRegex(AssertionError, 'leak'):
            with evidence.case('ordinary_parallel', 'ipc') as record:
                record['team_count'] = 1
                raise AssertionError('leak')
        row = json.loads(output.getvalue())
        self.assertTrue({'seed', 'variant', 'graph', 'attempt', 'event', 'owner', 'elapsed_ns',
                         'outcome'} <= row.keys())
        self.assertEqual((row['variant'], row['outcome'], row['team_count']), ('baseline', 'failed', 1))
        self.assertGreaterEqual(row['elapsed_ns'], 0)
