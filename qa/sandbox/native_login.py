"""Check redacted login claims or read isolated macOS and gh signed-out state."""

import ctypes
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from native_receipt import ReceiptParser, add_modes, identify_binary, write_receipt


STATUS_ARGS = ('auth', 'status', '--active', '--no-refresh', '--hostname', 'github.com')
SIGNED_OUT = b'You are not logged into any GitHub hosts. To log in, run: gh auth login\n'
SANDBOX = Path('/usr/bin/sandbox-exec')
MACOS_PROFILE = '''(version 1)
(allow default)
(deny network*)
(deny mach-lookup)
(deny mach-register)
(deny process-fork)
(deny process-exec (require-not (literal (param "GH"))))
(deny file-write*)
(deny file-read* (subpath (param "REAL_HOME")) (subpath "/Users")
    (subpath "/private/var/root") (subpath "/Library/Keychains") (subpath "/.config"))
'''


class ProbeError(RuntimeError):
    pass


def check_signed_out_receipt(result, *, json_output):
    """Check the signed-out observation without exposing any process output."""
    if result.returncode != (0 if json_output else 1):
        raise ProbeError('unexpected gh exit code')
    if result.stderr != SIGNED_OUT:
        raise ProbeError('expected the signed-out diagnostic')
    if not json_output:
        if result.stdout:
            raise ProbeError('unexpected stdout in text mode')
        return

    # Preserve object pairs so duplicate keys or an empty array cannot pass.
    try:
        report = json.loads(result.stdout, object_pairs_hook=tuple)
    except (ValueError, RecursionError):
        raise ProbeError('invalid status JSON') from None
    if report != (('hosts', ()),):
        raise ProbeError('expected exactly an empty hosts object')


def check_missing_keychain(path):
    """Query public status for an explicit, absent test keychain."""
    security = ctypes.CDLL('/System/Library/Frameworks/Security.framework/Security')
    foundation = ctypes.CDLL('/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation')
    security.SecKeychainOpen.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
    security.SecKeychainOpen.restype = ctypes.c_int32
    security.SecKeychainGetStatus.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
    security.SecKeychainGetStatus.restype = ctypes.c_int32
    foundation.CFRelease.argtypes = [ctypes.c_void_p]
    foundation.CFRelease.restype = None

    keychain = ctypes.c_void_p()
    if security.SecKeychainOpen(os.fsencode(path), ctypes.byref(keychain)) != 0 or not keychain:
        raise ProbeError('could not open the explicit test keychain reference')
    try:
        flags = ctypes.c_uint32()
        err_sec_no_such_keychain = -25294
        if security.SecKeychainGetStatus(keychain, ctypes.byref(flags)) != err_sec_no_such_keychain:
            raise ProbeError('expected the OS to report the test keychain absent')
    finally:
        foundation.CFRelease(keychain)


def run_self_test():
    if sys.platform != 'darwin' or not SANDBOX.is_file():
        raise ProbeError('macOS sandbox-exec is required for offline isolation')

    import pwd

    installed = shutil.which('gh')
    if not installed:
        raise ProbeError('installed gh was not found')
    gh = Path(installed).resolve(strict=True)
    real_home = Path(pwd.getpwuid(os.getuid()).pw_dir).resolve()
    command = [str(SANDBOX), '-D', f'GH={gh}', '-D', f'REAL_HOME={real_home}',
               '-p', MACOS_PROFILE, str(gh), *STATUS_ARGS]
    with tempfile.TemporaryDirectory(prefix='aleph-gh-status-', dir='/private/tmp') as temp_dir:
        for label, env in (
            ('empty environment', {}),
            ('isolated HOME and GH_CONFIG_DIR', {'HOME': f'{temp_dir}/explicit-home',
                                                 'GH_CONFIG_DIR': f'{temp_dir}/explicit-home/gh'}),
        ):
            home = Path(env.get('HOME', f'{temp_dir}/empty-env'))
            home.mkdir()
            test_keychain = home / 'absent.keychain-db'
            check_missing_keychain(test_keychain)
            for json_output in (False, True):
                args = [*command, '--json', 'hosts'] if json_output else command
                result = subprocess.run(args, cwd=home, env=env, stdin=subprocess.DEVNULL,
                                        capture_output=True, start_new_session=True, timeout=10)
                try:
                    check_signed_out_receipt(result, json_output=json_output)
                except ProbeError as err:
                    mode = 'JSON' if json_output else 'text'
                    raise ProbeError(f'{label}, {mode}: {err}') from None
            check_missing_keychain(test_keychain)
            print(f'PASS ({label}): signed out in two gh processes, test keychain absent before and after')


MAX_EVIDENCE_BYTES = 4096
GITHUB_ACCOUNT = r'[A-Za-z0-9](?:-?[A-Za-z0-9]){0,38}'
SCOPE = r'[a-z][a-z0-9_:-]{0,63}'
UTC_TIMESTAMP = r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?Z'
SECURE_STORE = {
    'darwin': 'macos_keychain',
    'linux': 'linux_secret_service',
    'win32': 'windows_credential_manager',
}
ACCOUNT_FIELDS = {
    'account', 'active', 'state', 'expires_at', 'service_scopes',
    'token_source', 'secure_store', 'plaintext_fallback',
}


