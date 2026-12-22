import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from handoff_bench import (check_work, count_sources, exercise, fingerprints, measure_draft, provider_input,
                           run_case, source_lines, summarize_sources)


class HistoryTests(unittest.TestCase):
    fixture = [dict(role=role, content=f'm{i} text') for i, role in enumerate(('user', 'assistant') * 2)]

    def page(self, turn, stamped=True):
        rows = [dict(row, message_id=str(i)) for i, row in enumerate(self.fixture[:turn * 2])]
        for number in range(1, turn + 1):
            if stamped or number < turn:
                rows[number * 2 - 1]['run_id'] = f'r{number}'
        return dict(session_key='k', messages=rows, active_run=None, pending=[])

    def replay(self, pages):
        self.sent = []
        self.report = dict(turns=[])
        self.now = 0

        def sleep(_):
            self.now += 1

        @contextmanager
        def rpc(*args, observe_event):
            def call(method, params):
                if method == 'chat.send':
                    self.sent.append(params['message'])
                    run = f'r{len(self.sent)}'
                    observe_event(dict(method='stream.response_chunk', params=dict(run_id=run, delta='x')))
                    return dict(session_key='k', streaming=True, message_id=run, run_id=run)
                self.assertEqual(method, 'chat.history')
                self.assertTrue(pages, 'unexpected extra chat.history')
                return pages.pop(0)
            yield call

        gateway = SimpleNamespace(server=None, root=None, env=None, port=None)
        pipe = SimpleNamespace(poll=lambda *args: bool(args),
                               recv=lambda: (0, fingerprints(self.fixture[:2 * len(self.sent) - 1])))
        clock = SimpleNamespace(monotonic=lambda: self.now, monotonic_ns=lambda: 0, sleep=sleep)
        with patch.dict(sys.modules, model_usage_gateway=SimpleNamespace(paired_web_rpc=rpc)), \
                patch('handoff_bench.time', clock), patch('handoff_bench.measure_draft'):
            exercise(gateway, pipe, None, self.fixture, self.report)

    def test_waits_for_each_run_id_then_reads_history_once_without_resending(self):
        pages = [self.page(turn, stamped) for turn in (1, 2) for stamped in (False, False, True, True)]
        self.replay(pages)
        self.assertEqual(pages, [])
        self.assertEqual(self.sent, ['m0 text', 'm2 text'])
        self.assertEqual([t['history_ids'] for t in self.report['turns']], [['0', '1'], ['0', '1', '2', '3']])
        for turn in self.report['turns']:
            self.assertFalse(turn['first_idle']['run_id_present'])

    def test_invalid_idle_page_fails_before_another_read(self):
        invalid = self.page(2, False)
        rows = invalid['messages']
        problems = [
            ('wrong session', dict(invalid, session_key='other')),
            ('incomplete', dict(invalid, messages=rows[:-1])),
            ('empty', dict(invalid, messages=[])),
            ('prefix', dict(invalid, messages=[dict(rows[0], message_id='new'), *rows[1:]])),
            ('previous run', dict(invalid, messages=[rows[0], dict(rows[1], run_id='r2'), *rows[2:]])),
        ]
        for change in [dict(run_id='r1'), dict(run_id='wrong'), dict(run_id=''), dict(run_id=None),
                       dict(message_id=''), dict(message_id='2'), dict(role='user'), dict(content='m3 changed')]:
            problems.append((str(change), dict(invalid, messages=[*rows[:-1], dict(rows[-1], **change)])))
        for problem, page in problems:
            with self.subTest(problem=problem):
                pages = [self.page(1), self.page(1), page, self.page(2), self.page(2)]
                with self.assertRaises(ValueError):
                    self.replay(pages)
                self.assertEqual(len(pages), 2)

    def test_rejects_changed_ids_while_waiting_and_on_final_read(self):
        for stamped in (False, True):
            with self.subTest(stamped=stamped):
                changed = self.page(1)
                changed['messages'][0]['message_id'] = 'replacement'
                pages = [self.page(1, stamped), changed, self.page(1)]
                with self.assertRaises(ValueError):
                    self.replay(pages)
                self.assertEqual(len(pages), 1)

    def test_missing_run_id_on_final_read_is_terminal(self):
        pages = [self.page(1), self.page(1, False), self.page(1)]
        with self.assertRaises(ValueError):
            self.replay(pages)
        self.assertEqual(len(pages), 1)

    def test_missing_run_id_expires_at_original_deadline(self):
        pages = [self.page(1, False)] * 20 + [self.page(1)]
        with self.assertRaises(TimeoutError):
            self.replay(pages)
        self.assertEqual(len(pages), 1)
        self.assertEqual(self.sent, ['m0 text'])


