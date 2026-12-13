"""Reproduce the signed-out gh status false positive with the installed CLI."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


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
    with tempfile.TemporaryDirectory(prefix='aleph-gh-status-', dir='/private/tmp') as home:
        for label, env in (
            ('empty environment', {}),
            ('isolated HOME and GH_CONFIG_DIR', {'HOME': home, 'GH_CONFIG_DIR': f'{home}/gh'}),
        ):
            for json_output in (False, True):
                args = [*command, '--json', 'hosts'] if json_output else command
                result = subprocess.run(args, cwd=home, env=env, stdin=subprocess.DEVNULL,
                                        capture_output=True, start_new_session=True, timeout=10)
                try:
                    check_signed_out_receipt(result, json_output=json_output)
                except ProbeError as err:
                    mode = 'JSON' if json_output else 'text'
                    raise ProbeError(f'{label}, {mode}: {err}') from None
            print(f'PASS ({label}): signed out, text exit 1, JSON exit 0, empty hosts')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--self-test', required=True, action='store_true',
                        help='run the offline signed-out gh status comparison')
    parser.parse_args()
    try:
        run_self_test()
    except ProbeError as err:
        parser.exit(1, f'FAIL: {err}\n')
    except (OSError, KeyError, subprocess.SubprocessError):
        parser.exit(1, 'FAIL: could not complete the isolated gh probe\n')


if __name__ == '__main__':
    main()
