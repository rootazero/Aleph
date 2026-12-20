"""Run the qualification CLI in an isolated Git checkout with a libtest fixture."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from handoff_matrix import CHECKS, checksum


REQUEST_TESTS = (
    'context::compact::request::tests::handoff_history_isolated_through_render_and_retry',
    'context::compact::request::tests::handoff_preflight_condenses_only_the_screened_middle_and_screens_the_summary',
    'context::compact::request::tests::handoff_window_fits_exactly_at_required_prompt_cost',
)
LIB = '''gateway::handoff::tests::transfer_is_ordered_and_scoped session::projection::tests::row
    gateway::session_store::handoff_cas::claim gateway::session_store::directory_cas::race
    gateway::handoff::tests::handoff_admission::switch gateway::method_visibility::tests::scope
    gateway::method_census::rpc routing::session_key::tests::dm gateway::history::copy::rollback'''
BIN = 'server_init::tests::handoff_admission_real_send_rejects_stale_before_registration_and_accepts_current'
LIVE = '''ordinary_control long_history_control long_history_handoff handoff legacy_origin_cannot_switch
    stale_writer_and_reconnect permission_control permission_revoked_on_handoff clear_before_late_result
    clear_discards_queued_message send_after_clear_while_old_model_is_held clear_after_handoff'''


class CheckTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.qa = self.root / 'qa/nsh_s3_chat'
        self.qa.mkdir(parents=True)
        for name in ('handoff_checks', 'handoff_matrix', 'handoff_bench', 'handoff_sampling',
                     'handoff_trace', 'fixture_provider'):
            shutil.copy(Path(__file__).with_name(name + '.py'), self.qa)
        self.suite('live', LIVE)
        self.suite('lifecycle', 'lifecycle_and_channel_isolation')
        self.executable('cargo', '''import json, os, sys
for name, exe in ([('aleph-server', 'server')] if 'build' in sys.argv else
                  [('aleph-server', 'bin'), ('alephcore', 'lib')]):
    print(json.dumps(dict(reason='compiler-artifact', target=dict(name=name),
                          profile=dict(test='test' in sys.argv), executable=os.path.abspath(exe))))
''')
        self.executable('server', 'pass')
        for name, tests in [('lib', LIB + ' ' + ' '.join(REQUEST_TESTS)), ('bin', BIN)]:
            self.executable(name, f'''import sys, os
tests = {tests.split()!r}
mode = os.getenv('MODE')
if mode in tests: tests[tests.index(mode)] += '_renamed'
if '--list' in sys.argv:
    for test in tests: print(test + ': test')
    sys.exit()
ran = [t for t in tests if t in sys.argv]
if mode == 'missing': ran.pop()
if mode == 'zero': ran.clear()
for test in ran: print('test ' + test + ' ... ok')
print(f'test result: ok. {{len(ran)}} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s')
sys.exit(int(mode == 'failure'))
''')
        self.git('init', '-q')
        self.git('add', '.')
        self.git('-c', 'user.email=test@example.org', '-c', 'user.name=test', 'commit', '-qm', 'fixture')

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, text=True).strip()

    def executable(self, name, source):
        path = self.root / name
        path.write_text('#!/usr/bin/env python3\n' + source)
        path.chmod(0o755)

    def suite(self, name, tests):
        source = '''import os, unittest
B = Provider = Turn = check_history = connect = conversation = model_agent = model_rows = None
class LiveTests(unittest.TestCase):
    def setUp(self):
        self.assertEqual(os.environ['ALEPH_TEST_SERVER'], os.path.abspath('server'))
        if os.getenv('MODE') == 'skip': self.skipTest('private payload')
        if os.getenv('MODE') == 'partial' and self._testMethodName == 'test_handoff': self.skipTest('private payload')
        if os.getenv('MODE') == 'tamper':
            with open(os.environ['CHANGE_LOG'], 'w') as stream: stream.write('old data')
'''
        (self.qa / f'test_handoff_{name}.py').write_text(source + ''.join(
            f'    def test_{test}(self): pass\n' for test in tests.split()))

    def collect(self, *, mode='', reuse=None, strategy='gateway::history::copy', variant='A', reject=False, extra=()):
        out = Path(tempfile.mkdtemp(dir=self.root.parent))
        self.addCleanup(shutil.rmtree, out)
        out = out / 'run'
        command = [sys.executable, '-B', str(self.qa / 'handoff_checks.py'), '--out', str(out),
                   '--strategy', strategy, '--variant', variant, *extra, *(['--reuse', str(reuse)] if reuse else ['--build'])]
        p = subprocess.run(command, cwd=self.root, capture_output=True, text=True,
                           env=dict(os.environ, MODE=mode, PATH=str(self.root) + os.pathsep + os.environ['PATH'],
                                    CHANGE_LOG=str(out / 'alephcore.json'), PYTHONDONTWRITEBYTECODE='1'))
        self.assertEqual(p.returncode == 0, not reject, p.stderr)
        self.assertEqual((out / 'checks.json').exists(), not reject)
        return out

    def test_matrix_and_receipts_match_the_actual_artifacts(self):
        build = self.collect() / 'build.json'
        out = self.collect(reuse=build)
        checks = json.loads((out / 'checks.json').read_text())
        self.assertEqual(checks['commit'], self.git('rev-parse', 'HEAD'))
        self.assertEqual(checks['server_sha256'], checksum(self.root / 'server'))
        self.assertEqual(checks['passed'], dict.fromkeys(CHECKS, True))
        for key in CHECKS:
            self.assertTrue(checks['evidence'][key])
            for row in checks['evidence'][key]:
                self.assertTrue(row['tests'])
                self.assertTrue(row['command'])
                self.assertEqual(row['sha256'], checksum(out / row['log']))
        self.assertIn('gateway::history::copy::rollback', checks['evidence']['strategy'][0]['tests'])
        for name in REQUEST_TESTS:
            self.assertIn(name, checks['evidence']['projection'][0]['tests'])

    def test_rejects_renamed_request_tests(self):
        for name in REQUEST_TESTS:
            with self.subTest(name=name):
                self.collect(mode=name, reject=True)

    def test_rejects_incomplete_or_unsuccessful_runs(self):
        for mode in ('failure', 'zero', 'missing', 'skip', 'partial', 'tamper'):
            with self.subTest(mode=mode):
                self.collect(mode=mode, reject=True)
        self.collect(strategy='gateway::history::cop', reject=True)
        nested = 'gateway::handoff::tests::handoff_admission::switch'
        out = self.collect(extra=['--strategy', nested])
        checks = json.loads((out / 'checks.json').read_text())
        self.assertIn(nested, checks['evidence']['strategy'][0]['tests'])
        self.collect(extra=['--strategy', nested + '_missing'], reject=True)
        self.collect(strategy='gateway::history::copy::rollback')
        for suite, names in [('live', 'handoff'), ('lifecycle', 'lifecycle'), ('lifecycle', 'channel_isolation')]:
            self.suite('live', LIVE)
            self.suite(suite, names)
            self.git('-c', 'user.email=test@example.org', '-c', 'user.name=test', 'commit', '-qam', 'missing tests')
            self.collect(reject=True)

    def test_rejects_stale_build_and_mismatched_strategy_or_variant(self):
        build = self.collect() / 'build.json'
        self.collect(reuse=build, variant='B', reject=True)
        self.collect(reuse=build, strategy='gateway::history::copy::rollback', reject=True)
        record = json.loads(build.read_text())
        for binary in record['binaries'].values():
            original = binary['sha256']
            binary['sha256'] = '0' * 64
            build.write_text(json.dumps(record))
            self.collect(reuse=build, reject=True)
            binary['sha256'] = original
        command = record['binaries']['server'].pop('command')
        build.write_text(json.dumps(record))
        self.collect(reuse=build, reject=True)
        record['binaries']['server']['command'] = command
        build.write_text(json.dumps(record))
        self.git('-c', 'user.email=test@example.org', '-c', 'user.name=test', 'commit', '--allow-empty', '-qm', 'new')
        self.collect(reuse=build, reject=True)
        self.executable('server', 'print(1)')
        self.collect(reject=True)