class DraftTests(unittest.TestCase):
    def setUp(self):
        self.aleph = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.store = self.aleph / 'data/sessions/old'
        self.store.mkdir(parents=True)
        (self.store / 'messages').write_text('original')
        self.history = {'session_key': 'old', 'messages': [
            {'message_id': 'm1', 'role': 'user', 'content': 'm1 hello'},
            {'message_id': 'm2', 'role': 'assistant', 'content': 'm2 answer', 'run_id': 'r1'},
            {'message_id': 'm3', 'role': 'user', 'content': 'm3 hello'},
            {'message_id': 'm4', 'role': 'assistant', 'content': 'm4 answer', 'run_id': 'r2'}]}
        self.sessions = [dict(key='old', topic='Fixture', last_run={'run_id': 'r2'},
                              input_tokens=200, output_tokens=24)]
        self.panel = self.enterContext(patch('handoff_bench.run_panel_draft'))
        self.panel.return_value = 'HANDOFF_DRAFT {"ns":123,"visible":[4,0,4]}'

    def call(self, method, params):
        if method == 'sessions.list':
            return {'sessions': self.sessions}
        self.assertEqual((method, params['session_key']), ('chat.history', 'old'))
        return self.history

    def measure(self):
        return measure_draft(self.call, self.aleph, Path('/base/target/release/server'), self.history)

    def measure_after_pending(self, pending):
        metadata = self.store / 'metadata.json'
        temporary = self.store / '.aleph_atomic_r14.tmp'
        metadata.write_text(json.dumps(pending))
        temporary.write_text(json.dumps(self.sessions[0]))
        call = self.call
        first = True

        def delayed(method, params):
            nonlocal first
            if method == 'sessions.list' and first:
                first = False
                return {'sessions': [pending, *self.sessions[1:]]}
            if temporary.exists():
                temporary.replace(metadata)
            return call(method, params)

        with patch.object(self, 'call', delayed), patch('handoff_bench.time.sleep'):
            return self.measure()

    def test_waits_for_matching_topic_before_snapshot(self):
        self.sessions.append({'key': 'other', 'topic': 'Fixture'})
        sample = self.measure_after_pending(dict(self.sessions[0], topic='m1 hello'))
        self.assertEqual(self.panel.call_args.args[2], self.sessions[0])
        self.assertEqual(sample['visible_messages'], [4, 0, 4])

    def test_waits_for_second_usage_before_snapshot(self):
        self.measure_after_pending(dict(self.sessions[0], input_tokens=100, output_tokens=12))
        self.assertEqual(self.panel.call_args.args[2], self.sessions[0])

    def test_pending_usage_expires_before_panel(self):
        self.sessions[0].update(input_tokens=100, output_tokens=12)
        with patch('handoff_bench.time.monotonic', side_effect=range(100)), patch('handoff_bench.time.sleep'):
            with self.assertRaises(TimeoutError):
                self.measure()
        self.panel.assert_not_called()

    def test_rejects_unexpected_usage_or_run_even_if_ready_page_follows(self):
        for change in (dict(input_tokens=100), dict(output_tokens=12), dict(input_tokens=300),
                       dict(output_tokens=None), dict(last_run={'run_id': 'r1'})):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.measure_after_pending(dict(self.sessions[0], **change))
        self.panel.assert_not_called()

    def test_rejects_usage_replacement_after_snapshot(self):
        metadata = self.store / 'metadata.json'
        temporary = self.store / '.aleph_atomic_unexpected.tmp'
        metadata.write_text(json.dumps(self.sessions[0]))
        temporary.write_text(json.dumps(dict(self.sessions[0], input_tokens=300, output_tokens=36)))

        def replace(*args):
            temporary.replace(metadata)
            return self.panel.return_value

        self.panel.side_effect = replace
        with self.assertRaisesRegex(ValueError, 'files_removed, files_changed'):
            self.measure()

    def test_waits_for_fixture_after_exact_first_message_or_file_title(self):
        prefix = '界' * 59 + '🌱'
        long_seed = 'm' + '7' * 55
        for message, topic in [
            (prefix, prefix),
            (prefix + '尾', prefix + '尾'),
            (prefix + '尾', prefix + '...'),
            ('\u3000' + prefix + '尾\n', prefix + '...'),
            ('\x1c' + prefix, '\x1c' + '界' * 59 + '...'),
            (long_seed + '-0 user turn 1', long_seed + '-0 u...'),
        ]:
            with self.subTest(message=message, topic=topic):
                self.history['messages'][0]['content'] = message
                self.measure_after_pending(dict(self.sessions[0], topic=topic))
                self.assertEqual(self.panel.call_args.args[2]['topic'], 'Fixture')

    def test_rejects_near_matches_even_if_fixture_follows(self):
        prefix = '界' * 59 + '🌱'
        for message, topic in [
            (prefix, prefix + '...'),
            (prefix + '尾', prefix),
            (prefix + '尾', prefix + '…'),
            (prefix + '尾', '界' * 59 + '...'),
            (prefix + '尾', '界' * 60 + '...'),
            (prefix + '尾', prefix + '尾...'),
            ('\x1c' + prefix, prefix),
            ('\u3000', ''),
        ]:
            with self.subTest(message=message, topic=topic), self.assertRaises(ValueError):
                self.history['messages'][0]['content'] = message
                self.measure_after_pending(dict(self.sessions[0], topic=topic))
        self.panel.assert_not_called()

    def test_pending_topic_expires_before_panel(self):
        self.sessions[0]['topic'] = 'm1 hello'
        with patch('handoff_bench.time.monotonic', side_effect=range(100)), patch('handoff_bench.time.sleep'):
            with self.assertRaises(TimeoutError):
                self.measure()
        self.panel.assert_not_called()

    def test_rejects_missing_session_or_unexpected_topic(self):
        for rows in ([], [{'key': 'other', 'topic': 'Fixture'}], [{'key': 'old', 'topic': 'Fixture!'}]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                self.sessions = rows
                self.measure()
        self.panel.assert_not_called()

    def test_rejects_skipped_new_conversation(self):
        sample = self.measure()
        self.assertEqual((sample['created'], sample['messages']), (0, 4))
        for output in ('275375', 'HANDOFF_DRAFT {"ns":123,"visible":[4,4,4]}',
                       'HANDOFF_DRAFT {"ns":123,"visible":[0,0,4]}',
                       'HANDOFF_DRAFT {"ns":123,"visible":[4,0,0]}'):
            with self.subTest(output=output), self.assertRaises(ValueError):
                self.panel.return_value = output
                self.measure()

    def test_rejects_new_session(self):
        def create_session(*args):
            self.sessions.append({'key': 'other'})
            return self.panel.return_value

        self.panel.side_effect = create_session
        with self.assertRaisesRegex(ValueError, 'session_keys'):
            self.measure()

    def test_rejects_changed_history(self):
        def change_message(*args):
            self.history['messages'][0]['content'] = 'm1 changed'
            return self.panel.return_value

        self.panel.side_effect = change_message
        with self.assertRaisesRegex(ValueError, 'messages'):
            self.measure()

    def test_rejects_title_file_change_after_snapshot(self):
        metadata = self.store / 'metadata'
        metadata.write_text('Fixture')

        def change_topic(*args):
            metadata.write_text('changed')
            return self.panel.return_value

        self.panel.side_effect = change_topic
        with self.assertRaisesRegex(ValueError, 'files_changed'):
            self.measure()

    def test_reports_storage_and_restored_key_changes_without_private_values(self):
        def change_store(*args):
            (self.store / 'private-file').mkdir()
            (self.store / 'private-metadata').write_text('private-text')
            (self.store / 'messages').unlink()
            self.history['session_key'] = 'private-key'
            return self.panel.return_value

        (self.store / 'private-metadata').write_text('Fixture')
        self.panel.side_effect = change_store
        with self.assertRaises(ValueError) as raised:
            self.measure()
        for kind in ('files_added', 'files_removed', 'files_changed', 'restored_key'):
            self.assertIn(kind, str(raised.exception))
        self.assertNotIn('private', str(raised.exception))

    def test_rejects_unlisted_session_file(self):
        def write_session(*args):
            (self.store / 'extra').write_text('unexpected')
            return self.panel.return_value

        self.panel.side_effect = write_session
        with self.assertRaises(ValueError):
            self.measure()


class RunCaseTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(sys, 'path', sys.path.copy()))
        self.enterContext(patch.dict(sys.modules))
        # motion_gateway loads the S2 run.py, while native tests import S3's run.py.
        sys.modules.pop('run', None)
        sys.modules.pop('motion_gateway', None)

    def test_probe_failures_leave_redacted_evidence_without_samples(self):
        for stage, server, error in [
            ('server_path', self.root / 'private-server', FileNotFoundError),
            ('server_sha256', self.root, IsADirectoryError),
            ('machine', Path(__file__), RuntimeError),
        ]:
            out = self.root / stage
            with self.subTest(stage=stage), patch('handoff_bench.machine', side_effect=RuntimeError('private-info')):
                with self.assertRaises(error) as raised:
                    run_case(server, 'baseline', -17, out)
                if stage == 'machine':
                    self.assertEqual(str(raised.exception), 'private-info')
                result = out / 'result.json'
                self.assertTrue(result.is_file())
                raw = result.read_text()
                self.assertNotIn('private', raw)
                self.assertNotIn(str(self.root), raw)
                report = json.loads(raw)
                self.assertEqual(report['exit_code'], 1)
                self.assertEqual(report['failure_stage'], stage)
                self.assertEqual(report['error'], error.__name__)
                self.assertEqual(report['turns'], [])
                self.assertNotIn('draft', report)

    def test_baseline_respects_matrix_lock_before_starting(self):
        from handoff_matrix import exclusive
        out = self.root / 'blocked'
        with exclusive(), self.assertRaises(BlockingIOError):
            run_case(self.root / 'missing-server', 'baseline', 1, out)
        self.assertFalse(out.exists())

    def test_existing_result_is_never_overwritten(self):
        result = self.root / 'result.json'
        result.write_text('original')
        with self.assertRaises(FileExistsError):
            run_case(Path(__file__), 'baseline', -17, self.root)
        self.assertEqual(result.read_text(), 'original')


