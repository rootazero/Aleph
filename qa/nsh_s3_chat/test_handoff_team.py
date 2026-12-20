"""Check one-turn team mentions against the real Gateway and loopback provider."""

from contextlib import closing
import json
import sqlite3
import time
import unittest
import uuid

import test_handoff_live as live


@unittest.skipUnless(live.SERVER, 'set ALEPH_TEST_SERVER to a real aleph-server binary')
class TeamHandoffTests(unittest.TestCase):
    def test_mention_only_routes_one_message(self):
        self.check_mention(leader='main', mentioned=live.B)

    def test_unmentioned_message_returns_to_non_default_leader(self):
        self.check_mention(leader=live.B, mentioned='main')

    def check_mention(self, *, leader, mentioned):
        with live.live('file', classic=True) as (gateway, model):
            from model_usage_gateway import desktop_rpc

            settled = set()

            def observe(frame):
                event = frame['params']
                if event.get('topic', '').endswith('.fanout') and event['data']['status'] == 'settled':
                    settled.add((event['topic'], event['data']['run_id']))

            with desktop_rpc(gateway.endpoint, observe_event=observe) as call:
                team = call('teams.create_from_roster', {
                    'team_name': 'Handoff QA', 'leader_id': leader, 'member_ids': [mentioned],
                    'idempotency_key': str(uuid.uuid4()),
                })['team_id']
                database = (gateway.root / 'aleph/data/teams.db').as_uri() + '?mode=ro'
                expected = []
                turns = [(f'@{mentioned} Review item A', mentioned), ('Discuss item B', leader)]
                for index, (prompt, agent) in enumerate(turns, 1):
                    sent = call('teams.chat.send', {
                        'team_id': team, 'message': prompt, 'idempotency_key': str(uuid.uuid4()),
                    })
                    self.assertFalse(sent['observed'])
                    self.assertTrue(sent['run_id'])
                    deadline = time.monotonic() + 15
                    while (f'team.{team}.fanout', sent['run_id']) not in settled:
                        self.assertLess(time.monotonic(), deadline, 'team fan-out did not settle')
                        call.read_frame('team fan-out')

                    member_requests = [body for body in model.all_requests
                                       if body.get('tools') or '<cwd>' in str(body.get('system'))]
                    self.assertEqual([live.model_agent(body, model.root) for body in member_requests],
                                     [recipient for _, recipient in turns[:index]])
                    self.assertIn(prompt, json.dumps(member_requests[-1]['messages']))
                    expected.extend([('user', 'u-owner', prompt), (agent, None, f'{agent} reply {index}')])
                    items = call('teams.chat.history', {'team_id': team})['items']
                    self.assertEqual([(m['from_agent'], m['author_user_id'], m['content']) for m in items],
                                     expected)
                    with closing(sqlite3.connect(database, uri=True)) as db:
                        rows = db.execute('SELECT id, from_agent, author_user_id, content FROM team_messages '
                                          'WHERE team_id = ? ORDER BY rowid', (team,)).fetchall()
                    self.assertEqual([row[1:] for row in rows], expected)
                    self.assertEqual(rows[-2][0], sent['message_id'])
