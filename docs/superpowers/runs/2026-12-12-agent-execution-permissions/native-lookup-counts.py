#!/usr/bin/env python3
"""Count config lookups and scoped policy builds in existing native cases."""
import collections
import os
from pathlib import Path
import re
import subprocess
import tempfile

from sys import argv, stderr

exe = Path(argv[1]).resolve()
checkout = Path(argv[2]).resolve()

cases = {
    'turn-start': 'the_turn_start_hooks_are_told_the_turns_permission_mode',
    'capability-join': 'the_mcp_join_gates_owned_tools_and_binds_capability_builtins_to_the_run',
    'scoped-listing-and-glob': 'an_operator_deny_survives_the_plan_and_still_reports_itself',
    'scoped-listing-and-exact': 'exec_tier_never_widens_a_deny_default',
    'direct-short': 'the_open_batch_is_in_the_log_when_the_tool_body_runs_and_carries_the_gates_knobs',
    'direct-configured-refusal': 'confirmation_gated_tool_falls_through_even_for_an_operator',
    'ordinary-plan': 'a_side_question_mints_no_plan_gate_but_an_ordinary_plan_turn_does',
}
print('fixture\tbuilds\tnone\tdefault\texact\tglob\tresult')
failures = []
for label, name in cases.items():
    with tempfile.TemporaryDirectory(prefix='lookup-home-') as home:
        result = subprocess.run(
            [exe, '--test-threads=1', '--nocapture', name],
            cwd=checkout,
            env={**os.environ, 'ALEPH_HOME': home, 'RUST_MIN_STACK': '33554432'},
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            check=False,
            timeout=120,
        )
    counts = collections.Counter(re.findall(r'TIER_PROBE (build|lookup \w+)', result.stdout))
    passed = result.returncode == 0 and '1 passed; 0 failed' in result.stdout
    print(label, counts['build'], *(counts[f'lookup {category}'] for category in ('none', 'default', 'exact', 'glob')), 'pass' if passed else 'fail', sep='\t', flush=True)
    if not passed:
        failures.append(label)
        print(result.stdout, file=stderr)
if failures:
    raise SystemExit(f"Failed native lookup cases: {', '.join(failures)}")
