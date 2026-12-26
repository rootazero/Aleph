"""Check that only the observed signed-out status counts as a QA receipt."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import native_login
from native_login import ProbeError, SIGNED_OUT, check_signed_out_receipt


class SignedOutReceiptTests(unittest.TestCase):
    def test_accepts_only_signed_out_text_and_empty_host_map(self):
        text_status = subprocess.CompletedProcess([], 1, b'', SIGNED_OUT)
        json_status = subprocess.CompletedProcess([], 0, b'{ "hosts": {} }\n', SIGNED_OUT)
        check_signed_out_receipt(text_status, json_output=False)
        check_signed_out_receipt(json_status, json_output=True)

    def test_rejects_wrong_exit_codes_in_both_modes(self):
        for json_output, stdout, code in (
            (False, b'', 0),
            (False, b'', -6),
            (True, b'{"hosts":{}}', 1),
            (True, b'{"hosts":{}}', -6),
        ):
            with self.subTest(json_output=json_output, code=code):
                result = subprocess.CompletedProcess([], code, stdout, SIGNED_OUT)
                with self.assertRaisesRegex(ProbeError, 'unexpected gh exit code'):
                    check_signed_out_receipt(result, json_output=json_output)

    def test_rejects_missing_or_unexpected_stderr_in_both_modes(self):
        for json_output, stdout, code in ((False, b'', 1), (True, b'{"hosts":{}}', 0)):
            for stderr in (b'', b'sandbox-exec: denied\n', SIGNED_OUT + b'PRIVATE_CANARY\n'):
                with self.subTest(json_output=json_output, stderr_length=len(stderr)):
                    result = subprocess.CompletedProcess([], code, stdout, stderr)
                    with self.assertRaisesRegex(ProbeError, '^expected the signed-out diagnostic$'):
                        check_signed_out_receipt(result, json_output=json_output)

    def test_rejects_text_mode_stdout_without_echoing_it(self):
        result = subprocess.CompletedProcess([], 1, b'PRIVATE_CANARY\n', SIGNED_OUT)
        with self.assertRaisesRegex(ProbeError, '^unexpected stdout in text mode$'):
            check_signed_out_receipt(result, json_output=False)

    def test_rejects_invalid_json_without_echoing_it(self):
        for name, stdout in (
            ('no payload', b''),
            ('invalid encoding', b'\xff'),
            ('trailing content', b'{"hosts":{}}PRIVATE_CANARY'),
            ('deeply nested payload', b'[' * 10000),
        ):
            with self.subTest(name=name):
                result = subprocess.CompletedProcess([], 0, stdout, SIGNED_OUT)
                with self.assertRaisesRegex(ProbeError, '^invalid status JSON$'):
                    check_signed_out_receipt(result, json_output=True)

    def test_rejects_nonempty_duplicate_or_invented_proof(self):
        for name, stdout in (
            ('missing hosts', b'{}'),
            ('null hosts', b'{"hosts":null}'),
            ('empty array', b'{"hosts":[]}'),
            ('host without accounts', b'{"hosts":{"github.com":[]}}'),
            ('active account', b'{"hosts":{"github.com":[{"active":true,"state":"success"}]}}'),
            ('duplicate hosts', b'{"hosts":{"github.com":[]},"hosts":{}}'),
            ('duplicate empty hosts', b'{"hosts":{},"hosts":{}}'),
            ('extra proof', b'{"hosts":{},"serverProof":{"verified":true,"scopes":"repo"}}'),
        ):
            with self.subTest(name=name):
                result = subprocess.CompletedProcess([], 0, stdout, SIGNED_OUT)
                with self.assertRaisesRegex(ProbeError, '^expected exactly an empty hosts object$'):
                    check_signed_out_receipt(result, json_output=True)


class NativeLoginReadbackTests(unittest.TestCase):
    CANARY = 'PRIVATE_CANARY'
    TARGET = {'account': 'fixture-operator', 'scopes': ['read:org']}

    def evidence(self, store='macos_keychain'):
        return {
            'status_exit_code': 0,
            'hosts': {'github.com': {
                'account': 'Fixture-Operator', 'active': True, 'state': 'success',
                'expires_at': None, 'service_scopes': ['read:org', 'gist'],
                'token_source': 'keyring', 'secure_store': store, 'plaintext_fallback': False,
            }},
        }

    def observe(self, report, platform='darwin', **target):
        return native_login.observe_login(platform, json.dumps(report).encode(), **{**self.TARGET, **target})

    def test_guided_callback_and_secret_fields_are_not_evidence(self):
        for key in ('callback', 'code', 'state_nonce', 'access_token', 'code_verifier'):
            evidence = self.evidence()
            evidence['hosts']['github.com'][key] = 'SYNTHETIC_CALLBACK_MARKER'
            with self.subTest(key=key):
                self.assertEqual(self.observe(evidence), 'invalid_redacted_evidence')

    def test_matching_claims_for_each_platform_are_only_observations(self):
        for platform, store in (
            ('darwin', 'macos_keychain'), ('linux', 'linux_secret_service'),
            ('win32', 'windows_credential_manager'),
        ):
            with self.subTest(platform=platform):
                self.assertEqual(self.observe(self.evidence(store), platform), 'matching_unverified_claims')
        self.assertEqual(self.observe(self.evidence(), 'win32'), 'secure_store_unconfirmed')
        self.assertEqual(self.observe(self.evidence(), 'unsupported'), 'unsupported_platform')

    def test_exit_zero_empty_hosts_and_wrong_targets_are_distinct(self):
        for hosts, expected in (
            ({}, 'empty_hosts'),
            ({'github.com.example': {}}, 'wrong_host'),
            ({'github.com': {}, 'enterprise.example': {}}, 'wrong_host'),
            ([], 'invalid_redacted_evidence'),
        ):
            with self.subTest(expected=expected):
                self.assertEqual(self.observe({'status_exit_code': 0, 'hosts': hosts}), expected)
        self.assertEqual(self.observe(self.evidence(), account='other-user'), 'wrong_account')
        self.assertEqual(self.observe(self.evidence(), account='bad--account'), 'invalid_target')
        self.assertEqual(self.observe(self.evidence(), scopes=[]), 'invalid_target')
        self.assertEqual(self.observe(self.evidence(), scopes=['read:org', 'read:org']), 'invalid_target')

    def test_rejects_failed_inactive_expired_insufficient_or_insecure_claims(self):
        for field, value, expected in (
            ('active', False, 'status_unsuccessful'),
            ('state', 'error', 'status_unsuccessful'),
            ('expires_at', '2000-01-01T00:00:00Z', 'expired_account'),
            ('expires_at', 'yesterday', 'invalid_redacted_evidence'),
            ('service_scopes', [], 'missing_scope'),
            ('service_scopes', ['gist'], 'missing_scope'),
            ('service_scopes', ['read:orgs'], 'missing_scope'),
            ('service_scopes', ['read:org', 'read:org'], 'invalid_redacted_evidence'),
            ('token_source', 'environment', 'secure_store_unconfirmed'),
            ('secure_store', 'unknown', 'secure_store_unconfirmed'),
            ('plaintext_fallback', True, 'secure_store_unconfirmed'),
            ('plaintext_fallback', 0, 'invalid_redacted_evidence'),
        ):
            report = self.evidence()
            report['hosts']['github.com'][field] = value
            with self.subTest(field=field, value=value):
                self.assertEqual(self.observe(report), expected)
        failed = {**self.evidence(), 'status_exit_code': 1}
        self.assertEqual(self.observe(failed), 'status_command_failed')
        self.assertEqual(self.observe({**failed, 'status_exit_code': False}), 'invalid_redacted_evidence')

    def test_raw_gh_output_duplicate_keys_and_unknown_fields_are_rejected(self):
        unexpected = self.evidence()
        unexpected['hosts']['github.com']['token'] = self.CANARY
        fixtures = (
            json.dumps(unexpected).encode(),
            b'{"hosts":{"github.com":[{"token":"PRIVATE_CANARY"}]}}',
            b'{"status_exit_code":0,"hosts":{"github.com":[{"token":"PRIVATE_CANARY"}]}}',
            b'{"status_exit_code":0,"hosts":{},"hosts":{}}',
            b'{"status_exit_code":0,"hosts":{"github.com":{},"github.com":{}}}',
            b'{"status_exit_code":0,"hosts":{},"raw":"PRIVATE_CANARY"}',
            b'{"status_exit_code":0,"hosts":{}} PRIVATE_CANARY',
            b' ' * 4097,
            b'\xff',
        )
        for payload in fixtures:
            with self.subTest(length=len(payload)):
                observation = native_login.observe_login('darwin', payload, **self.TARGET)
                self.assertEqual(observation, 'invalid_redacted_evidence')
                self.assertNotIn(self.CANARY, observation)

    def test_native_does_not_read_stdin_implicitly_or_when_interactive(self):
        for evidence_flag, expected in (
            ([], 'redacted_evidence_not_supplied'),
            (['--evidence-stdin'], 'redacted_evidence_not_supplied'),
        ):
            with self.subTest(evidence_flag=evidence_flag), tempfile.TemporaryDirectory() as tmp:
                stdin = mock.Mock()
                stdin.isatty.return_value = True
                out = Path(tmp) / 'receipt'
                with redirect_stdout(io.StringIO()), mock.patch.object(sys, 'stdin', stdin):
                    status = native_login.main([
                        '--native', '--binary', sys.executable, '--out', str(out),
                        '--account', self.TARGET['account'], '--require-scope', *self.TARGET['scopes'],
                        *evidence_flag,
                    ])
                stdin.buffer.read.assert_not_called()
                self.assertEqual(status, 2)
                receipt = json.loads((out / 'native-login.json').read_text())
                self.assertEqual(receipt['observation'], expected)

    def test_native_cli_writes_redacted_unverifiable_receipt_without_running_gh(self):
        report = self.evidence()
        report['hosts']['github.com']['token'] = self.CANARY
        stdin = io.TextIOWrapper(io.BytesIO(json.dumps(report).encode()))
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / 'receipt'
            with redirect_stdout(io.StringIO()) as stdout, mock.patch.object(sys, 'stdin', stdin), \
                    mock.patch.object(native_login.subprocess, 'run') as run:
                status = native_login.main([
                    '--native', '--binary', sys.executable, '--out', str(out), '--evidence-stdin',
                    '--account', self.TARGET['account'], '--require-scope', *self.TARGET['scopes'],
                ])
            run.assert_not_called()
            self.assertEqual(status, 2)
            receipt = (out / 'native-login.json').read_text()
            self.assertEqual(json.loads(stdout.getvalue()), json.loads(receipt))
            for value in (self.CANARY, self.TARGET['account'], *self.TARGET['scopes'], sys.executable, str(out)):
                self.assertNotIn(value, receipt)
            self.assertEqual(json.loads(receipt)['acceptance'], 'unverifiable')
            self.assertEqual(json.loads(receipt)['observation'], 'invalid_redacted_evidence')
            self.assertFalse(json.loads(receipt)['binary']['executed'])


if __name__ == '__main__':
    unittest.main()