def unique_fields(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError('duplicate evidence field')
    return result


def valid_account(account):
    return isinstance(account, str) and len(account) <= 39 and re.fullmatch(GITHUB_ACCOUNT, account)


def valid_scopes(scopes):
    return (isinstance(scopes, list) and len(scopes) <= 64
            and all(isinstance(scope, str) and re.fullmatch(SCOPE, scope) for scope in scopes)
            and len(set(scopes)) == len(scopes))


def observe_login(platform, raw, *, account, scopes):
    if platform not in SECURE_STORE:
        return 'unsupported_platform'
    if not valid_account(account) or not scopes or not valid_scopes(scopes):
        return 'invalid_target'
    if len(raw) > MAX_EVIDENCE_BYTES:
        return 'invalid_redacted_evidence'
    try:
        report = json.loads(raw.decode('utf-8'), object_pairs_hook=unique_fields)
    except (ValueError, RecursionError):
        return 'invalid_redacted_evidence'
    if not isinstance(report, dict) or report.keys() != {'status_exit_code', 'hosts'}:
        return 'invalid_redacted_evidence'
    status, hosts = report['status_exit_code'], report['hosts']
    if type(status) is not int or not isinstance(hosts, dict):
        return 'invalid_redacted_evidence'
    if status != 0:
        return 'status_command_failed'
    if not hosts:
        return 'empty_hosts'
    if hosts.keys() != {'github.com'}:
        return 'wrong_host'

    entry = hosts['github.com']
    if not isinstance(entry, dict) or entry.keys() != ACCOUNT_FIELDS:
        return 'invalid_redacted_evidence'
    if (not valid_account(entry['account']) or type(entry['active']) is not bool
            or entry['state'] not in ('success', 'error', 'unknown')
            or entry['token_source'] not in ('keyring', 'file', 'environment', 'unknown')
            or entry['secure_store'] not in (*SECURE_STORE.values(), 'unknown')
            or type(entry['plaintext_fallback']) is not bool
            or not valid_scopes(entry['service_scopes'])):
        return 'invalid_redacted_evidence'
    expires_at = entry['expires_at']
    expires = None
    if expires_at is not None:
        if not isinstance(expires_at, str) or not re.fullmatch(UTC_TIMESTAMP, expires_at):
            return 'invalid_redacted_evidence'
        try:
            expires = datetime.fromisoformat(expires_at[:-1] + '+00:00')
        except ValueError:
            return 'invalid_redacted_evidence'

    if not entry['active'] or entry['state'] != 'success':
        return 'status_unsuccessful'
    if entry['account'].lower() != account.lower():
        return 'wrong_account'
    if expires is not None and expires <= datetime.now(timezone.utc):
        return 'expired_account'
    if not set(scopes).issubset(entry['service_scopes']):
        return 'missing_scope'
    if (entry['token_source'] != 'keyring' or entry['secure_store'] != SECURE_STORE[platform]
            or entry['plaintext_fallback']):
        return 'secure_store_unconfirmed'
    return 'matching_unverified_claims'


def native_observation(args):
    if args.account is None:
        return 'target_not_supplied'
    if not valid_account(args.account) or not args.require_scope or not valid_scopes(args.require_scope):
        return 'invalid_target'
    if not args.evidence_stdin:
        return 'redacted_evidence_not_supplied'
    try:
        if sys.stdin.isatty():
            return 'redacted_evidence_not_supplied'
        raw = sys.stdin.buffer.read(MAX_EVIDENCE_BYTES + 1)
    except OSError:
        return 'evidence_read_failed'
    return observe_login(sys.platform, raw, account=args.account, scopes=args.require_scope)


def main(argv=None):
    parser = ReceiptParser(description=__doc__)
    add_modes(parser, 'check offline signed-out gh status and a missing test keychain on macOS')
    parser.add_argument('--account', help='expected GitHub account on github.com')
    parser.add_argument('--require-scope', action='append', help='required GitHub scope (repeatable)')
    parser.add_argument('--evidence-stdin', action='store_true', help='read a redacted QA statement from stdin')
    args = parser.parse_args(argv)
    native_args = (args.binary, args.out, args.account, args.require_scope)
    if args.native:
        if (args.binary is None or args.out is None or (args.account is None) != (args.require_scope is None)
                or (args.evidence_stdin and args.account is None)):
            parser.error('invalid native arguments')
        return write_receipt(parser, args.out, 'native-login.json', {
            'platform': sys.platform,
            'acceptance': 'unverifiable',
            'binary': identify_binary(args.binary),
            'observation': native_observation(args),
            'missing_evidence': [
                'verified_official_release_and_live_peers',
                'trusted_purpose_bound_login_or_unlock_and_os_consent',
                'independent_service_identity_scopes_and_protected_storage',
                'refusal_revocation_and_no_duplicate_grant',
            ],
        })
    if any(arg is not None for arg in native_args) or args.evidence_stdin:
        parser.error('unexpected self-test arguments')
    try:
        run_self_test()
    except ProbeError as err:
        parser.exit(1, f'FAIL: {err}\n')
    except (OSError, KeyError, subprocess.SubprocessError):
        parser.exit(1, 'FAIL: could not complete the isolated gh probe\n')
    return 0


if __name__ == '__main__':
    sys.exit(main())