class HandoffBenchTests(unittest.TestCase):
    def test_count_follows_moves_and_separates_frontend_from_core(self):
        with tempfile.TemporaryDirectory() as root:
            base, candidate = Path(root) / 'base', Path(root) / 'candidate'

            def git(tree, *args):
                return subprocess.check_output(['git', '-C', tree, '-c', 'user.name=fixture',
                    '-c', 'user.email=fixture@example.invalid', *args], text=True).strip()

            def write(tree, name, lines):
                path = tree / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('line\n' * lines)

            write(base, 'src/gateway/mod.rs', 5)
            write(base, 'src/outside.rs', 2)
            write(base, 'interfaces/panel/App.tsx', 3)
            git(base, 'init', '-q')
            git(base, 'add', '.')
            git(base, 'commit', '-qm', 'base')
            git(base, 'clone', '-q', str(base), str(candidate))
            write(candidate, 'src/gateway/mod.rs', 1)
            (candidate / 'src/outside.rs').unlink()
            write(candidate, 'crates/moved/src/lib.rs', 4)
            write(candidate, 'shared/protocol/src/new.rs', 3)
            write(candidate, 'interfaces/panel/App.tsx', 5)
            write(candidate, 'interfaces/panel/App.test.tsx', 7)
            write(candidate, 'interfaces/panel/App.fixture.tsx', 2)
            write(candidate, 'generated/api.ts', 4)
            write(candidate, 'README.md', 1)
            git(candidate, 'add', '.')
            git(candidate, 'commit', '-qm', 'changes')
            with patch('handoff_bench.ROOT', candidate), patch('handoff_bench.BASE', git(base, 'rev-parse', 'HEAD')):
                counts = count_sources(base, [])
            self.assertEqual(counts['before']['production'], 5)
            self.assertEqual(counts['after']['production'], 6)
            self.assertEqual(counts['net'], dict(production=1, frontend=2, tests=9, generated=4))
            self.assertEqual(counts['whole_repo']['net'], 17)
            self.assertEqual(counts['legacy']['after']['production'], 17)

    def test_source_roles(self):
        for path in ('interfaces/panel/App.tsx', 'interfaces/panel/src/lib.rs',
                     'desktop/nsh-shell/src/shell_host.rs', 'shared/ui_logic/src/view.rs'):
            with self.subTest(path=path):
                self.assertEqual(source_lines(path, 'line'), {'frontend': 1})
        for path in ('interfaces/panel/a.test.ts', 'interfaces/panel/a.test.tsx',
                     'interfaces/panel/a.fixture.tsx', 'src/gateway/handoff/bench.rs', 'benches/load.rs',
                     'src/gateway/method_census.rs'):
            with self.subTest(path=path):
                self.assertEqual(source_lines(path, 'line'), {'tests': 1})
        self.assertEqual(source_lines('shared/protocol/src/types.rs', 'line'), {'production': 1})
        self.assertEqual(source_lines('interfaces/panel/App.tsx', '// @generated'), {'generated': 1})

    def test_inline_test_and_benchmark_items_stop_before_production(self):
        code = '''#[cfg(test)]
fn short() {}
fn live() {}
#[cfg(test)]
fn nested(
    arg: usize,
) {
    consume(arg);
}
#[cfg(feature = "handoff-bench")]
let timer = Timer {
    start: now(),
};
#[cfg(all(test, unix))]
mod tests;
#[test]
fn check() {}
#[cfg(not(test))]
fn after() {}
'''
        self.assertEqual(source_lines('src/a.rs', code), {'production': 3, 'tests': 16})
        self.assertEqual(source_lines('interfaces/panel/src/lib.rs', code), {'frontend': 3, 'tests': 16})

    def test_nested_test_blocks_keep_blank_lines_and_stop_at_their_own_delimiter(self):
        code = '''impl Foo {
    #[cfg(test)] fn short() {}
    #[cfg(test)]
    fn example() {
        work();

        more();
    }
    fn after() {}
}
'''
        self.assertEqual(source_lines('src/foo.rs', code), {'production': 3, 'tests': 7})

    def test_count_rejects_dirty_candidate(self):
        with tempfile.TemporaryDirectory() as root:
            base, candidate = Path(root) / 'base', Path(root) / 'candidate'

            def git(*args):
                return subprocess.check_output(['git', *args], text=True).strip()

            git('init', '-q', str(base))
            (base / 'prod.rs').write_text('fn before() {}\n')
            git('-C', str(base), 'add', 'prod.rs')
            git('-C', str(base), '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid',
                'commit', '-qm', 'fixture')
            git('clone', '-q', str(base), str(candidate))
            head = git('-C', str(base), 'rev-parse', 'HEAD')
            with patch('handoff_bench.ROOT', candidate), patch('handoff_bench.BASE', head):
                self.assertEqual(count_sources(base, [])['head'], head)
                (candidate / 'prod.rs').write_text('fn before() {}\nfn after() {}\n')
                with self.assertRaises(ValueError):
                    count_sources(base, [])
                git('-C', str(candidate), 'add', 'prod.rs')
                with self.assertRaises(ValueError):
                    count_sources(base, [])

    def test_rejects_skipped_work(self):
        user = {'id': '1', 'author': 'user', 'sha256': 'a'}
        reply = {'id': '2', 'author': 'main', 'sha256': 'b'}
        expected = [user, reply]
        check_work(expected, expected, 'run-1', 100)
        duplicate = [user, dict(reply, id='1')]
        for problem, observed, run_id, elapsed in [
            ('missing', [user], 'run-1', 100),
            ('wrong author', [user, dict(reply, author='b')], 'run-1', 100),
            ('out of order', [reply, user], 'run-1', 100),
            ('changed text', [user, dict(reply, sha256='c')], 'run-1', 100),
            ('duplicate', duplicate, 'run-1', 100),
            ('no execution', expected, None, 100),
            ('negative time', expected, 'run-1', -1),
        ]:
            with self.subTest(problem=problem), self.assertRaises(ValueError):
                check_work(expected, observed, run_id, elapsed)
        with self.assertRaises(ValueError):
            check_work(duplicate, duplicate, 'run-1', 100)

    def test_reads_actual_provider_content_and_role(self):
        observed = fingerprints([{'role': 'user', 'content': 'm1 abc'},
                                 {'role': 'assistant', 'content': [{'type': 'text', 'text': 'm2 abc'}]}])
        self.assertEqual([(r['id'], r['author']) for r in observed], [('m1', 'user'), ('m2', 'assistant')])
        self.assertEqual(observed[0]['sha256'], '94721ae880dd2e46bd036140b042bc69cc8bec3a419a0ef35cb95ec3f89e48c5')
        self.assertNotIn('abc', str(observed))

    def test_does_not_record_unrecognized_model_text_as_an_id(self):
        with self.assertRaises(ValueError):
            fingerprints([{'role': 'user', 'content': 'unexpected input'}])

    def test_counts_only_net_changes_outside_frozen_paths(self):
        files = {'src/gateway/mod.rs': {'before': {'production': 4}, 'after': {'production': 2}},
                 'src/moved.rs': {'before': {'production': 10}, 'after': {'production': 12}}}
        summary = summarize_sources(files)
        self.assertEqual(summary['before']['production'], 4)
        self.assertEqual(summary['after']['production'], 4)
        self.assertEqual(summary['net']['production'], 0)

    def test_separates_inline_tests_and_generated_files(self):
        code = 'fn run() {}\n#[cfg(test)]\nmod tests {\n    fn test() {}\n}\nfn after() {}\n'
        self.assertEqual(source_lines('src/a.rs', code), {'production': 2, 'tests': 4})
        nested = 'fn run() {\n    #[cfg(test)]\n    hook();\n    save();\n}\n'
        self.assertEqual(source_lines('src/b.rs', nested), {'production': 3, 'tests': 2})
        self.assertEqual(source_lines('src/tests.rs', code), {'tests': 6})
        self.assertEqual(source_lines('src/gen.rs', '// @generated\nfn a() {}'), {'generated': 2})


