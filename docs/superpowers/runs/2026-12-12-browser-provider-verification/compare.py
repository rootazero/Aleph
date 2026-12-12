"""Compare serial --lib runs. Use UTF-8 logs with merged stdout and stderr."""
import json
import re
import sys
from collections import Counter
from pathlib import Path


def require(value, message):
    if not value:
        raise ValueError(message)


def results(path, exit_code):
    log = Path(path).read_text()
    # The Gateway audit test self-execs once. Keep the outer outcome only.
    log = re.sub(r'^(test (\S+) \.\.\. )\nrunning 1 test\ntest \2 \.\.\. ok\n\n'
                 r'test result: ok\. 1 passed; 0 failed; 0 ignored; [^\n]+\n\nok$', r'\1ok', log, flags=re.M)
    suites = re.findall(r'^running (\d+) tests?$', log, re.M)
    summaries = re.findall(r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; '
                           r'0 measured; (\d+) filtered out; finished in ([\d.]+)s$', log, re.M)
    require(len(suites) == len(summaries) == 1, f'{path}: expected exactly one complete suite')
    outcome, passed, failed, ignored, filtered, seconds = summaries[0]
    rows = re.findall(r'^test (\S+)(?: - should panic)? \.\.\. (?:kill: [^\n]+\n)*'
                      r'(ok|FAILED|ignored(?:, [^\n]*)?)$', log, re.M)
    counts = Counter(status.split(',')[0] for _, status in rows)
    require(len(dict(rows)) == len(rows) == int(suites[0]) == len(re.findall(r'^test \S+.* \.\.\. ', log, re.M)),
            f'{path}: duplicate or missing test')
    require([counts[key] for key in ('ok', 'FAILED', 'ignored')] == list(map(int, (passed, failed, ignored))),
            f'{path}: totals disagree')
    expected = ('FAILED', 101) if int(failed) else ('ok', 0)
    require((outcome, int(exit_code)) == expected, f'{path}: unexpected exit or summary')
    return dict(rows), dict(passed=int(passed), failed=int(failed), ignored=int(ignored),
                            filtered=int(filtered), seconds=float(seconds), exit=int(exit_code))


def compare(before, before_exit, after, after_exit, kind):
    base, left = results(before, before_exit)
    final, right = results(after, after_exit)
    require(base.keys() <= final.keys(), f'missing names: {sorted(base.keys() - final.keys())}')
    def ignored(rows):
        return {k: v for k, v in rows.items() if v.startswith('ignored')}
    require(ignored(base) == ignored(final), 'ignore names or reasons changed')
    failed = sorted(k for k in final if final[k] == 'FAILED')
    new = sorted(k for k in failed if base.get(k) != 'FAILED')
    fixed = sorted(k for k in base if base[k] == 'FAILED' and final[k] == 'ok')
    if kind in ('provider', 'core'):
        require(left['filtered'] == right['filtered'] == 0, 'filtered run instead of full library')
    if kind == 'provider':
        require(len(fixed) == 8 and len(ignored(final)) == 5, 'unexpected Provider baseline')
    elif kind == 'core':
        require('utils::source_scan::tests::no_module_hand_rolls_the_cfg_test_prefix_cut' in fixed,
                'scanner did not recover')
    else:
        require(kind == 'focus' and len(base) >= 163, 'expected the combined browser filters')
    def failures(path, rows):
        locations = dict(re.findall(r"thread '([^']+)' [^\n]*?panicked at ([^\n]+?:\d+:\d+):", Path(path).read_text()))
        return {name: locations.get(name) for name in sorted(rows) if rows[name] == 'FAILED'}
    print(json.dumps(dict(before=left, after=right, retained=len(base), added=sorted(final.keys() - base.keys()),
                          before_panics=failures(before, base), after_panics=failures(after, final),
                          ignored=ignored(final), fixed=fixed, still_failed=sorted(set(failed) - set(new)),
                          new_failures=new), indent=2))
    require(not new and (kind == 'core' or not failed), 'new or in-scope failures')


if __name__ == '__main__':
    compare(*sys.argv[1:])
