"""Run independent verification commands under the PowerShell-owned QA root."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import time


COMMANDS = {
    'Input': 'cargo test --locked --offline -p aleph-sandbox-provider --test windows_input -- --nocapture',
    'Metadata': 'cargo metadata --locked --offline --format-version 1',
    'Audit': 'python -B scripts/capability_wiring_audit.py',
    'Providers': 'cargo test --locked --offline -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider -p aleph-slot-api',
    'Core': ('cargo test --locked --offline -p alephcore --lib -- sandbox::community sandbox::workspace '
             'sandbox::provider sandbox::exec_approval approval::guardian_requester approval::operator_requester '
             'exec::approval::channel_bridge exec::manager:: builtin_tools::bash_exec:: builtin_tools::code_exec:: '
             'approval_budget first_write_ every_production_approval_park_is_stamped_or_named_exempt'),
    'Projection': 'cargo test --locked --offline -p alephcore --example zahir_projection_probe',
    'Server': 'cargo test --locked --offline -p alephcore --bin aleph-server',
    'Cli': 'cargo test --locked --offline -p aleph-cli',
    'Reference': 'cargo build --locked --offline -p aleph-slot-api --example sandbox_reference',
    'Python': 'python -B -m unittest discover -s qa/sandbox -p test_*.py',
    'Full': 'cargo test --locked --offline -j 4 --no-fail-fast',
}


def counts(text):
    # Keep each harness separate, even for overlapping test binaries.
    rows = []
    for passed, failed, ignored in re.findall(r'(?m)^test result: \S+ (\d+) passed; (\d+) failed; (\d+) ignored', text):
        rows.append(dict(samples=int(passed) + int(failed) + int(ignored), failed=int(failed), skipped=int(ignored)))
    for total, result in re.findall(r'(?m)^Ran (\d+) tests? in .*\s+((?:OK|FAILED).*)', text):
        values = {k: int(v) for k, v in re.findall(r'(\w+)=(\d+)', result)}
        rows.append(dict(samples=int(total), failed=values.get('failures', 0) + values.get('errors', 0),
                         skipped=values.get('skipped', 0)))
    return rows


def run(group, out, temp, metadata, *, python_temp=None):
    results = {}
    metadata = metadata or out / 'metadata.json'
    for name, command in COMMANDS.items():
        if group not in ('All', name) and not (group == 'Full' and name == 'Metadata'):
            continue
        prefix = out / name
        env = dict(os.environ, ALEPH_TASK9_METADATA_JSON=str(metadata))
        if command.startswith('cargo test'):
            env.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
        elif name == 'Python' and python_temp is not None:
            env.update(TEMP=str(python_temp), TMP=str(python_temp), TMPDIR=str(python_temp))
        log = prefix.with_suffix('.log')
        start = time.monotonic()
        code = None
        try:
            with log.open('xb') as stream:
                if name in ('Audit', 'Full') and (not metadata.is_file() or not metadata.stat().st_size
                                                   or ('Metadata' in results and results['Metadata']['exit'] != 0)):
                    raise ValueError('metadata unavailable')
                if name == 'Metadata':
                    with metadata.open('xb') as output:
                        code = subprocess.run(command.split(), stdout=output, stderr=stream, env=env).returncode
                else:
                    code = subprocess.run(command.split(), stdout=stream, stderr=subprocess.STDOUT, env=env).returncode
        except (ValueError, OSError) as error:
            results[name] = dict(exit=None, error=type(error).__name__)
        else:
            results[name] = dict(exit=code, suites=counts(log.read_text(encoding='utf-8', errors='replace')))
        prefix.with_suffix('.exit').write_text(str(code), encoding='ascii')
        results[name]['seconds'] = time.monotonic() - start
        (out / 'verify.json').write_text(json.dumps(results, indent=2), encoding='utf-8')
    return int(not results or any(row['exit'] != 0 for row in results.values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('group', choices=['All', *COMMANDS])
    parser.add_argument('out', type=Path)
    parser.add_argument('temp', type=Path)
    parser.add_argument('--python-temp', type=Path)
    parser.add_argument('--metadata', type=Path)
    options = parser.parse_args()
    if options.metadata and options.group != 'Audit':
        parser.error('external metadata is only valid for Audit')
    raise SystemExit(run(options.group, options.out, options.temp, options.metadata,
                         python_temp=options.python_temp))
