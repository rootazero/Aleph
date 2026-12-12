"""Check serial libtest logs against the two browser regression suites."""
import re
import sys
from pathlib import Path


def results(path):
    log = Path(path).read_text()
    rows = re.findall(r'^test (\S+) \.\.\. (?:(?!test )[^\n]*\n)*?(ok|FAILED|ignored)(?:, .*|)$',
                      log, re.M)
    counts = re.search(r'^test result: \S+ (\d+) passed; (\d+) failed; (\d+) ignored;', log, re.M)
    actual = tuple(sum(status == label for _, status in rows)
                   for label in ('ok', 'FAILED', 'ignored'))
    if not counts or actual != tuple(map(int, counts.groups())) or len(dict(rows)) != len(rows):
        raise ValueError(f'Incomplete or duplicate test output in {path}')
    return dict(rows)


def check(base_path, candidate_path, provider_path, transport_path, negative_path):
    base, candidate, provider, transport, negative = map(results, (
        base_path, candidate_path, provider_path, transport_path, negative_path))
    disconnect = 'browser::live::tests::releasing_the_last_viewer_keeps_the_target_mutable'
    frame_tests = {
        'gateway::server::browser_viewer_route::tests::ws_frames_require_frames_permission',
        'gateway::server::browser_provider_viewer::tests::provider_bulk_frames_require_frames_permission',
    }
    if len(base) != 161 or list(base.values()).count('FAILED') != 5:
        raise ValueError('Unexpected starting suite')
    if not base.keys() <= candidate.keys() or set(candidate.values()) != {'ok'}:
        raise ValueError('Missing or failing candidate tests')
    if candidate.get(disconnect) != 'ok' or provider.get(disconnect) != 'ok' or 'FAILED' in provider.values():
        raise ValueError('Disconnect is not green on both sides')
    if not frame_tests <= transport.keys() or set(transport.values()) != {'ok'}:
        raise ValueError('One or both frame tests missing or failing')
    if negative != dict.fromkeys(frame_tests, 'FAILED'):
        raise ValueError('Expected both negative controls to fail')
    print('Retained', len(base), 'tests. Added', sorted(candidate.keys() - base.keys()))
    for name in sorted(name for name, status in base.items() if status == 'FAILED'):
        print(name, 'FAILED ->', candidate[name])
    print('Both transports detected removal of their frame checks.')


if __name__ == '__main__':
    check(*sys.argv[1:])
