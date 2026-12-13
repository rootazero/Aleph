"""Verify the two macOS suites and emit the 70-case evidence table."""
import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
if ROOT != Path.cwd():
    raise SystemExit('Run from repository root')
sys.path.insert(0, str(ROOT / 'scripts'))
from check_core_regressions import MANIFEST, check, required_names

prior = json.loads(MANIFEST.read_text())
names = prior['still_failed']
logs = Path(sys.argv[1])
report = {}


def results(file, package=None):
    raw = (logs / (file + '.log')).read_bytes()
    text = raw.decode(errors='replace')
    if package:
        check(text, required_names(package, 'macOS'))
    if file == 'full':
        text = re.sub(r'(?m)^running 1 test\ntest (\S+) \.\.\. ok\n\n'
                      r'test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; '
                      r'21824 filtered out; finished in [\d.]+s\n\n', '', text)
    text = re.sub(r' \.\.\. (?:kill: \d+: No such process)?\n(?=ok\n)', ' ... ', text)
    rows = re.findall(r'^test (\S+)(?: - should panic)? \.\.\. (.*)$', text, re.M)
    data = dict(rows)
    counts = Counter(outcome.split(', ')[0] for _, outcome in rows)
    assert len(data) == len(rows), file
    (summary,) = re.findall(r'^test result: (.*)$', text, re.M)
    assert f"{counts['ok']} passed; {counts['FAILED']} failed; {counts['ignored']} ignored;" in summary, file
    assert sum(counts[key] for key in ('ok', 'FAILED', 'ignored')) == len(rows), file
    report[file] = dict(summary=summary, sha256=hashlib.sha256(raw).hexdigest())
    return data


def ignored(rows):
    return {name: result for name, result in rows.items() if result.startswith('ignored')}


base = results('full')
exact = results('exact70')
assert len(base) == 21825 and set(exact) == set(names)
assert {n for n, r in base.items() if r == 'FAILED'} == {n for n in names if base[n] == 'FAILED'}
assert [i for i, n in enumerate(names, 1) if base[n] == 'ok'] == [18, 23, 27]
assert [i for i, n in enumerate(names, 1) if exact[n] == 'ok'] == [15,16,18,23,27,32,61,64,65,66,68,69]
provider = results('provider-new', 'provider')
if '--baseline' in sys.argv:
    print(json.dumps(report, indent=2))
    sys.exit(0)
focus = results('candidate-focus70')
assert focus == dict.fromkeys(names, 'ok')
serial = results('candidate-serial', 'core')
parallel = results('candidate-default', 'core')
assert serial == parallel and set(base) <= set(serial)
assert ignored(base) == ignored(serial)
report['ignored'] = ignored(base)
report['added'] = sorted(set(serial) - set(base))
report['cases'] = [dict(id=i, name=n, original=prior['after_panics'][n],
                        baseline_full=base[n], baseline_exact=exact[n],
                        exact=focus[n], serial=serial[n], parallel=parallel[n],
                        provider=provider.get(n)) for i, n in enumerate(names, 1)]
print(json.dumps(report, ensure_ascii=False, indent=2))
