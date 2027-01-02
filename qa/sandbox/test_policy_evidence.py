import asyncio
from contextlib import ExitStack, redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from policy_evidence import PolicyJournal, classify_tool, inspect_policy

BUILD = {name + '_sha256': 'a' * 64 for name in ('server', 'provider', 'provider_manifest')}
TURN = dict(group=1, instance=1, origin='gateway_panel', attempt=1, request=1,
            tier='full', denied_by=None, scenario='policy')


def prepared(out):
    journal = PolicyJournal(out)
    journal.emit('prepare', 'start', first_install=True)
    journal.emit('prepare', 'complete', build=BUILD)
    journal.emit('attempt', 'start', **TURN)
    return journal


def complete_attempt(journal, turn):
    journal.emit('request', 'start', **turn)
    journal.emit('request', 'complete', **turn)
    journal.emit('attempt', 'complete', **turn)


def cleanup(journal, **context):
    journal.emit('cleanup', 'start', **context)
    journal.emit('cleanup', 'complete', **context)


def request_only(out):
    journal = prepared(out)
    complete_attempt(journal, TURN)
    cleanup(journal)
    journal.finish(dict(status='complete', build=BUILD, scope='gateway_only', turns=[]))


class PolicyEvidenceTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.out = Path(root.name)
        self.log = self.out / 'policy.events.jsonl'
        self.receipt = self.out / 'policy.json'
        self.output = io.StringIO()
        self.enterContext(redirect_stdout(self.output))

    def test_killed_writer_keeps_complete_lines(self):
        out = self.out
        code = '''from test_policy_evidence import prepared, TURN, Path, sys
import time
journal = prepared(Path(sys.argv[1]))
journal.emit('request', 'start', **TURN)
print('ready', flush=True)
time.sleep(60)
'''
        with subprocess.Popen([sys.executable, '-B', '-c', code, str(out)], cwd=Path(__file__).parent,
                              text=True, stdout=subprocess.PIPE) as child:
            try:
                self.assertEqual(child.stdout.readline().strip(), 'ready')
            finally:
                child.kill()
                child.wait(timeout=10)
        original = self.log.read_bytes()
        self.assertEqual([json.loads(line)['seq'] for line in original.splitlines()], [1, 2, 3, 4, 5])
        self.assertNotEqual(inspect_policy(out), 0)
        with self.log.open('ab') as file:
            file.write(b'{"secret":')
        self.assertNotEqual(inspect_policy(out), 0)
        for token in ('truncated', 'gateway_panel', 'request', 'unfinished'):
            self.assertIn(token, self.output.getvalue())
        self.assertNotIn('secret', self.output.getvalue())

    def test_exclusive_output(self):
        code = """from policy_evidence import PolicyJournal, Path
import sys
print('ready', flush=True)
sys.stdin.readline()
try:
    journal = PolicyJournal(Path(sys.argv[1]))
except FileExistsError:
    sys.exit(2)
journal.finish({'status': 'failed'})
"""
        with ExitStack() as stack:
            children = [stack.enter_context(subprocess.Popen(
                [sys.executable, '-B', '-c', code, str(self.out)], cwd=Path(__file__).parent,
                text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)) for _ in range(2)]
            for child in children:
                self.assertEqual(child.stdout.readline().strip(), 'ready')
            for child in children:
                child.stdin.write('go\n')
                child.stdin.flush()
            self.assertEqual(sorted(child.wait(timeout=10) for child in children), [0, 2])
        original = self.log.read_bytes()
        with self.assertRaises(FileExistsError):
            PolicyJournal(self.out)
        first_bytes = self.log.read_bytes()
        self.assertEqual(first_bytes, original)
        self.log.unlink()
        with self.assertRaises(FileExistsError):
            PolicyJournal(self.out)
        self.assertFalse(self.log.exists())
        self.receipt.unlink()
        (self.out / 'policy.json.tmp').touch()
        with self.assertRaises(FileExistsError):
            PolicyJournal(self.out)

    def test_private_nested_failures(self):
        secret = 'C:/private/token=LeakMarker'
        journal = prepared(self.out)
        error = TimeoutError(secret)
        error.__cause__ = RuntimeError(secret)
        nested = ValueError(secret)
        for _ in range(8):
            nested = ExceptionGroup(secret, [nested])
        group = ExceptionGroup(secret, [error, error, nested] + [ValueError(secret) for _ in range(20)])
        journal.emit('tool', 'complete', tool='success', **TURN)
        seq = journal.emit('history', 'failed', error=group, path=secret, **TURN)
        journal.emit('attempt', 'failed', error=error, **TURN)
        journal.emit('cleanup', 'failed', error=RuntimeError(secret))
        journal.emit('group', 'cancelled', error=asyncio.CancelledError(secret))
        journal.finish({'status': 'complete', 'failure': secret, secret: secret, 'build': {'server_sha256': secret},
                        'turns': [{'origin': secret, 'run_id': secret, 'effects': secret, 'tool_sent': secret}],
                        'unbound_refusals': {secret: [secret]}, 'desktop_tcp_samples': [secret]})
        self.assertNotEqual(inspect_policy(self.out), 0)
        data = json.loads(self.receipt.read_bytes())
        self.assertEqual(data['status'], 'failed')
        self.assertEqual(data['first_failure']['seq'], seq)
        self.assertEqual(data['first_failure']['code'], 'timeout')
        self.assertEqual(data['accompanying'], [])
        self.assertTrue(data['cleanup'] and data['cancellations'])
        lines = self.log.read_bytes().splitlines(keepends=True)
        for line in lines:
            self.assertLessEqual(len(line), 4096)
        event = json.loads(lines[seq-1])
        self.assertTrue(event['truncated'])
        self.assertEqual(len(event['errors']), 16)
        self.assertEqual(event['errors'].count('timeout'), 1)
        all_outputs = self.output.getvalue() + ''.join(p.read_text() for p in self.out.iterdir())
        self.assertNotIn(secret, all_outputs)

    def test_complete_receipt_requires_matching_business_events(self):
        import hashlib
        from types import SimpleNamespace
        from policy_evidence import _encode
        from test_shell_interaction import policy_peers, probe

        with policy_peers(), patch.object(probe, 'build_evidence', return_value=BUILD), \
                patch('nsh_desktop_ipc_smoke.desktop_network_listeners', return_value=0):
            self.assertEqual(probe.policy(SimpleNamespace(out=self.out, binary=Path(__file__), gateway_only=False)), 0)
        original, receipt = self.log.read_bytes(), self.receipt.read_bytes()
        for change in ('tool', 'history', 'file_check', 'listeners', 'approval_query', 'turns', 'live_changes',
                       'unbound_refusals', 'approval_checks', 'desktop_tcp_samples', 'effects'):
            with self.subTest(change=change):
                rows = [json.loads(line) for line in original.splitlines()]
                data = json.loads(receipt)
                if change == 'turns':
                    data[change][0]['tool_sent'] = not data[change][0]['tool_sent']
                elif change in ('approval_checks', 'live_changes', 'unbound_refusals'):
                    data[change]['desktop_ipc'].pop()
                elif change == 'desktop_tcp_samples':
                    data[change].pop()
                elif change == 'effects':
                    data[change] += 1
                elif change == 'tool':
                    for row in rows:
                        if row.get('tool') == 'success':
                            row['tool'] = 'invalid_json'
                else:
                    item = next(r for r in rows if r['stage'] == change and r['state'] == 'complete')
                    item['effects' if change == 'file_check' else 'count'] = int(change in ('listeners', 'file_check'))
                # Recompute both digests so the business checks must detect the inconsistency.
                body = b''.join(map(_encode, rows[:-1]))
                data['events_sha256'] = hashlib.sha256(body).hexdigest()
                rows[-1]['receipt_sha256'] = hashlib.sha256(_encode(data)).hexdigest()
                self.log.write_bytes(body + _encode(rows[-1]))
                self.receipt.write_bytes(_encode(data))
                self.assertNotEqual(inspect_policy(self.out), 0)

    def test_inspect_rejects_inconsistent_receipts(self):
        out = self.out
        from test_shell_interaction import policy_peers, probe
        from types import SimpleNamespace
        with policy_peers(), patch.object(probe, 'build_evidence', return_value=BUILD):
            self.assertEqual(probe.policy(SimpleNamespace(out=out, binary=Path(__file__), gateway_only=True)), 0)
        original = self.log.read_bytes()
        receipt = self.receipt.read_bytes()
        self.assertEqual(inspect_policy(out), 0)
        self.assertEqual(self.log.read_bytes(), original)
        self.assertEqual(self.receipt.read_bytes(), receipt)
        for key, value in [('seq', 42), ('version', 99), ('run', 'b'*32), ('stage', 'secret'),
                           ('attempt', 2), ('request', 3), ('state', 'failed'), ('instance', 3)]:
            with self.subTest(key=key):
                rows = original.splitlines(keepends=True)
                rows[4] = json.dumps({**json.loads(rows[4]), key: value}).encode() + b'\n'
                self.log.write_bytes(b''.join(rows))
                self.assertNotEqual(inspect_policy(out), 0)
        for content in (original[:-1], original + b'{', original.replace(b'\n', b'\n{\n', 1), b''):
            self.log.write_bytes(content)
            self.assertNotEqual(inspect_policy(out), 0)
        self.log.write_bytes(original)
        for key, value in [('status', 'failed'), ('attempts', []), ('effects', 5), ('run', 'b'*32)]:
            self.receipt.write_text(json.dumps({**json.loads(receipt), key: value}))
            self.assertNotEqual(inspect_policy(out), 0)
        self.log.unlink()
        self.receipt.write_text('{"status":"complete"}')
        self.assertNotEqual(inspect_policy(out), 0)
        self.assertIn('missing_events', self.output.getvalue())
        self.assertNotIn('secret', self.output.getvalue())

    def test_record_failure_stops_emission_and_allows_failed_receipt(self):
        journal = prepared(self.out)
        with patch.object(journal._file, 'flush', side_effect=OSError('secret')):
            with self.assertRaises(OSError):
                journal.emit('request', 'start', **TURN)
        with self.assertRaises(OSError):
            journal.emit('request', 'complete', **TURN)
        journal.finish({'status': 'complete'})
        self.assertEqual(json.loads(self.receipt.read_bytes())['failure'], 'recording_failed')
        self.assertNotEqual(inspect_policy(self.out), 0)

    def test_publish_does_not_replace(self):
        journal = PolicyJournal(self.out)
        self.receipt.write_bytes(b'original')
        with self.assertRaises(FileExistsError):
            journal.finish({'status': 'failed'})
        self.assertEqual(self.receipt.read_bytes(), b'original')

    def test_classify_tool(self):
        cases = [(None, 'missing_block'), ([], 'invalid_block'), ({'is_error': True}, 'tool_error'),
                 ({}, 'missing_content'), ({'content': []}, 'invalid_content')]
        for value, code in [('x'*65537, 'oversized_content'), ('{', 'invalid_json'), ('[]', 'non_object'),
                            ('{}', 'missing_success'), ('{"success":1}', 'invalid_success'),
                            ('{"success":false}', 'failure'), ('{"success":true}', 'success')]:
            cases.append(({'content': value}, code))
        for block, expected in cases:
            self.assertEqual(classify_tool(block), expected)

    def test_request_only_gateway_cannot_claim_success(self):
        request_only(self.out)
        self.assertEqual(json.loads(self.receipt.read_bytes())['failure'], 'incomplete')
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.assertEqual(json.loads(self.output.getvalue())['result'], 'failed')

    def test_incomplete_dual_scope_cannot_claim_success(self):
        journal = prepared(self.out)
        complete_attempt(journal, TURN)
        cleanup(journal)
        evidence = dict(status='complete', scope='dual_transport', build=BUILD)
        journal.finish(evidence)
        self.assertEqual(evidence['status'], 'failed')
        self.assertNotEqual(inspect_policy(self.out), 0)

    def test_interleaved_origins_and_legacy_receipt(self):
        journal = prepared(self.out)
        desktop = dict(TURN, origin='desktop_ipc')
        warm = dict(TURN, attempt=2, request=2, scenario='approval', tier='ask')
        journal.emit('attempt', 'start', **desktop)
        complete_attempt(journal, TURN)
        journal.emit('attempt', 'start', **warm)
        complete_attempt(journal, desktop)
        complete_attempt(journal, warm)
        cleanup(journal)
        row = dict(origin='desktop_ipc', tier='full', denied_by=None, effects=1, prompts=0,
                   tool_sent=True, slash_requested=False, run_id='ba43330a-d0be-4458-8826-163f9f65bcb4')
        original = dict(status='complete', scope='dual_transport', build=BUILD, turns=[row],
                        desktop_tcp_samples=[0], native_consent='not_measured', shortcut_dispatch='not_observed',
                        live_changes={'desktop_ipc': [row]}, unbound_refusals={'desktop_ipc': ['install']},
                        approval_checks={'desktop_ipc': [row]}, effects=1, prompts=0, denied_effects=0,
                        desktop_network_listeners=0)
        journal.finish(original.copy())
        receipt = json.loads(self.receipt.read_bytes())
        original.update(status='failed', failure='incomplete')
        for key, value in original.items():
            self.assertEqual(receipt[key], value)
        self.assertEqual([item['temperature'] for item in receipt['attempts']], ['cold', 'cold', 'warm'])
        self.assertNotEqual(inspect_policy(self.out), 0)

    def test_invalid_line_does_not_change_last_complete_attempt(self):
        request_only(self.out)
        lines = self.log.read_bytes().splitlines(keepends=True)
        lines[6] = json.dumps({**json.loads(lines[6]), 'extra': 'secret'}).encode() + b'\n'
        self.log.write_bytes(b''.join(lines))
        self.assertNotEqual(inspect_policy(self.out), 0)
        report = json.loads(self.output.getvalue())
        self.assertEqual(report['complete_lines'], 6)
        self.assertEqual(report['last']['gateway_panel']['stage'], 'request')
        self.assertEqual(len(report['unfinished']), 1)

    def test_bad_enums_and_untrusted_fields_are_never_echoed(self):
        journal = PolicyJournal(self.out)
        journal.emit('prepare', 'failed', error=RuntimeError('desktop_startup_failed'),
                     scenario='secret', origin='secret', request='secret', code='secret')
        journal.finish({'failure': 'desktop_startup_failed'})
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.assertEqual(json.loads(self.receipt.read_bytes())['failure'], 'desktop_startup_failed')
        self.assertNotIn('secret', self.log.read_text() + self.receipt.read_text() + self.output.getvalue())

    def test_duplicate_json_fields_are_ambiguous(self):
        request_only(self.out)
        original = self.log.read_bytes()
        self.log.write_bytes(original.replace(b'{', b'{"version":42,', 1))
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.log.write_bytes(original)
        self.receipt.write_bytes(b'{"status":"failed",' + self.receipt.read_bytes()[1:])
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.assertEqual(classify_tool({'content': '{"success":false,"success":true}'}), 'invalid_json')

    def test_cleanup_or_cancellation_alone_blocks_success(self):
        for stage, state in [('cleanup', 'failed'), ('group', 'cancelled')]:
            out = self.out / stage
            journal = prepared(out)
            complete_attempt(journal, TURN)
            journal.emit(stage, state)
            cleanup(journal)
            evidence = dict(status='complete', scope='gateway_only', build=BUILD)
            journal.finish(evidence)
            self.assertEqual(evidence['status'], 'failed')
            self.assertIsNone(evidence['first_failure'])
            self.assertNotEqual(inspect_policy(out), 0)

    def test_error_budget_is_shared_by_attempt_and_preserves_known_count(self):
        journal = prepared(self.out)
        errors = [ValueError('private') for _ in range(20)]
        seq = journal.emit('history', 'failed', error=ExceptionGroup('private', errors[:10]), **TURN)
        journal.emit('attempt', 'failed', error=ExceptionGroup('private', errors), **TURN)
        journal.finish({'status': 'failed'})
        rows = [json.loads(line) for line in self.log.read_bytes().splitlines()]
        self.assertEqual(len(rows[seq-1]['errors']) + len(rows[seq]['errors']), 16)
        self.assertEqual(rows[seq]['error_count'], 20)
        self.assertTrue(rows[seq]['truncated'])

    def test_success_requires_every_request_and_run_cleanup(self):
        for missing in ('second_request', 'cleanup', 'only_group_cleanup'):
            with self.subTest(missing=missing):
                out = self.out / missing
                journal = prepared(out)
                complete_attempt(journal, TURN)
                if missing == 'second_request':
                    second = dict(TURN, attempt=2, request=2)
                    journal.emit('attempt', 'start', **second)
                    journal.emit('attempt', 'complete', **second)
                    cleanup(journal)
                elif missing == 'only_group_cleanup':
                    cleanup(journal, group=1)
                evidence = dict(status='complete', scope='gateway_only', build=BUILD)
                journal.finish(evidence)
                self.assertEqual(evidence['status'], 'failed')
                self.assertNotEqual(inspect_policy(out), 0)

    def test_propagation_preserves_distinct_exceptions_of_same_type(self):
        journal = prepared(self.out)
        first, second, third = (TimeoutError('private') for _ in range(3))
        first_seq = journal.emit('history', 'failed', error=first, **TURN)
        journal.emit('attempt', 'failed', error=first, **TURN)
        other = dict(TURN, origin='desktop_ipc')
        journal.emit('attempt', 'start', **other)
        second_seq = journal.emit('history', 'failed', error=second, **other)
        journal.emit('attempt', 'failed', error=second, **other)
        group = ExceptionGroup('private', [first, second])
        outer = journal.emit('group', 'failed', group=1, error=group)
        mixed = journal.emit('verify', 'failed', error=ExceptionGroup('private', [group, third]))
        evidence = {'status': 'failed'}
        journal.finish(evidence)
        self.assertEqual(evidence['first_failure']['seq'], first_seq)
        self.assertEqual([(item['seq'], item['code']) for item in evidence['accompanying']],
                         [(second_seq, 'timeout'), (mixed, 'timeout')])
        rows = [json.loads(line) for line in self.log.read_bytes().splitlines()]
        self.assertEqual(rows[outer-1]['propagated_from'], [first_seq, second_seq])
        self.assertEqual(rows[outer-1]['errors'], [])
        self.assertEqual(rows[mixed-1]['errors'], ['timeout'])
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.assertEqual(json.loads(self.output.getvalue())['result'], 'failed')

    def test_attempt_number_must_increase_even_on_new_instance(self):
        journal = prepared(self.out)
        complete_attempt(journal, TURN)
        later = dict(TURN, attempt=3, request=2)
        journal.emit('attempt', 'start', **later)
        complete_attempt(journal, later)
        with self.assertRaises(OSError):
            journal.emit('attempt', 'start', **dict(TURN, attempt=2, instance=2))
        journal.finish({'status': 'failed'})

    def test_reject_nonfinite_json_constants(self):
        for token in ('NaN', 'Infinity', '-Infinity'):
            with self.subTest(token=token):
                block = {'content': '{"success":true,"extra":' + token + '}'}
                self.assertEqual(classify_tool(block), 'invalid_json')

    def test_propagating_truncated_group_does_not_recount_omitted_members(self):
        journal = prepared(self.out)
        group = ExceptionGroup('private', [TimeoutError() for _ in range(20)])
        seq = journal.emit('attempt', 'failed', error=group, **TURN)
        outer = journal.emit('group', 'failed', group=1, error=group)
        evidence = {'status': 'failed'}
        journal.finish(evidence)
        self.assert_propagation(evidence, seq, outer, 'timeout', ['timeout'] * 16)

    def check_propagation(self, error, propagated, expected_code, expected_errors):
        journal = prepared(self.out)
        first = journal.emit('history', 'failed', error=error, **TURN)
        outer = journal.emit('attempt', 'failed', error=propagated, **TURN)
        evidence = {'status': 'failed'}
        journal.finish(evidence)
        return self.assert_propagation(evidence, first, outer, expected_code, expected_errors)

    def assert_propagation(self, evidence, first, outer, expected_code, expected_errors):
        rows = self.log.read_bytes().splitlines()
        source, target = (json.loads(rows[n-1]) for n in (first, outer))
        self.assertEqual(source['errors'], expected_errors)
        self.assertEqual(evidence['accompanying'], [])
        self.assertEqual(target['propagated_from'], [first])
        self.assertEqual(target['code'], expected_code)
        self.assertEqual(target['errors'], [])
        self.assertNotEqual(inspect_policy(self.out), 0)
        self.assertEqual(json.loads(self.output.getvalue())['result'], 'failed')
        return source

    def test_fully_truncated_group_propagates_once(self):
        error = TimeoutError('private')
        for _ in range(4):
            error = ExceptionGroup('private', [error])
        source = self.check_propagation(error, error, 'unknown', [])
        self.assertTrue(source['truncated'])

    def test_propagated_member_uses_its_own_classification(self):
        disconnected = ConnectionError('private')
        group = ExceptionGroup('private', [TimeoutError(), disconnected])
        source = self.check_propagation(group, disconnected, 'disconnected', ['timeout', 'disconnected'])
        self.assertEqual(source['code'], 'timeout')
