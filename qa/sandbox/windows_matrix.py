"""Run a fresh policy process for each observation. Keep failed attempts separate."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import ctypes
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace


def check_matrix(data):
    from policy_evidence import ORIGINS, REFUSALS
    qa = str(Path(__file__).resolve().parents[1])
    if qa not in sys.path:
        sys.path.insert(0, qa)
    import nsh_panel_gateway as panel

    try:
        rows, samples = data['turns'], data['desktop_tcp_samples']
        if (data['scope'] != 'dual_transport' or data['status'] != 'complete' or samples != [0] * 8
                or any(item['state'] != 'complete' for item in data.get('cleanup', []))):
            raise ValueError('incomplete')
        totals = panel.check_shell_policy(rows, samples)
        if any(data[key] != value for key, value in totals.items()):
            raise ValueError('totals')
        for origin in ORIGINS:
            if data['unbound_refusals'][origin] != list(REFUSALS):
                raise ValueError('unbound')
            for key, tier, reasons in [('live_changes', 'full', ('live', None)),
                                       ('approval_checks', 'ask', (None, 'restored'))]:
                for row, reason in zip(data[key][origin], reasons, strict=True):
                    if ((row['origin'], row['tier'], row['denied_by']) != (origin, tier, reason)
                            or row['effects'] != int(reason is None) or row['prompts'] != int(tier == 'ask')
                            or row['tool_sent'] is not (reason != 'live')):
                        raise ValueError(key)
        return rows, samples, totals['denied_effects']
    except (KeyError, TypeError, RuntimeError) as error:
        raise ValueError('invalid_matrix') from error


def schedule(phase):
    if phase == 'Policy':
        yield 'first', 'candidate', 1
        return
    for load, width in [('normal', 1)] * 5 + [('concurrent', 2)]:
        for side in ('baseline', 'candidate'):
            yield load, side, width
    yield 'reverse', 'candidate', 1


def peak_bytes():
    # PROCESS_MEMORY_COUNTERS starts with two DWORDs followed by eight SIZE_Ts.
    class Counters(ctypes.Structure):
        _fields_ = [('size', ctypes.c_uint32), ('faults', ctypes.c_uint32), ('values', ctypes.c_size_t * 8)]

    counters = Counters()
    if not ctypes.windll.psapi.GetProcessMemoryInfo(ctypes.c_void_p(-1), ctypes.byref(counters), ctypes.sizeof(counters)):
        raise ctypes.WinError()
    return counters.values[0]


def observe(source, server, out, load):
    # Observe runs in a fresh interpreter. Replace the driver's import directory
    # before loading any QA modules, including transitive sandbox dependencies.
    sandbox = source.resolve(strict=True).parent
    qa = sandbox.parent
    sys.path[:1] = [str(sandbox), str(qa)]
    import nsh_desktop_ipc_smoke as desktop
    import nsh_panel_gateway as panel
    import gateway_shell_interaction as gateway

    hashes = {}
    for helper, directory in ((desktop, qa), (panel, qa), (gateway, sandbox)):
        path = directory / (helper.__name__ + '.py')
        if Path(helper.__file__).resolve() != path:
            raise ImportError('unexpected QA helper')
        hashes[helper.__name__] = hashlib.sha256(path.read_bytes()).hexdigest()

    spec = importlib.util.spec_from_file_location('measured_policy', source)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    original_turn = panel.shell_policy_turn
    original_listener = desktop.desktop_network_listeners
    instances, turns, listeners = {}, [], []

    async def timed_turn(call, model, root, origin, tier, reason, **kwargs):
        instance = instances.setdefault(root, len(instances) + 1)
        sample = dict(origin=origin, instance=instance, tier=tier, denied_by=reason,
                      temperature='warm' if any(t['instance'] == instance for t in turns) else 'cold')

        async def timed_call(method, params):
            if method == 'chat.send':
                sample['start'] = time.perf_counter_ns()
            elif method == 'chat.history' and 'response_ms' not in sample:
                # The tool/refusal has settled, but history polling has not begun.
                sample['response_ms'] = module.milliseconds(sample.pop('start'), time.perf_counter_ns())
            return await call(method, params)

        start = time.perf_counter_ns()
        result = await original_turn(timed_call, model, root, origin, tier, reason, **kwargs)
        sample['turn_ms'] = module.milliseconds(start, time.perf_counter_ns())
        roundtrip = getattr(model, 'roundtrip_ns', None)
        if roundtrip is not None:
            sample['tool_ms'] = module.milliseconds(0, roundtrip)
        turns.append(sample)
        return result

    def timed_listener(pid):
        start = time.perf_counter_ns()
        try:
            return original_listener(pid)
        finally:
            listeners.append(module.milliseconds(start, time.perf_counter_ns()))

    panel.shell_policy_turn = timed_turn
    desktop.desktop_network_listeners = timed_listener
    start = time.perf_counter_ns()
    try:
        return module.policy(SimpleNamespace(binary=server, out=out / 'policy', gateway_only=False,
                                             first_install=load == 'first',
                                             startup_order=panel.SHELL_ORIGINS[::-1] if load == 'reverse' else None))
    finally:
        panel.shell_policy_turn = original_turn
        desktop.desktop_network_listeners = original_listener
        metrics = dict(policy_ms=module.milliseconds(start, time.perf_counter_ns()), qa_peak_bytes=peak_bytes(),
                       turns=turns, listener_ms=listeners, helper_sha256=hashes)
        (out / 'metrics.json').write_text(json.dumps(metrics), encoding='utf-8')


def measure(source, server, out, work_root, load, side, expected):
    from policy_evidence import LOG, RECEIPT, inspect_policy

    result = dict(id=out.name, ok=False, exit=None, expected_turns=14, expected_samples=8,
                  completed=0, samples=0, error='launch')
    try:
        out.mkdir()
        command = [sys.executable, '-B', __file__, 'Observe', out, server, '--source', source, '--load', load]
        # Keep both sides' absolute approval commands short without shortening evidence paths.
        with tempfile.TemporaryDirectory(prefix='p', dir=work_root) as work:
            env = dict(os.environ, TEMP=work, TMP=work, TMPDIR=work)
            with (out / 'process.log').open('xb') as log:
                code = subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT).returncode
            result['exit'] = code
            (out / 'process.exit').write_text(str(code), encoding='ascii')
        result['error'] = 'receipt'
        policy = out / 'policy'
        if side == 'candidate':
            result['inspect'] = inspect_policy(policy)
        data = json.loads((policy / RECEIPT).read_bytes())
        result.update(completed=len(data.get('turns', [])), samples=len(data.get('desktop_tcp_samples', [])))
        if code or result.get('inspect'):
            result['error'] = 'policy' if code else 'inspect'
            return result
        result['error'] = 'identity'
        if data['build'] != expected:
            return result
        if side == 'candidate' and data['first_install'] is not (load == 'first'):
            return result
        result['error'] = 'matrix'
        rows, samples, denied = check_matrix(data)
        result['error'] = 'metrics'
        metrics = json.loads((out / 'metrics.json').read_bytes())
        if (len(metrics['listener_ms']) != len(samples) or len(metrics['turns']) != len(rows) + 8
                or sum(t['temperature'] == 'cold' for t in metrics['turns']) != 8):
            return result
        result.update(ok=True, error=None, denied_effects=denied, **metrics,
                      receipt_bytes=(policy / RECEIPT).stat().st_size,
                      event_bytes=(policy / LOG).stat().st_size if side == 'candidate' else 0)
    except (OSError, KeyError, ValueError, TypeError) as error:
        result['error'] = type(error).__name__
    return result


def distribution(values):
    from shell_security_native import percentile

    if not values:
        return dict(n=0)
    return dict(n=len(values), p50=percentile(values, .5), p95=percentile(values, .95))


def summarize(batches):
    summary = {}
    for load in ('first', 'normal', 'concurrent', 'reverse'):
        selected = [b for b in batches if b['load'] == load]
        if not selected:
            continue
        by_side = summary[load] = {}
        for side in ('baseline', 'candidate'):
            groups = [b for b in selected if b['side'] == side]
            complete = [b for b in groups if all(r['ok'] for r in b['runs'])]
            runs = [r for b in complete for r in b['runs']]
            if not runs:
                continue
            turns = [t for r in runs for t in r['turns']]
            stats = by_side[side] = dict(batches=len(complete), planned=len(groups),
                                        turns_per_second=len(turns) / sum(b['seconds'] for b in complete))
            for key in ('policy_ms', 'qa_peak_bytes', 'receipt_bytes', 'event_bytes'):
                stats[key] = distribution([r[key] for r in runs])
            stats['listener_ms'] = distribution([ms for r in runs for ms in r['listener_ms']])
            for temp in ('cold', 'warm'):
                stats[temp] = {key: distribution([t[key] for t in turns if t['temperature'] == temp and key in t])
                               for key in ('response_ms', 'tool_ms', 'turn_ms')}
        if len(by_side) == 2 and all(v['batches'] == v['planned'] for v in by_side.values()):
            base, candidate = by_side['baseline'], by_side['candidate']
            by_side['candidate_minus_baseline_p50'] = {
                key: candidate[key]['p50'] - base[key]['p50']
                for key in ('policy_ms', 'qa_peak_bytes', 'receipt_bytes', 'event_bytes')}
    return summary


def matrix(phase, out, work, baseline):
    server = work.parent / 'bin' / 'aleph-server.exe'
    candidate = Path(__file__).with_name('shell_interaction.py')
    builds = json.loads((out / 'installation.json').read_bytes())
    expected = dict(server_sha256=builds['server'], provider_sha256=builds['provider'],
                    provider_manifest_sha256=builds['manifest'])
    batches = []
    for index, (load, side, width) in enumerate(schedule(phase), 1):
        source = baseline if side == 'baseline' else candidate
        names = [f'{index:02}-{load}-{side}-{i + 1}' for i in range(width)]
        start = time.monotonic()
        with ThreadPoolExecutor(max_workers=width) as pool:
            jobs = [pool.submit(measure, source, server, out / name, work.parent, load, side, expected) for name in names]
            runs = [job.result() for job in jobs]
        batches.append(dict(load=load, side=side, runs=runs, seconds=time.monotonic() - start,
                            source_sha256=hashlib.sha256(source.read_bytes()).hexdigest()))
        report = dict(batches=batches, summary=summarize(batches))
        (out / 'matrix.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    return int(any(not row['ok'] for batch in batches for row in batch['runs']))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('phase', choices=('Policy', 'Compare', 'Observe'))
    parser.add_argument('out', type=Path)
    parser.add_argument('work', type=Path)
    parser.add_argument('--source', type=Path)
    parser.add_argument('--load')
    args = parser.parse_args()
    if args.phase == 'Observe':
        raise SystemExit(observe(args.source, args.work, args.out, args.load))
    raise SystemExit(matrix(args.phase, args.out, args.work, args.source))
