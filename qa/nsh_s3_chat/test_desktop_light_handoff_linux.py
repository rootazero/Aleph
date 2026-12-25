import copy
from pathlib import Path, PurePosixPath
import tempfile
import unittest

from desktop_light_handoff_linux import check_handoff, run
from handoff_bench import WORKSPACE
from test_handoff_live import Provider


class HandoffTests(unittest.TestCase):
    def setUp(self):
        self.root = PurePosixPath('/fixture')
        self.requests = []
        self.first = {'agent:main:desktop.old': []}
        self.final = {'agent:main:desktop.fresh': []}
        for chat, turns in [(self.first, [('first prompt', 'main', 'main reply 1'),
                                         ('second prompt', 'explore', 'explore reply 2'),
                                         ('third prompt', 'explore', 'explore reply 3')]),
                            (self.final, [('fresh prompt', 'main', 'main reply 4')])]:
            rows = next(iter(chat.values()))
            messages = []
            for prompt, agent, answer in turns:
                messages.append(dict(role='user', content=prompt))
                rows.append(messages[-1].copy())
                self.requests.append(dict(system=f'<cwd>/fixture/workspaces/{agent}</cwd>', stream=True,
                                          tools=[{}], messages=[*messages, dict(role='user', content=WORKSPACE)]))
                messages.append(dict(role='assistant', content=answer))
                rows.append(dict(messages[-1], author_agent_id=agent))
        self.draft = copy.deepcopy(self.first)
        self.final.update(copy.deepcopy(self.first))

    def check(self):
        model = Provider(self.root)
        for body in self.requests:
            model.reply(body)
        check_handoff(model, self.first, self.draft, self.final)

    def test_auto_routing_and_title_are_not_chat_turns(self):
        model = Provider(self.root)
        routing = dict(role='user', content='Select the mode for the primary requested outcome. Use recent context.')
        self.assertEqual(model.reply(dict(messages=[routing])), 'chat')
        self.assertEqual(model.reply(dict(messages=[dict(role='user', content='Generate a concise topic title')])),
                         'Fixture title')
        self.assertEqual(model.reply(self.requests[0]), 'main reply 1')
        self.assertEqual(model.requests, self.requests[:1])
        for body in self.requests[1:]:
            model.reply(body)
        self.assertEqual(check_handoff(model, self.first, self.draft, self.final), self.requests)

    def test_rejects_extra_member_request_without_tools(self):
        extra = self.requests[1].copy()
        del extra['tools']
        self.requests.append(extra)
        with self.assertRaises(AssertionError):
            self.check()

    def test_complete_handoff(self):
        self.check()

    def test_rejects_wrong_workspace_and_missing_context(self):
        self.requests[1]['system'] = '<cwd>/fixture/workspaces/main</cwd>'
        with self.assertRaises(AssertionError):
            self.check()
        self.requests[1]['system'] = '<cwd>/fixture/workspaces/explore</cwd>'
        self.requests[2]['messages'].pop(0)
        with self.assertRaises(AssertionError):
            self.check()

    def test_rejects_old_context_in_fresh_request(self):
        self.requests[-1]['messages'].insert(0, dict(role='user', content='first prompt'))
        with self.assertRaises(AssertionError):
            self.check()

    def test_rejects_extra_request_and_extra_stored_context(self):
        self.requests.append(self.requests[-1])
        with self.assertRaises(AssertionError):
            self.check()
        self.requests.pop()
        self.final['agent:main:desktop.fresh'].insert(0, dict(role='user', content='first prompt'))
        with self.assertRaises(AssertionError):
            self.check()

    def test_rejects_wrong_stored_author_in_either_chat(self):
        for state in (self.first, self.draft, self.final):
            state['agent:main:desktop.old'][3]['author_agent_id'] = 'main'
        with self.assertRaises(AssertionError):
            self.check()
        for state in (self.first, self.draft, self.final):
            state['agent:main:desktop.old'][3]['author_agent_id'] = 'explore'
        self.final['agent:main:desktop.fresh'][1]['author_agent_id'] = 'explore'
        with self.assertRaises(AssertionError):
            self.check()

    def test_rejects_draft_write_and_late_old_history_change(self):
        self.draft['agent:main:desktop.fresh'] = []
        with self.assertRaises(AssertionError):
            self.check()
        self.draft = self.first
        self.final['agent:main:desktop.old'][0]['message_id'] = 'replaced'
        with self.assertRaises(AssertionError):
            self.check()

    def test_output_must_be_new(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / 'build.json').write_text('original')
            with self.assertRaises(FileExistsError):
                run(Path('aleph-server'), Path('aleph-nsh-shell'), out, 'dark')
            self.assertEqual((out / 'build.json').read_text(), 'original')
