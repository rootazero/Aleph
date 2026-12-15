"""Compare two Panel revisions with the current Rust bindings and NSH test runner."""
import argparse
import json
from pathlib import Path
import re
import statistics
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PANEL = ROOT / 'interfaces/panel'
FIXTURE = Path(__file__).with_name('sidebar_update.test.tsx')


def prepare(folder, side, revision):
    target = folder / side
    target.mkdir()
    command = ['git', 'archive', f'{revision}:interfaces/panel', 'App.tsx', 'shell',
               'modules', 'ui', 'nsh.json', 'theme.json']
    with subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE) as process:
        with tarfile.open(mode='r|', fileobj=process.stdout) as archive:
            for entry in archive:
                if entry.isfile() and '.test.' not in entry.name:
                    archive.extract(entry, path=target, filter='data')
        if process.wait():
            raise RuntimeError(f'Cannot extract {revision}')
    test = folder / f'{side}.test.tsx'
    test.write_text(FIXTURE.read_text().replace('"./App.tsx"', f'"./{side}/App.tsx"'))
    return test


def measure(test, log, candidate):
    command = ['nsh', 'test', str(test), '-j1']
    if not candidate:
        command.extend(['--filter', 'layout and toggle timing'])
    with log.open('w') as output:
        subprocess.run(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT, check=True)
    lines = log.read_text().splitlines()

    def result(marker):
        matches = [json.loads(line.split(marker, 1)[1]) for line in lines if marker in line]
        if len(matches) != 1:
            raise RuntimeError(f'Expected one {marker} in {log}')
        return matches[0]

    data = result('SIDEBAR_BENCH ')
    if (data['visible'] != candidate or data['reads'] != int(candidate)
            or data['before'] != data['after'] or len(data['times']) != 10 or len(data['idleTimes']) != 10):
        raise RuntimeError(f'Unexpected sidebar behavior in {log}')
    if candidate:
        data['layout'] = result('SIDEBAR_LAYOUT ')
    data['idle_ms'] = statistics.median(data['idleTimes'])
    data['toggle_ms'] = statistics.median(data['times'])
    return data


def production_lines(base, candidate):
    def git(*args):
        return subprocess.check_output(['git', *args], text=True, cwd=ROOT)

    def count(revision, path):
        if not git('ls-tree', revision, '--', path):
            return 0
        source = git('show', f'{revision}:{path}')
        if path.endswith('.rs'):
            # In this scope the test modules are at EOF, plus one test-only RPC helper.
            source = re.split(r'(?m)^#\[cfg\(test\)\]\nmod (?:voice_tests|tests)\b', source)[0]
            source = re.sub(r'(?ms)^    #\[cfg\(test\)\]\n    async fn rpc\(.*?^    \}\n', '', source)
        return len(source.splitlines())

    paths = git('diff', '--name-only', base, candidate, '--',
                'desktop/nsh-shell/src', 'interfaces/panel').splitlines()
    return {path: [count(rev, path) for rev in (base, candidate)]
            for path in paths if '.test.' not in path and path.endswith(('.rs', '.tsx', '.ts', 'nsh.json'))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('--base', default='73d303f437')
    parser.add_argument('--candidate', default='HEAD')
    parser.add_argument('--pairs', type=int, default=5)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('--pairs must be positive')
    args.output.mkdir(parents=True, exist_ok=False)
    lines = production_lines(args.base, args.candidate)
    (args.output / 'lines.json').write_text(json.dumps(lines, indent=2))
    samples = []
    with tempfile.TemporaryDirectory(prefix='sidebarQA', dir=PANEL) as directory:
        tests = {side: prepare(Path(directory), side, revision)
                 for side, revision in [('A', args.base), ('B', args.candidate)]}
        for block in range(args.pairs):
            for side in ('AB' if block % 2 == 0 else 'BA'):
                data = measure(tests[side], args.output / f'{block}{side}.log', side == 'B')
                samples.append({'block': block, 'side': side, **data})
                (args.output / 'samples.json').write_text(json.dumps(samples, indent=2))
                print(block, side, data['toggle_ms'], flush=True)


if __name__ == '__main__':
    main()
