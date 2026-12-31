"""Fault fixtures for the live Research RPC assertions and paired measurements."""
import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from mode_round2.search import search
import research_busy
import research_consent
import research_dual as dual
import research_experiment
import research_panel
import research_routing


class ResearchFixture(unittest.TestCase):
    def test_research_tool_turn_reaches_provider(self):
        class ProviderReached(Exception):
            pass

        binary = Path(__file__)
        with TemporaryDirectory() as folder:
            out = Path(folder)
            (out / 'index.html').touch()
            cases = [
                (dual.run, out),
                (research_panel.run, out, out, 1),
                (research_busy.replay, out, 'queue'),
                (research_consent.run, out, False),
                (research_experiment.run, out),
                (research_routing.run, out),
                (search, out, [1]),
            ]
            for run, *args in cases:
                with (self.subTest(script=run.__module__),
                      patch.object(research_consent, 'fixture_host', return_value='127.0.0.1'),
                      patch.object(research_consent, 'Thread'),
                      patch.object(research_consent.HTTPServer, 'server_bind'),
                      patch.object(research_consent.HTTPServer, 'server_activate'),
                      patch.object(research_consent.HTTPServer, 'shutdown'),
                      patch.object(research_consent.HTTPServer, 'server_port', 1234, create=True),
                      patch.object(research_consent, 'subprocess'),
                      patch.object(dual.gateway, 'install', side_effect=ProviderReached) as install):
                    with self.assertRaises(ProviderReached):
                        run(binary, *args)
                    callback = install.call_args.kwargs['tool_turn']
                    self.assertIsNotNone(callback)
                    if run is search:
                        self.assertIsNone(callback([], []))
                    else:
                        self.assertIs(callback.__func__, dual.ResearchModel.tool_turn)
                        callback.__self__.request.step = ('probe', 'research_contribute', {})
                        self.assertEqual(callback([], []), ('probe', 'research_contribute', {}))

    def test_narrow_back_uses_panel_locale(self):
        script = Path(__file__).with_name('research_panel.cjs').read_text(encoding='utf-8')
        self.assertIn("aria(tr('Back to sessions', '返回会话列表')).click()", script)


class TwoWriters(unittest.TestCase):
    def setUp(self):
        self.target = {'session_key': 'desktop', 'study_id': 'study'}
        self.changed = dict(self.target, revision='8')
        self.success = {'result': dict(self.changed, questions=[{'id': 'q', 'text': 'ipc'}])}
        self.conflict = {'error': 'revision conflict: 8'}

    def test_nested_topic_event_has_no_private_fields(self):
        changes = dual.Changes()
        event = {'method': 'event', 'params': {'topic': 'research.changed', 'data': self.changed}}
        changes.observe(event)
        self.assertEqual(changes.events, [self.changed])
        event['params']['data'] = dict(self.changed, excerpt='private')
        with self.assertRaises(AssertionError):
            changes.observe(event)

    def test_one_commit_for_two_writers(self):
        accepted, conflicts, notifications = dual.one_commit(
            [self.success, self.conflict], [self.changed], self.changed)
        self.assertEqual((accepted, conflicts, notifications), (1, 1, 1))
        with self.assertRaises(AssertionError):
            dual.one_commit([self.success, self.success], [self.changed], self.changed)

    def test_wrong_failure_is_not_a_conflict(self):
        with self.assertRaises(AssertionError):
            dual.one_commit([self.success, {'error': 'disconnected'}], [self.changed], self.changed)

    def test_duplicate_missing_and_cross_session_notifications_fail(self):
        for events in [[], [self.changed, self.changed], [dict(self.changed, session_key='web')]]:
            with self.subTest(events=events), self.assertRaises(AssertionError):
                dual.one_commit([self.conflict, self.success], events, self.changed)

    def test_wrong_revision_fails(self):
        with self.assertRaises(AssertionError):
            dual.one_commit([self.conflict, self.success], [self.changed], dict(self.changed, revision='7'))


class MatchedMeasurements(unittest.TestCase):
    def test_alternate_order_and_drop_both_sides_of_a_failed_pair(self):
        from research_bench import matched, order_for
        self.assertEqual(order_for(0), ('before', 'after'))
        self.assertEqual(order_for(1), ('after', 'before'))
        good = {'turns': [{'first_ms': 1, 'reason': 'model', 'routing_ms': 2,
                           'submit_to_router_ms': 3, 'submit_to_execution_ms': 4}],
                'error': None, 'ready_ms': 5}
        failed = dict(good, error='server failed')
        pairs = [{'before': good, 'after': failed}, {'before': good, 'after': good}]
        summary = matched(pairs)
        self.assertEqual(summary['failed_pairs'], 1)
        self.assertEqual(summary['before']['cold']['first_ms']['count'], 1)
        self.assertEqual(summary['after']['warm']['first_ms']['count'], 0)
        self.assertIsNone(matched(pairs[:1])['before']['cold']['first_ms']['median'])


