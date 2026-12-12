"""Reproduce three ordering controls with the same libtest inventory and compare results."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


def read_rows(log):
    return dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED)$', log, re.M))


def collect(folder, label, binary=None):
    cases = {}
    for index, (suffix, names) in enumerate(groups):
        file = folder / f'{label}-lib-{suffix}.log'
        if binary:
            with tempfile.TemporaryDirectory() as home, file.open('wb') as out:
                result = subprocess.run([binary, '--test-threads=1', '--exact', *names],
                                        env={**os.environ, 'ALEPH_HOME': home}, stdout=out,
                                        stderr=subprocess.STDOUT, timeout=180)
                assert result.returncode in (0, 101)
        text = file.read_text()
        outcomes = read_rows(text)
        failed = [name for name in names if outcomes[name] == 'FAILED']
        assert set(names) == set(outcomes)
        passed = len(names) - len(failed)
        assert f'{passed} passed; {len(failed)} failed; 0 ignored;' in text
        if label == 'candidate':
            assert not failed, failed
        else:
            assert len(failed) == [0, 1, 1, 7, 0, 1, 1, 7, 0, 2, 0, 2][index]
        cases[suffix] = dict(names=names, passed=passed, failed=failed)
    return cases


def one(name):
    match, = [n for n in inventory if n.endswith('::' + name)]
    return match


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('logs', type=Path)
parser.add_argument('--label', choices=['base', 'candidate'], required=True)
parser.add_argument('--run', type=Path, help='libtest executable, otherwise verify saved logs')
args = parser.parse_args()
inventory = read_rows((args.logs / 'full.log').read_text())
manifest = Path(__file__).resolve().parents[1] / '2026-12-12-browser-provider-verification/core.json'
failed_names = json.loads(manifest.read_text())['still_failed']
loop = [one('revise_writes_loop_key_when_only_loop_strategy_exists')]
plugin = [n for n in failed_names if n.startswith(('utils::paths::', 'skill::preprocess::',
          'tools::scoped::skill_inline_tests::', 'memory::dreaming::lifecycle_tests::'))]
assert len(plugin) == 7
spend = [one('browser_policy_patch_preflights_a_replacement_and_applies_passively'),
         one('terminal_idle_timeout_patches_leave_pending_revision_for_an_intent_retry')]
checks = [loop, [one('restore_capability_preserves_cursor_and_uses_only_the_injected_session'), *loop],
          plugin, [one('test_handle_call_tool_with_manager_plugin_not_found'), *plugin]]
groups = [(f'probe-{i}', case) for i, case in enumerate(checks * 2)]
spend_checks = [spend, [one('policies_spend_arm_fires_from_the_coarse_top_level_name'), *spend]]
groups.extend((f'spend-{i}', case) for i, case in enumerate(spend_checks * 2))
print(json.dumps(collect(args.logs, args.label, args.run), indent=2))