class ProviderInputTests(unittest.TestCase):
    root = Path('/fixture')
    fixture = [{'role': 'user', 'content': 'm1 abc'},
               {'role': 'assistant', 'content': 'm2 reply'},
               {'role': 'user', 'content': 'm3 next'}]
    workspace = {'role': 'user', 'content': (
        '<system-reminder>\nSave any files you create or generate in the working directory named above '
        '(`cwd=` in Runtime Environment) — use a relative path, or that directory as the base for an '
        'absolute path. Only write to a different location when the user explicitly asks for one.'
        '\n</system-reminder>')}

    def test_keeps_wrapped_user_turn_and_only_removes_workspace_directive(self):
        user, reply, _ = self.fixture
        wrapped = {'role': 'user', 'content': (
            '<system-reminder>\nThe user sent the following message:\nm3 next\n\n'
            'Please address this message and continue with your tasks.\n</system-reminder>')}
        messages = [user, reply, wrapped, self.workspace]
        body = dict(messages=messages, tools=[{'name': 'fixture'}], stream=True)
        kind, rows = provider_input(body, self.root, self.fixture, 2)
        self.assertEqual(kind, 'chat')
        self.assertEqual([(r['id'], r['author']) for r in rows],
                         [('m1', 'user'), ('m2', 'assistant'), ('m3', 'user')])
        self.assertNotIn('next', str(rows))
        for bad in [messages[:-1], [user, reply, self.workspace], [reply, user, wrapped, self.workspace],
                    [user, dict(reply, role='user'), wrapped, self.workspace],
                    [user, reply, wrapped, self.workspace, self.workspace],
                    [user, reply, wrapped, dict(self.workspace, content='<system-reminder>unexpected</system-reminder>')],
                    *[[user, reply, dict(wrapped, content=wrapped['content'].replace('m3 next', value)), self.workspace]
                      for value in ('m3 changed', 'm1 abc', 'm3 next\nm4 extra')]]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                provider_input(dict(body, messages=bad), self.root, self.fixture, 2)

    def test_title_must_reference_the_first_turn_exactly(self):
        prompt = ('Generate a concise topic title (5-10 characters, same language as the message) '
                  'for a conversation that starts with: m1 abc')
        body = dict(stream=True, messages=[{'role': 'user', 'content': prompt}],
                    system=[{'type': 'text', 'text': 'You are a title generator. Output ONLY the title, nothing else.'}])
        kind, row = provider_input(body, self.root, self.fixture, 2)
        self.assertEqual((kind, row['id'], row['author']), ('title', 'm1', 'user'))
        self.assertEqual(len(row['prompt_sha256']), 64)
        self.assertNotIn('abc', str(row))
        for bad in [dict(body, tools=[{}]), dict(body, system=[]), dict(body, messages=body['messages'] * 2),
                    dict(body, messages=[{'role': 'assistant', 'content': prompt}]),
                    dict(body, messages=[{'role': 'user', 'content': prompt.replace('abc', 'changed')}]),
                    dict(body, messages=[{'role': 'user', 'content': 'unexpected m1 abc'}])]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                provider_input(bad, self.root, self.fixture, 2)

    def test_planner_rejects_other_objectives_and_environment(self):
        os_name = 'macos' if sys.platform == 'darwin' else 'linux'
        prompt = (f'Task objective:\nm1 abc\n\nEnvironment:\nos={os_name} cwd=/fixture\n\n'
                  'Available capabilities (the ONLY ones; do not assume others):\n'
                  '(capability surface not enumerated — keep guardrails about scope, not tools)\n\n'
                  'Return the Strategy JSON now.')
        body = dict(stream=True, messages=[{'role': 'user', 'content': prompt}],
                    system=[{'type': 'text', 'text': 'You are a strategist planning a long task before any work begins.'}])
        kind, row = provider_input(body, self.root, self.fixture, 0)
        self.assertEqual((kind, row['id']), ('planner', 'm1'))
        self.assertNotIn('abc', str(row))
        for changed in [prompt.replace('abc', 'different'), prompt.replace('/fixture', '/other'), prompt + 'm3 next']:
            with self.assertRaises(ValueError):
                provider_input(dict(body, messages=[{'role': 'user', 'content': changed}]),
                               self.root, self.fixture, 0)
