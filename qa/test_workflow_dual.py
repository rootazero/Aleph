"""Tests for the workflow dual-transport evidence and scripted provider."""
import asyncio
import io
import json
import os
import sqlite3
import tempfile
import time
import tomllib
import unittest
from contextlib import closing, nullcontext
from http.client import HTTPConnection
from pathlib import Path
from unittest.mock import patch
from urllib.parse import urlsplit

from workflow_dual import (
    COMMAND,
    DENIALS,
    INPUT,
    TEMPLATE,
    Evidence,
    Script,
    check_denial,
    check_launch,
    check_no_team,
    check_receipt,
    core,
    snapshot,
)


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
        self.assertEqual(answer, {'decision': 'launch', 'template': TEMPLATE, 'input': INPUT, 'args': {}})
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


class LiveEvidenceTest(unittest.TestCase):
    @unittest.skipUnless(os.name == 'posix', 'process group cleanup requires POSIX')
    def test_interrupted_core_releases_only_its_helper_group(self):
        from gateway_network_access import boot
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            server = root / 'test-server'
            ready, stopped = root / 'ready', root / 'stopped'
            server.write_text(f'''#!/bin/sh
(trap 'touch "{stopped}"; exit 0' TERM; touch "{ready}"; while :; do sleep 1; done) &
wait
''')
            server.chmod(0o700)
            with boot(server, root, root, 'interrupt', isolate_helpers=True) as (process, _):
                self.assertEqual(os.getpgid(process.pid), process.pid)
                for _ in range(100):
                    if ready.exists():
                        break
                    time.sleep(0.02)
                self.assertTrue(ready.exists())
                process.kill()
                process.wait(timeout=5)
            for _ in range(100):
                if stopped.exists():
                    break
                time.sleep(0.02)
            self.assertTrue(stopped.exists())

    def setUp(self):
        from workflow_dual import Audit
        self.audit = Audit()
        self.task = {'id': 'task-check', 'step': 'check', 'owner': 'explore', 'status': 'completed',
                         'run_id': 'workflow-123'}
        self.dispatch = {'root': 'root-a', 'step': 'check', 'task_id': 'task-check', 'attempt': 1,
                             'child': 'child-a', 'turn': 'child-turn', 'phase': 'settled', 'archive': 'saved'}
        for side, key, run in [('ipc', 'root-a', 'turn-a'), ('web', 'root-b', 'turn-b'),
                               ('other', 'private', 'turn-other')]:
            self.audit.track(side, {'session_key': key, 'run_id': run})
            self.audit.add(side, {'method': 'stream.run_accepted',
                                  'params': {'session_key': key, 'run_id': run}})
        self.audit.workflow(self.task, self.dispatch)

    def test_same_account_can_observe_both_roots_and_global_notifications(self):
        self.audit.add('web', {'method': 'stream.running_set_changed',
                               'params': {'running': ['root-a', 'root-b']}})
        self.audit.add('ipc', {'method': 'stream.session_receipt_changed',
                               'params': {'session_key': 'root-b'}})
        self.audit.add('web', {'method': 'stream.response_chunk',
                               'params': {'run_id': 'turn-a', 'delta': 'created workflow-123'}})
        row = {}
        self.audit.report(row)
        self.assertEqual(row['foreign_events'], [])
        self.assertEqual(row['observed']['web']['stream.response_chunk'], 1)

    def test_numbered_session_keys_do_not_match_longer_sessions(self):
        for side, suffix in [('web', '1'), ('other', '10')]:
            params = {'session_key': 'agent:main:main:s' + suffix, 'run_id': 'turn-' + suffix + '-qa'}
            self.audit.track(side, params)
            self.audit.add(side, {'method': 'stream.run_accepted', 'params': params})
        self.audit.report({})
        self.audit.add('other', {'method': 'stream.response_chunk',
                                 'params': {'delta': 'foreign session agent:main:main:s1'}})
        with self.assertRaises(AssertionError):
            self.audit.report({})

    def test_misdelivery_detected_without_history_or_arrival_order_assumptions(self):
        for side, frame in [
                ('web', {'method': 'stream.run_accepted',
                         'params': {'session_key': 'root-b', 'run_id': 'turn-a'}}),
                ('ipc', {'method': 'stream.response_chunk',
                         'params': {'run_id': 'turn-b', 'delta': 'created workflow-123'}}),
                ('web', {'method': 'event', 'params': {'topic': 'stream.tool_end', 'data': {
                    'run_id': 'turn-b', 'result': {'task_id': 'task-check'}}}}),
                ('web', {'method': 'stream.run_complete',
                         'params': {'session_key': 'root-b', 'run_id': 'child-turn'}}),
                ('other', {'method': 'stream.response_chunk', 'params': {'run_id': 'turn-a'}}),
                ('other', {'method': 'stream.running_set_changed', 'params': {'running': ['root-a']}}),
                ('ipc', {'method': 'stream.session_updated', 'params': {'session_key': 'private'}})]:
            with self.subTest(frame=frame):
                self.audit.add(side, frame)
                row = {}
                with self.assertRaises(AssertionError):
                    self.audit.report(row)
                self.assertEqual(len(row['foreign_events']), 1)
                self.audit.frames.pop()

    def test_silent_observer_does_not_pass(self):
        self.audit.frames.pop()
        with self.assertRaises(AssertionError):
            self.audit.report({})

    def test_missing_specific_acceptance_fails_even_with_other_live_traffic(self):
        self.audit.track('web', {'run_id': 'turn-lost', 'session_key': 'root-a'})
        with self.assertRaises(AssertionError):
            self.audit.report({})

    def test_distinct_launches_must_resolve_to_distinct_roots(self):
        from workflow_dual import new_tasks
        state = {'tasks': [self.task, dict(self.task, id='task-peer', run_id='workflow-456')]}
        self.assertEqual(new_tasks(state, [], 2), state['tasks'])
        for changed in ({'id': 'task-check'}, {'run_id': 'workflow-123'}):
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                new_tasks({'tasks': [self.task, dict(state['tasks'][1], **changed)]}, [], 2)
        with self.assertRaises(AssertionError):
            new_tasks(state, [dict(self.task, status='wrong')], 1)

    def test_provider_holds_only_the_target_child(self):
        from concurrent.futures import ThreadPoolExecutor

        model = Script()
        with ThreadPoolExecutor(max_workers=1) as pool:
            for abandon in (True, False):
                with model.held_child(INPUT, abandon=abandon):
                    self.assertEqual(model.respond({'stream': True, 'messages': [message(COMMAND)]}), 'QA workflow OK')
                    self.assertFalse(model.blocked.is_set())
                    child = pool.submit(model.respond, {'messages': [message(f'Inspect {INPUT} and reply with OK.')]})
                    self.assertTrue(model.blocked.wait(2))
                    self.assertFalse(child.done())
                self.assertIsNone(model.hold)
                self.assertEqual(child.result(timeout=2), None if abandon else 'QA workflow OK')

    def test_candidate_profile_registers_real_member_without_an_extra_template(self):
        from workflow_dual import LEGACY, MEMBER, profile

        with tempfile.TemporaryDirectory() as out, profile(Path(out), Script(), memory=True, candidate=True) as (home, _):
            config = tomllib.loads((home / 'config.toml').read_text())
            self.assertEqual({a['id'] for a in config['agents']['list']}, {'main', MEMBER})
            self.assertFalse(config['gateway']['network_enabled'])
            self.assertEqual({p.stem for p in (home / 'workflows').glob('*.json')}, {LEGACY, TEMPLATE})

    def test_restart_checks_each_dispatch_and_task_again(self):
        from workflow_dual import verify_restart
        self.audit.workflow(self.task, self.dispatch)
        prior = {'tasks': [self.task]}
        def call(method, params):
            self.assertEqual((method, params), ('chat.history', {'session_key': 'root-a'}))
            return {'messages': [{'role': 'assistant', 'content': 'workflow-123'}]}
        with patch('workflow_dual.snapshot', return_value=prior) as snap, \
                patch('workflow_dual.dispatch_for', return_value=self.dispatch) as dispatch:
            verify_restart(None, call, prior, self.audit, {})
            dispatch.assert_called_once_with(None, self.task, 'root-a')
            snap.return_value = {'tasks': [dict(self.task, status='in_progress')]}
            with self.assertRaises(AssertionError):
                verify_restart(None, call, prior, self.audit, {})

    def test_management_uses_new_prompt_and_reads_structured_steps_and_archive(self):
        from workflow_dual import check_status
        model = Script()
        prompt = model.plan('inspect', 'status', 'workflow-123')
        messages = [message(COMMAND), message(prompt)]
        self.assertEqual(model.tool_turn(messages, {'tool_search'})[1], 'tool_search')
        call = model.tool_turn(messages, {'workflow'})
        self.assertEqual(call[2], {'action': 'status', 'name': TEMPLATE, 'run_id': 'workflow-123'})
        step = {'step': 'check', 'task_id': 'task-check', 'owner': 'explore', 'status': 'completed'}
        status = {'action': 'status', 'run_id': 'workflow-123', 'steps': [step], 'archive': 'saved'}
        block = {'type': 'tool_result', 'tool_use_id': call[0], 'content': json.dumps(json.dumps(status))}
        messages.append({'role': 'user', 'content': [block]})
        self.assertIsNone(model.tool_turn(messages, {'workflow'}))
        check_status(model.results['inspect'], self.task, self.dispatch)
        messages.append({'role': 'user', 'content': '<system-reminder>Use cwd</system-reminder>'})
        self.assertEqual(model.respond({'messages': messages}), json.dumps(status, sort_keys=True))
        messages.append(message('another request'))
        self.assertEqual(model.respond({'messages': messages}), 'QA workflow OK')
        for changes in [{'archive': 'pending'}, {'run_id': 'other'}, {'steps': [step, step]},
                        {'steps': [dict(step, owner='main')]}, {'steps': [dict(step, status='paused')]}]:
            with self.subTest(changes=changes), self.assertRaises(AssertionError):
                check_status(dict(block, content=json.dumps(dict(status, **changes))), self.task, self.dispatch)

    def test_latest_cancel_turn_is_selected_in_both_transport_orders(self):
        for first, second in [('web', 'ipc'), ('ipc', 'web')]:
            model = Script()
            turns = {side: message(model.plan(side, 'cancel', 'run-123')) for side in ['ipc', 'web']}
            self.assertEqual(model.tool_turn([turns[first]], {'workflow'})[0], 'run_' + first)
            self.assertEqual(model.tool_turn([turns[first], turns[second]], {'workflow'})[0], 'run_' + second)
            self.assertIsNone(model.tool_turn([turns[first], turns[second]], {'workflow'}))

    def test_join_requires_both_results_and_parallel_arrival(self):
        from workflow_dual import ParallelScript
        model = ParallelScript()
        model.respond({'messages': [message('QA_JOIN QA_RESULT_LEFT')]})
        with self.assertRaises(AssertionError):
            model.verify()
        model = ParallelScript()
        model.respond({'messages': [message('QA_JOIN QA_RESULT_LEFT QA_RESULT_RIGHT')]})
        with self.assertRaises(AssertionError):
            model.verify()

    def test_member_transcript_must_belong_to_registered_member(self):
        from workflow_dual import MEMBER, TEAM_MARKER, TEAM_REPLY, check_member_memory
        session = f'agent:{MEMBER}:team_chat:team'
        with tempfile.TemporaryDirectory() as root:
            home = Path(root)
            with closing(sqlite3.connect(home / 'metadata.db')) as db:
                db.execute('CREATE TABLE sessions(agent_id, session_id, transcript_path)')
                db.execute("INSERT INTO sessions VALUES ('main', ?, 'member.md')", (session,))
                db.commit()
                (home / 'member.md').write_text(f'{TEAM_MARKER} {TEAM_REPLY}')
                with self.assertRaises(AssertionError):
                    check_member_memory(home, 'team')
                db.execute('UPDATE sessions SET agent_id=?', (MEMBER,))
                db.commit()
                self.assertEqual(check_member_memory(home, 'team'), session)
                db.execute("INSERT INTO sessions VALUES ('main', 'root', 'other.md')")
                db.commit()
                (home / 'other.md').write_text(TEAM_REPLY)
                with self.assertRaises(AssertionError):
                    check_member_memory(home, 'team')

    def test_client_must_receive_exact_status(self):
        from workflow_dual import check_client_status
        expected = {'action': 'status', 'run_id': 'r', 'archive': 'saved', 'steps': [{'status': 'completed'}]}
        reply = Script().respond({'messages': [{'role': 'user', 'content': [
            {'type': 'tool_result', 'tool_use_id': 'run_inspect', 'content': json.dumps(expected)}]}]})
        history = {'messages': [{'role': 'assistant', 'content': reply}]}
        check_client_status(history, expected)
        for bad in ([], [{'role': 'user', 'content': reply}], [{'role': 'assistant', 'content': 'r'}]):
            with self.assertRaises(AssertionError):
                check_client_status({'messages': bad}, expected)

    def test_crash_cannot_issue_new_attempt_or_consume_a_missing_answer(self):
        from workflow_dual import check_interruption
        before = dict(self.dispatch, phase='active')
        after = dict(before, phase='unknown')
        task = dict(self.task, status='paused')
        check_interruption(before, after, task)
        for bad in [dict(after, child='replacement'), dict(after, phase='settled'), dict(after, attempt=2)]:
            with self.assertRaises(AssertionError):
                check_interruption(before, bad, task)
        with self.assertRaises(AssertionError):
            check_interruption(before, after, self.task)

    def test_cancel_race_requires_a_single_winner(self):
        from workflow_dual import check_cancel
        def result(ids):
            return {'content': json.dumps({'action': 'cancel', 'run_id': 'workflow-123', 'task_ids': ids})}
        check_cancel(self.task, [result([]), result(['task-check'])])
        for ids in [([], []), (['task-check'], ['task-check']), (['other'], [])]:
            with self.subTest(ids=ids), self.assertRaises(AssertionError):
                check_cancel(self.task, [result(keys) for keys in ids])

    def test_retry_must_prove_same_run_in_each_new_reply(self):
        from workflow_dual import check_race
        sent = [{'run_id': run, 'message_id': 'receipt', 'session_key': 'root-a'} for run in ('a', 'b')]
        def reply(run, content):
            return {'role': 'assistant', 'run_id': run, 'content': content}
        items = [reply('a', 'workflow-123'), reply('b', 'workflow-123')]
        check_race(self.task, 'root-a', 'receipt', sent, [items, items])
        for changed in [{'run_id': 'a'}, {'session_key': 'root-b'}, {'message_id': 'forged'}]:
            with self.assertRaises(AssertionError):
                check_race(self.task, 'root-a', 'receipt', [sent[0], dict(sent[1], **changed)], [items, items])
        with self.assertRaises(AssertionError):
            check_race(self.task, 'root-a', 'receipt', sent, [items, [items[0], reply('b', 'other')]])

    def test_team_chat_must_be_answered_by_the_enrolled_member(self):
        from workflow_dual import MEMBER, TEAM_REPLY, check_team_chat
        items = [{'kind': 'agent', 'from_agent': MEMBER, 'content': TEAM_REPLY}]
        state = {'teams': ['t'], 'members': [('t', MEMBER), ('t', 'main')], 'tasks': [self.task]}
        check_team_chat(state, 't', items, [self.task])
        for invalid in ([], [dict(items[0], from_agent='main')], items * 2):
            with self.assertRaises(AssertionError):
                check_team_chat(state, 't', invalid, [self.task])
        with self.assertRaises(AssertionError):
            check_team_chat(dict(state, members=[('t', 'main')]), 't', items, [self.task])


