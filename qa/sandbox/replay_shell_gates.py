"""Replay the checked-out Linux Shell gate against libtest logs and negative controls."""

import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap


WORKFLOW = Path(__file__).resolve().parents[2] / '.github/workflows/aleph-core-ci.yml'


def gates():
    marker = '          require_shell_tests() {'
    source = WORKFLOW.read_text().split(marker, 1)[1].split('\n\n', 1)[0]
    body, calls = textwrap.dedent(marker + source).split('\n}\n', 1)
    function = body + '\n}\nrequire_shell_tests "$@"\n'
    commands = re.findall(r'^\s*require_shell_tests "\$RUNNER_TEMP/([\w.-]+)" (.*)$',
                          calls.replace('\\\n', ' '), re.MULTILINE)
    output = {name: args.split() for name, args in commands}
    if list(output) != ['core.log', 'desktop-shell.log', 'shell-ipc.log']:
        raise ValueError('unexpected Shell gate layout')
    for names in output.values():
        if not names or len(names) != len(set(names)) or not all(re.fullmatch(r'[a-z0-9_:]+', n) for n in names):
            raise ValueError('empty, duplicated or malformed Shell gate')
    desktop = next(line for line in calls.splitlines() if 'tee "$RUNNER_TEMP/desktop-shell.log"' in line)
    filters = desktop.split('--lib', 1)[1].split('|', 1)[0].split()
    if filters[:1] == ['--']:
        filters = filters[1:]
    if filters:
        for name in output['desktop-shell.log']:
            if not any(pattern in name for pattern in filters):
                raise ValueError(f'Desktop CI filters exclude {name}')
    return function, output


def replay(function, names, log):
    lines = log.read_text().splitlines(keepends=True)
    selected = [line for line in lines if line.startswith('test ') and line[5:].split(' ', 1)[0] in names]
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / 'selected.log'

        def check(rows, missing=None):
            path.write_text(''.join(rows))
            process = subprocess.run(['bash', '-c', function, 'gate', str(path), *names],
                                     capture_output=True, text=True)
            if missing is None:
                if process.returncode:
                    raise ValueError(process.stderr)
            elif process.returncode != 1 or process.stderr.strip() != f'Missing Shell pass {missing}':
                raise ValueError(f'gate failed to reject {missing}: {process.stderr}')

        check(selected)
        for name in names:
            passed = f'test {name} ... ok\n'
            if selected.count(passed) != 1:
                raise ValueError(f'expected one pass for {name}')
            without = [line for line in selected if line != passed]
            check(without, name)
            check([*without, f'test {name} ... ignored\n'], name)
    print(f'{log.name}: {len(names)} passes, {2 * len(names)} negative controls rejected')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--core', type=Path)
    parser.add_argument('--desktop', type=Path)
    parser.add_argument('--ipc', type=Path)
    options = parser.parse_args()
    if not any(vars(options).values()):
        parser.error('supply at least one log')
    function, groups = gates()
    for filename, path in [('core.log', options.core), ('desktop-shell.log', options.desktop), ('shell-ipc.log', options.ipc)]:
        if path:
            replay(function, groups[filename], path)
