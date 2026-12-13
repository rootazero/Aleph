"""Check that only the observed signed-out status counts as a QA receipt."""

import subprocess
import unittest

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


if __name__ == '__main__':
    unittest.main()