class LiveTransportTest(unittest.IsolatedAsyncioTestCase):
    async def test_reader_interleaves_reversed_replies_and_idle_events(self):
        from workflow_dual import Audit, ObservingRpc

        class Socket:
            def __init__(self):
                self.queue = asyncio.Queue()
                self.ids = []

            async def send(self, raw):
                self.ids.append(json.loads(raw)['id'])
                if len(self.ids) == 2:
                    self.queue.put_nowait({'method': 'stream.run_complete', 'params': {'run_id': 'a'}})
                    for seq in reversed(self.ids):
                        self.queue.put_nowait({'id': seq, 'result': seq})

            async def __aiter__(self):
                while frame := await self.queue.get():
                    yield json.dumps(frame)

        socket, audit = Socket(), Audit()
        rpc = ObservingRpc(socket, audit, 'web')
        reader = asyncio.create_task(rpc.receive())
        results = await asyncio.gather(rpc.result('one'), rpc.result('two'))
        self.assertEqual(results, socket.ids)
        await socket.queue.put({'method': 'stream.run_complete', 'params': {'run_id': 'b'}})
        await socket.queue.put(None)
        await reader
        self.assertEqual([data['run_id'] for _, _, data in audit.frames], ['a', 'b'])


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

    def test_one_dispatch_per_launch_and_direct_child_matches(self):
        from workflow_dual import dispatch_for
        self.coord.executescript('''
            CREATE TABLE coord_workflow_dispatches(dispatch_id, root, run, step, task_id, attempt,
                                                   parent_session, child_session, phase);
            CREATE TABLE workflow_archive_children(dispatch, child, turn, state, direct);
            INSERT INTO coord_workflow_dispatches VALUES ('d','root','r','check','t',1,'root','child','settled');
            INSERT INTO workflow_archive_children VALUES ('d','child','turn','saved',1);
        ''')
        task = {'run_id': 'r', 'id': 't', 'step': 'check', 'status': 'completed'}
        self.assertEqual(dispatch_for(self.home, task, 'root')['turn'], 'turn')
        with self.assertRaises(AssertionError):
            dispatch_for(self.home, task, 'wrong')
        for sql in ["UPDATE coord_workflow_dispatches SET attempt=2",
                    "UPDATE workflow_archive_children SET child='other'",
                    "INSERT INTO coord_workflow_dispatches SELECT * FROM coord_workflow_dispatches"]:
            with self.subTest(sql=sql), self.assertRaises(AssertionError):
                self.coord.execute(sql)
                self.coord.commit()
                dispatch_for(self.home, task, 'root')
            self.coord.executescript("UPDATE coord_workflow_dispatches SET attempt=1;"
                                     "UPDATE workflow_archive_children SET child='child';")

    def test_jsonl_preserves_failure_before_raising(self):
        output = io.StringIO()
        evidence = Evidence(output, baseline=True)
        with self.assertRaisesRegex(AssertionError, 'leak'), evidence.case('ordinary_parallel', 'ipc') as record:
            record['team_count'] = 1
            raise AssertionError('leak')
        row = json.loads(output.getvalue())
        self.assertTrue({'seed', 'variant', 'graph', 'attempt', 'event', 'owner', 'elapsed_ns',
                         'outcome'} <= row.keys())
        self.assertEqual((row['variant'], row['outcome'], row['team_count']), ('baseline', 'failed', 1))
        self.assertGreaterEqual(row['elapsed_ns'], 0)