class ScriptedResearch(unittest.TestCase):
    def test_cancelled_research_turn_does_not_send_a_late_response(self):
        model = dual.ResearchModel({})
        model.release.set()
        reply = model.reply({'system': 'Usage mode: research', 'stream': True,
                             'messages': [{'role': 'user', 'content': dual.HOLD}]})
        self.assertTrue(model.held.is_set())
        self.assertIsNone(reply)
        self.assertIsNone(model.tool_turn([], {}))

    def test_findings_use_the_issued_question_id_and_cannot_claim_complete(self):
        model = dual.ResearchModel({})
        body = {'system': 'Usage mode: research', 'stream': True,
                'tools': [{'name': 'research_contribute'}], 'messages': []}
        questions = [{'id': 'initial', 'text': dual.BRIEF}]
        for expected in ('inspect', 'question', 'inspect', 'finding', 'report'):
            model.reply(body)
            call, name, action = model.tool_turn(body['messages'], {'research_contribute'})
            self.assertEqual(name, 'research_contribute')
            self.assertEqual(action['kind'], expected)
            if expected == 'question':
                questions.append({'id': 'issued', 'text': action['text']})
            if expected == 'finding':
                self.assertEqual(action['question_id'], 'issued')
                self.assertEqual(action['classification'], 'insufficient')
                self.assertEqual(action['dependencies'], [])
            content = json.dumps(json.dumps({'questions': questions}))
            body['messages'].append({'role': 'user', 'content': [
                {'type': 'tool_result', 'tool_use_id': call, 'content': content}]})
        self.assertEqual(model.reply(body), dual.FINDING)
        self.assertIsNone(model.tool_turn(body['messages'], {}))
        study = {'state': 'partial', 'findings': [
            {'question_id': 'issued', 'kind': 'insufficient', 'text': dual.FINDING,
             'dependencies': [], 'stale': False}],
            'reports': [{'title': dual.REPORT, 'content': dual.FINDING, 'stale': False}]}
        dual.check_report(study, model)
        with self.assertRaises(AssertionError):
            dual.check_report(dict(study, state='complete'), model)

    def test_does_not_fabricate_an_id_on_failed_inspect(self):
        with self.assertRaises(AssertionError):
            dual.tool_result([{'content': [{'type': 'tool_result', 'tool_use_id': 'inspect',
                                            'is_error': True, 'content': 'denied'}]}], 'inspect')


class RaceReplay(unittest.IsolatedAsyncioTestCase):
    async def test_each_transport_can_win_and_replay_its_command_once(self):
        for winner in ('ipc', 'web'):
            with self.subTest(winner=winner):
                await self.check_winner(winner)

    async def check_winner(self, winner):
        from unittest.mock import AsyncMock, Mock
        study = {'session_key': 's', 'study_id': 'study', 'revision': '4',
                 'state': 'paused', 'questions': []}
        changed = dict(dual.target(study), revision='5')
        view = dict(study, revision='5', questions=[{'text': f'ipc first, {winner} question'}])
        ipc, remote = dual.Changes(), dual.Changes()
        ok, stale, reused = {'result': view}, {'error': 'revision conflict'}, {'error': 'command conflict'}

        async def local(method, params):
            if method == 'research.get':
                return view
            reply = ipc_replies.pop(0)
            if 'error' in reply:
                raise RuntimeError(reply['error'])
            return reply['result']

        def web_write(method, params):
            for channel in (ipc, remote):
                if not channel.events:
                    channel.observe({'method': 'event', 'params': {'topic': 'research.changed', 'data': changed}})
            return dict(web_replies.pop(0), id=web.call.await_count)

        ipc_replies, web_replies = [ok, ok, reused], [stale, stale]
        if winner == 'web':
            ipc_replies, web_replies = web_replies, ipc_replies
        web = Mock(call=AsyncMock(side_effect=web_write), result=AsyncMock(return_value=view))
        receipt = {'races': []}
        self.assertEqual(await dual.race(local, web, study, (ipc, remote), ('ipc', 'web'), receipt), view)
        self.assertEqual(receipt['races'][0]['winner'], winner)
        self.assertEqual((ipc_replies, web_replies), ([], []))
