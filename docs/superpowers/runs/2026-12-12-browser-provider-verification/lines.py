"""Physical git diff lines. The cfg(test) ranges are audited for this run only."""
from collections import Counter
import re
import subprocess
import sys

BASE = '3bd72ddd2bbb1a84bc7f47ab32f2ac0ab5e7f110'
CLI = 'crates/aleph-browser-provider/src/browser/playwright_cli.rs'
TEST_RANGES = [
    [(126, 129), (551, 558), (982, 9999)],
    [(49, 51), (54, 55), (64, 65), (88, 89), (96, 108), (110, 114), (169, 172),
     (411, 417), (595, 602), (615, 616), (705, 754), (1088, 9999)],
]


def git(*args):
    return subprocess.check_output(['git', *args], text=True)


def main(head):
    totals = [Counter(), Counter()]
    for line in git('diff', '--numstat', BASE, head).splitlines():
        added, removed, path = line.split('\t')
        if added == '-':
            print('binary', path)
            continue
        if path.startswith('qa/'):
            category = 'qa'
        elif path.startswith('.github/'):
            category = 'ci'
        elif path == 'crates/aleph-browser-provider/src/viewers.rs':
            category = 'rust_production'
        elif path.endswith('.rs'):
            category = 'rust_test'
        elif path.endswith('.md'):
            category = 'documentation'
        else:
            category = 'evidence'
        for i, count in enumerate([removed, added]):
            totals[i][category] += int(count)
        if path == CLI:
            ranges = TEST_RANGES
        elif path == 'src/gateway/server/browser_provider_viewer.rs':
            ranges = [[(405, 9999)], [(436, 9999)]]
        else:
            continue
        diff = git('diff', '-U0', BASE, head, '--', path)
        for i, revision in enumerate([BASE, head]):
            source = git('show', f'{revision}:{path}').splitlines()
            for start, _ in ranges[i]:
                if not source[start - 1].strip().startswith(('#[cfg(test)]', '#[cfg(all(test, unix))]')):
                    raise ValueError(f'check test ranges at {revision}:{path}:{start}')
            for hunk in re.findall(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@', diff, re.M):
                start, size = hunk[2*i:2*i+2]
                for n in range(int(start), int(start) + int(size or '1')):
                    if not any(lo <= n <= hi for lo, hi in ranges[i]):
                        totals[i]['rust_test'] -= 1
                        totals[i]['rust_production'] += 1
    print('category added removed net')
    old, new = totals
    for key in sorted(old.keys() | new.keys()):
        print(key, new[key], old[key], new[key] - old[key])


if __name__ == '__main__':
    main(sys.argv[1])
