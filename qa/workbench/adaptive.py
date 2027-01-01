"""Measure unmodified workspace clients against a pinned archive."""
import argparse
import json
import os
import platform
import re
import subprocess as sp
import sys
import tarfile
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from hashlib import sha256
from itertools import pairwise
from math import ceil, isfinite
from pathlib import Path, PureWindowsPath

import metrics
import adaptive_macos as mac

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OLD = 'ad00fcba94'
HOSTS = ('windows', 'macos', 'linux', 'remote', 'web', 'mobile')
LOAD = {'cold': 10, 'warm': 100, 'update': 100, 'edit': 1, 'burst': 1, 'drag': 100, 'switch': 1}


def matches_text(expected, observed):
    return bool(expected) and (observed == expected if expected.isdigit() else expected in observed)


def clock_pair():
    return [time.monotonic_ns(), time.time_ns(), time.monotonic_ns()]


def compositor_stamp(before, after, timestamp, received):
    if type(timestamp) not in (int, float) or not isfinite(timestamp):
        raise ValueError('合成帧缺少有效时间')
    offsets = []
    for lo, wall, hi in (before, after):
        if not 0 <= hi - lo <= 1_000_000:
            raise ValueError('壁钟采样跨度过大')
        offsets.append((lo + hi) // 2 - wall)
    stamp = round(timestamp * 1e9) + offsets[0]
    if abs(offsets[1] - offsets[0]) > 1_000_000 or stamp > received or received > after[2]:
        raise ValueError('合成帧校准漂移或时序错误')
    return stamp if stamp > before[2] else None


def compositor_order(before, after, metadata):
    # Keep the original index so pixels and receipt metadata always travel together.
    ordered = []
    previous = -1
    for index, (arrival, meta) in enumerate(metadata):
        if type(arrival) is not int or arrival <= previous:
            raise ValueError('合成帧到达时钟未递增')
        previous = arrival
        stamp = compositor_stamp(before, after, meta.get('timestamp'), arrival)
        if stamp is not None:
            ordered.append((stamp, index))
    ordered.sort()
    if any(a == b for (a, _), (b, _) in pairwise(ordered)):
        raise ValueError('合成帧时刻重复')
    return ordered


def drag_resolution(rows, host):
    lower, upper = [], []
    for row in rows:
        if row['scenario'] != 'drag':
            continue
        margin = 2 if 'clock_pairs' in row else 0
        elapsed = row['visible_ms'] - row['start_ms']
        upper.append(elapsed + margin)
        # A returned native screenshot can contain an older cached frame.
        if host == 'macos':
            continue
        bounds = [stamp / 1e6 - row['start_ms'] for stamp, pos in row['frames']
                  if pos == row['source'] and stamp / 1e6 <= row['visible_ms']]
        lower.append(max(0, max(bounds, default=0) - margin))
    lo, hi = metrics.p95(lower), metrics.p95(upper)
    verdict = 'indeterminate'
    if hi is not None and hi < 100:
        verdict = 'passed'
    elif lo is not None and lo >= 100:
        verdict = 'failed'
    return {'lower_p95_ms': lo, 'upper_p95_ms': hi, 'product_threshold': verdict}


def summarize_run(rows: list[dict], expected: int) -> dict:
    times, seen, events = [], set(), []
    wrong = missing = 0
    identity = ('device', 'run', 'revision', 'scenario')
    for row in rows:
        seq = row.get('seq')
        if (type(seq) is not int or not 1 <= seq <= expected or seq in seen
                or any(row.get(k) != rows[0].get(k) for k in identity)):
            wrong += 1
            continue
        seen.add(seq)
        start, end = row.get('start_ms'), row.get('visible_ms')
        if not all(type(v) in (float, int) and isfinite(v) for v in (start, end)):
            missing += 1
            continue
        if (end <= start or row.get('correct') is not True or row.get('dropped')
                or ('expected' in row and not matches_text(row['expected'], row.get('observed', '')))
                or ('target' in row and (not all(type(row.get(k)) in (float, int) and isfinite(row[k])
                                                  for k in ('position', 'target'))
                                         or abs(row['position'] - row['target']) > 1))):
            wrong += 1
            continue
        if row.get('scenario') == 'drag':
            if not row.get('frames') or not all(k in row for k in ('source', 'target', 'position')):
                missing += 1
                continue
            if 'clock_pairs' in row:
                try:
                    before, after = row['clock_pairs']
                    stamp = compositor_stamp(before, after, row['compositor_timestamp'], row['received_ns'])
                    if stamp is None or stamp / 1e6 != end or before[2] / 1e6 != start:
                        raise ValueError('合成帧与时钟不匹配')
                except (KeyError, TypeError, ValueError, IndexError):
                    wrong += 1
                    continue
            events.append({'start': start * 1e6, 'source': row['source'], 'target': row['target'],
                               'frames': row['frames']})
            frame_ms = metrics.measure(events[-1])['ms']
            if frame_ms is None:
                missing += 1
                continue
            if abs(frame_ms - (end - start)) > .000001:
                wrong += 1
                continue
        times.append(end - start)
    times.sort()
    missing += expected - len(seen)
    passed = expected > 0 and not (wrong or missing)
    if events:
        drag = metrics.summarize(events, expected)
        passed = passed and drag['pass']
        wrong += drag['wrong']
        # Sequence gaps are already counted above. Only add dropped screen observations.
        missing += drag['dropped']
    return {'p50_ms': times[ceil(len(times) / 2) - 1] if times else None,
                'p95_ms': metrics.p95(times), 'wrong': wrong, 'missing': missing, 'passed': passed}


# Match the same declaration across revisions without changing the frozen scope.
_SCOPE_RENAMES = {
    ('interfaces/panel/modules/Chat.tsx', 'import { createHistoryResults'):
        ('import { applicationReceipt, createHistoryResults, type HistoryResult, appendFeedback, evidenceRow, '
         'sameResource, toolObjects, type EvidenceRef, type ResultActions, type ResultLink, '
         'type SelectionFeedback } from "./chat/workspaceReferences";'),
    ('interfaces/panel/modules/Chat.tsx', '<If when={trayAvailable() && !("selection"'):
        ('<If when={trayAvailable() && !("expiredResearch" in entry()) && !("selection" in entry()) && '
         '(!("capture" in entry()) || !!draftAttachmentImage(entry()))}>'),
    ('interfaces/panel/modules/chat/draftAttachments.ts', 'if ("selection" in entry) return 0;'):
        'if ("selection" in entry || "expiredResearch" in entry) return 0;',
    ('interfaces/panel/modules/chat/draftAttachments.ts', 'if ("selection" in entry) return null;'):
        'if ("selection" in entry || "expiredResearch" in entry) return null;',
    ('interfaces/panel/modules/chat/CanvasLibrary.tsx', '            <If when={props.feedbackSession'):
        '            <If when={session || (props.feedbackSession && selectedShape())}>',
    ('interfaces/panel/modules/chat/SheetEditor.tsx',
     'open(key: ResourceKey): void; directory(): void; feedback?'):
        'open(key: ResourceKey): void; directory(): void; beginFeedback?',
}


def _chat_evidence_bounds(src):
    # The renamed declaration and recentTools share the Chat component body.
    signature = '  const resolveEvidence = (ref: EvidenceRef | null) => {'
    candidates = []
    pending = []
    in_other_block = False
    for i, line in enumerate(src):
        if line.strip() and not line.startswith('  '):
            pending.clear()
            if line.startswith('export function Chat(') or line == '}':
                in_other_block = False
            elif line.endswith('{') and line != '}) {':
                in_other_block = True
        elif not in_other_block and line == signature:
            pending.append(i)
        elif line.startswith('  const recentTools ='):
            candidates.extend((start, i) for start in pending)
            pending.clear()
    if len(candidates) != 1:
        raise StopIteration
    return candidates[0]


def count_scope(root, scope):
    selected = {'legacy': set(), 'new': set()}
    files = {}
    def matches(name, line, marker):
        text = line if marker.startswith(' ') else line.lstrip()
        renamed = _SCOPE_RENAMES.get((name, marker))
        return text.startswith(marker) or (renamed is not None and text.startswith(renamed))

    migrated = scope.get('migrated', [])
    modern = False
    if migrated:
        catalog = root / scope['catalog'][0]
        modern = 'export type CatalogRead =' in catalog.read_text(encoding='utf-8')
    for group, lines in selected.items():
        entries = scope[group].copy()
        if migrated and group == 'legacy':
            entries.extend(migrated if modern else [scope['catalog']])
        if modern and group == 'new':
            entries.extend(scope['additions'])
        for name, *bounds in entries:
            path = root / name
            if group == 'new' and not bounds and not path.exists():
                continue
            if 'generated' in path.parts or '.test.' in name or 'tests' in path.parts:
                continue
            src = path.read_text(encoding='utf-8').splitlines()
            begin, end = 0, len(src)
            if bounds:
                first, last = bounds
                try:
                    begin = next((i for i, s in enumerate(src) if matches(name, s, first)), None)
                    if begin is not None:
                        end = begin + 1 if first == last else next(
                            i for i in range(begin + 1, len(src)) if matches(name, src[i], last))
                    elif (name, first, last) == ('interfaces/panel/modules/Chat.tsx',
                                                'const selectedEvidence =', 'const recentTools ='):
                        begin, end = _chat_evidence_bounds(src)
                    else:
                        raise StopIteration
                except StopIteration:
                    raise ValueError(f'范围符号缺失 {name} {bounds}') from None
            for i, line in enumerate(src[:end]):
                if path.suffix == '.rs' and line.strip() == '#[cfg(test)]':
                    break
                if i >= begin and line.strip() and not line.lstrip().startswith('//'):
                    lines.add((name, i))
    if modern:
        for name, symbols in scope['symbols'].items():
            src = (root / name).read_text(encoding='utf-8').splitlines()
            for symbol in symbols:
                hits = {(name, i) for i, line in enumerate(src) if symbol in line and not line.lstrip().startswith('//')}
                if not hits:
                    raise ValueError(f'范围符号缺失 {name} {symbol}')
                selected['legacy'].update(hits)
    selected['new'] -= selected['legacy']
    for name, _ in selected['legacy'] | selected['new']:
        files[name] = files.get(name, 0) + 1
    return {'files': files, 'legacy': len(selected['legacy']), 'new': len(selected['new']), 'total': sum(files.values())}


def save(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False, allow_nan=False), encoding='utf-8')


def read(path):
    return json.loads(path.read_text(encoding='utf-8'))


def resolve(ref):
    return sp.check_output(['git', 'rev-parse', '--verify', '--end-of-options', ref + '^{commit}'],
                           cwd=ROOT, text=True).strip()


def archive(commit, out):
    src, marker = out / 'source', out / 'archive.commit'
    reuse = src.exists()
    if reuse and marker.read_text(encoding='utf-8-sig').strip() != commit:
        raise ValueError('归档提交不符')
    with sp.Popen(['git', 'archive', '--format=tar', commit], cwd=ROOT, stdout=sp.PIPE) as child:
        with tarfile.open(fileobj=child.stdout, mode='r|', bufsize=1024 * 1024) as tar:
            for entry in tar:
                if not reuse:
                    tar.extract(entry, src, filter='data')
                elif entry.isfile() and (src / entry.name).read_bytes() != tar.extractfile(entry).read():
                    raise ValueError(f'归档文件不符 {entry.name}')
        if child.wait():
            raise ValueError('git archive 失败')
    if not reuse:
        marker.write_text(commit, encoding='ascii')
    return src


WEB_COMMAND = ['bash', 'scripts/nsh_web_package.sh']
WEB_DIR = 'interfaces/panel/out-web/Aleph Panel'


def validate_web_build(manifest, files, revision, *, staged=False):
    record = {'revision': revision, 'command': WEB_COMMAND + ['--stage-core'], 'files': files} if staged else {
        'revision': revision, 'command': WEB_COMMAND, 'exit_code': 0, 'files': files}
    if (not isinstance(files, dict) or 'index.html' not in files
            or any(PureWindowsPath(k).anchor or '..' in PureWindowsPath(k).parts or '\\' in k
                   or PureWindowsPath(k).as_posix() != k or not re.fullmatch('[0-9a-f]{64}', v)
                   for k, v in files.items())
            or manifest != record):
        raise ValueError('Web 产物与构建不符')


def web_manifest(web, out, revision, *, create=False):
    path = out / 'web-build.json'
    files = {f.relative_to(web).as_posix(): digest(f) for f in web.rglob('*') if f.is_file()}
    manifest = {'revision': revision, 'command': WEB_COMMAND, 'exit_code': 0, 'files': files}
    validate_web_build(manifest, files, revision)
    if create:
        save(path, manifest)
    elif read(path) != manifest:
        raise ValueError('Web 打包清单与提交或产物不符')
    return manifest


def build_web(web, out, revision):
    (out / 'web-build.json').unlink(missing_ok=True)
    sp.run(WEB_COMMAND, cwd=out / 'source', check=True)
    web_manifest(web, out, revision, create=True)


def package_web(revision, out):
    out.mkdir(parents=True, exist_ok=True)
    commit = resolve(revision)
    source = archive(commit, out)
    build_web(source / WEB_DIR, out, commit)
    return 0


DRIVER_LIMIT = '仅观测驱动连接，无法验证原生客户端收到的通知。更新、突发时延和读取数不可比较。'


def notification_source(host):
    return 'client' if host == 'web' else 'driver-only'


def burst_counts(run):
    row = next(r for r in run['rows'] if r['scenario'] == 'burst')
    client = run['conditions']['host'] == 'web'
    return {'writes': len(row['writes']), 'notifications': len(row['notifications']) if client else None,
            'driver_notifications': None if client else len(row['notifications']),
            'reads': run['workbench_get']['reads']}


def compare(before: Path, after: Path, out: Path) -> int:
    try:
        a, b = [validated(folder) for folder in (before, after)]
        if (a['run'] == b['run'] or a['conditions'] != b['conditions']
                or ('mac_observer' in a['conditions'] and a['revision'] == b['revision'])):
            raise ValueError('运行重复或负载条件不一致')

        def inputs(run, scenario):
            if scenario not in ('cold', 'warm', 'drag'):
                return None
            rows = sorted((r for r in run['rows'] if r['scenario'] == scenario), key=lambda r: r['seq'])
            if scenario in ('cold', 'warm'):
                return [(r['first_workspace'], r['actions'], r['expected']) for r in rows]
            # Navigation is complete before the first measured press.
            return (run['preparation'][0]['expected'], [(r['source'], r['target']) for r in rows]) if rows else None

        client = a['conditions']['host'] == 'web'
        results, excluded = {}, {}
        for scenario in LOAD:
            if not client and scenario in ('update', 'burst'):
                excluded[scenario] = DRIVER_LIMIT
                continue
            if inputs(a, scenario) != inputs(b, scenario):
                excluded[scenario] = '工作区目标、操作路径或拖拽输入不同'
                continue
            results[scenario] = {}
            for field in ('p50_ms', 'p95_ms'):
                old, new = a['summary'][scenario][field], b['summary'][scenario][field]
                ratio = old / new if new else None
                results[scenario][field] = {'ratio': ratio, 'gap_100x': 100 - ratio if ratio else None}
        delta = {key: b['scope'][key] - a['scope'][key] for key in ('legacy', 'new', 'total')}
        delta['gap_half_lines'] = b['scope']['legacy'] - a['scope']['legacy'] / 2
        drag_passed = [r['summary']['drag']['passed'] for r in (a, b)]
        resolution = [drag_resolution(r['rows'], r['conditions']['host']) for r in (a, b)]
        report = {'host': a['conditions']['host'], 'before': a['revision'], 'after': b['revision'],
                      'latency': results, 'lines': delta, 'drag_passed': drag_passed,
                      'passed': not excluded and all(drag_passed) and all(r['product_threshold'] == 'passed' for r in resolution),
                      'excluded_scenarios': list(excluded), 'exclusion_reasons': excluded,
                      'notification_source': notification_source(a['conditions']['host']),
                      'notification_load_verified': client,
                      'limitations': [] if client else [DRIVER_LIMIT],
                      'comparable': bool(results), 'drag_resolution': resolution, 'core_options': a['conditions']['core_options'],
                      'burst': [burst_counts(r) for r in (a, b)],
                      'workbench_get': [r.get('workbench_get') for r in (a, b)]}
    except (ValueError, KeyError, OSError, TypeError, IndexError, AttributeError, RuntimeError, sp.SubprocessError) as exc:
        report = {'passed': False, 'error': str(exc)}
    save(out / 'comparison.json', report)
    return int(not report.get('comparable', False))


def client_identity(record):
    pid, created = record.get('pid'), record.get('created_filetime')
    if type(pid) is not int or pid <= 0 or type(created) is not int or not 0 < created < 2**64:
        raise ValueError('客户端进程无效')
    return pid, created


def launch_path(folder, entry):
    pid, created = client_identity(entry)
    return folder / f'launch-{pid}-{created}.json'


def read_launches(folder):
    launches = []
    for path in folder.glob('launch-*.json'):
        entry = read(path)
        if path.name != launch_path(folder, entry).name:
            raise ValueError('Web 启动记录文件名与进程实例不符')
        launches.append(entry)
    return launches


def validate_cold_clients(rows, launches):
    expected = [('cold', client_identity(row)) for row in rows if row['scenario'] == 'cold']
    for group, scenarios in (('drag', ('drag',)), ('sheet', ('edit', 'update', 'burst', 'switch'))):
        clients = {client_identity(row) for row in rows if row['scenario'] in scenarios}
        if len(clients) > 1:
            raise ValueError('场景组中途更换浏览器')
        if clients:
            expected.append((group, clients.pop()))
    if (len({client for _, client in expected}) != len(expected) or len(expected) != len(launches)
            or set(expected) != {(entry.get('group'), client_identity(entry)) for entry in launches}
            or any(entry.get('paired') is not True or entry.get('ready') is not True
                   or 204 not in entry.get('http', []) for entry in launches)):
        raise ValueError('Web 冷开必须有独立进程和真实配对记录')


SHEET = {'kind': 'sheet', 'session': 'agent:main:main:s120', 'id': 'sample-sheet'}


def sheet_entry(row):
    if row['scenario'] != 'prepare' or row['seq'] != LOAD['cold'] + 2:
        raise ValueError('缺少选表准备记录')
    return {k: row[k] for k in ('first_workspace', 'actions', 'picker_available', 'expected')}


def validate_identity(run):
    conditions, build = run['conditions'], run['build']
    host = conditions['host']
    if host not in ('windows', 'web', 'macos') or build.get('revision') != run['revision']:
        raise ValueError('宿主或构建提交不符')
    if conditions['notification_source'] != notification_source(host):
        raise ValueError('宿主与通知观测连接不符')
    hashes = [build['server_sha256'], conditions['scope'], conditions['observer']]
    if host in ('windows', 'macos'):
        hashes.append(build['host_sha256'])
        if conditions['drag_capture'] != ('macos-window-title-strip' if host == 'macos' else 'desktop-title-strip') or conditions['connection'] != 'desktop-ipc-only':
            raise ValueError('原生捕获条件不符')
        counts = run['workbench_get']
        if (counts['sheet_actions'] != run['sheet_actions'] or type(counts['sheet_entry']['picker_available']) is not bool
                or counts['sheet_entry'] != sheet_entry(run['preparation'][-1])):
            raise ValueError('独立计数轮打开表格的路径不符')
        if counts['notification_source'] != 'driver-only' or counts['client_notifications'] is not None:
            raise ValueError('无法验证原生客户端通知')
        notification_batch(counts['notifications'], SHEET, 101, 100)
        if (len(counts['notifications']) != 100 or counts['writes'] != 100 or counts['revision'] != 101
                or counts['driver_reads'] != 2 or counts['timing'] is not False):
            raise ValueError('原生读取校准不符')
    else:
        if conditions['drag_capture'] != 'cdp-screencast-png' or conditions['connection'] != 'https-loopback-paired':
            raise ValueError('Web 捕获条件不符')
        validate_web_build(run['web_build'], run['web_package'], run['revision'], staged='mac_observer' in conditions)
        if run['workbench_get'] != web_reads(run['burst_start']['websocket'], run['burst_end']['websocket']):
            raise ValueError('Web 读取计数与资源记录不符')
    if not all(re.fullmatch('[a-f0-9]{64}', value) for value in hashes):
        raise ValueError('构建或观测器摘要无效')
    for group in [('opened', 'hidden_start', 'hidden_end', 'finished'), ('drag_opened', 'drag_finished'),
                  ('sheet_opened', 'update_start', 'update_end', 'burst_start', 'burst_end', 'sheet_finished')]:
        previous = 0
        for name in group:
            snapshot = run[name]
            if (not previous <= snapshot['time_ms'] or snapshot['handles'] <= 0 or snapshot['working_set_bytes'] <= 0
                    or not snapshot['cpu_ms'] >= 0 or any(snapshot['process_io'][k] < 0 for k in
                                                       ('ReadTransferCount', 'WriteTransferCount'))):
                raise ValueError('资源采样无效')
            previous = snapshot['time_ms']
    if run['hidden_end']['time_ms'] - run['hidden_start']['time_ms'] < 1000:
        raise ValueError('隐藏观察不足一秒')


def operation_times(row, host):
    scenario = row['scenario']
    if scenario == 'cold':
        yield row['launch_ms']
    if scenario == 'edit':
        yield row['cell_click_ms']
    if scenario in ('edit', 'update', 'burst'):
        yield row['input_ms']
    if scenario in ('update', 'burst'):
        for stamp, _ in row['notifications']:
            yield stamp
    if scenario == 'drag':
        if not row['frames']:
            raise ValueError('没有拖拽帧')
        # Native sampling starts before mouse-down. Web position samples start after it.
        if host in ('windows', 'macos'):
            yield row['frames'][0][0] / 1e6
        else:
            yield row['clock_pairs'][0][0] / 1e6
    yield row['start_ms']
    yield row['visible_ms']
    if scenario == 'drag':
        if host in ('windows', 'macos'):
            yield row['release'] / 1e6
        yield row['frames'][-1][0] / 1e6
        if host == 'web':
            yield row['clock_pairs'][1][2] / 1e6


def validate_clients(run):
    rows = run['rows']
    cold = sorted((r for r in rows if r['scenario'] == 'cold'), key=lambda r: r['seq'])
    preparation = run['preparation']
    if (len(cold) != LOAD['cold'] or len({client_identity(r) for r in cold + preparation}) != len(cold) + len(preparation)
            or [r['seq'] for r in preparation] != [LOAD['cold'] + 1, LOAD['cold'] + 2]
            or any(r['scenario'] != 'prepare' for r in preparation)):
        raise ValueError('冷开进程重复或缺少分组准备')
    drag, sheet = preparation
    actions = ['sheets', SHEET['id']]
    if sheet['first_workspace'] in ('files', 'recent') and sheet.get('picker_available'):
        actions.insert(0, 'picker')
    if run['sheet_actions'] != actions:
        raise ValueError('表格打开操作序列不符')
    timeline = []
    for phase in ('cold', 'opened', 'warm', 'hidden_start', 'hidden_end', 'finished', drag, 'drag_opened',
                  'drag', 'drag_finished', sheet, 'sheet_opened', 'edit', 'update_start', 'update', 'update_end',
                  'burst_start', 'burst', 'burst_end', 'switch', 'sheet_finished'):
        if isinstance(phase, dict):
            timeline.extend(operation_times(phase, run['conditions']['host']))
        elif phase in LOAD:
            for sample in sorted((r for r in rows if r['scenario'] == phase), key=lambda r: r['seq']):
                timeline.extend(operation_times(sample, run['conditions']['host']))
        else:
            timeline.append(run[phase]['time_ms'])
    if any(not isfinite(t) or t < 0 for t in timeline) or any(a > b for a, b in pairwise(timeline)):
        raise ValueError('操作、通知或采样帧超出分组资源时间范围')
    for row in rows + preparation:
        scenario = row['scenario']
        if scenario not in ('cold', 'prepare'):
            owner = cold[-1] if scenario == 'warm' else drag if scenario == 'drag' else sheet
            if client_identity(owner) != client_identity(row) or row['start_ms'] < owner['visible_ms']:
                raise ValueError('客户端或操作时序不符')
    revision = 102 + LOAD['update']
    doc = run['final_document']
    if (doc['key'] != SHEET or doc['revision'] != str(revision)
            or doc['body']['cells']['r']['c'] != str(3201 + (revision-2) % 3)):
        raise ValueError('最终文档不符')


def css_frame(image, viewport):
    # Keep the lossless source for evidence. Only analysis uses CSS coordinates.
    from PIL import Image
    size = viewport['width'], viewport['height']
    if image.size == size:
        return image
    if image.size != (2 * size[0], 2 * size[1]):
        raise ValueError('CDP 画面与视口比例不符')
    return image.resize(size, Image.Resampling.BOX)


def validate_operation(row, folder, host, viewport=None):
    scenario, start = row['scenario'], row['start_ms']
    if scenario == 'drag':
        x, _, width, _ = row['final_bounds']
        if (row['workspace'] != 'files' or x + width // 2 != row['position'] or not row['frames']
                or any(t1 >= t2 for (t1, _), (t2, _) in pairwise(row['frames']))):
            raise ValueError('拖拽终点证据不符')
        if host == 'web':
            evidence = read(folder / f"drag-clock-{row['seq']}.json")
            before, after = row['clock_pairs']
            metadata = evidence['metadata']
            ordered = compositor_order(before, after, metadata)
            if (evidence['seq'] != row['seq'] or evidence['clock_pairs'] != row['clock_pairs'] or evidence['release_ns'] != row['release_ns']
                    or not before[2] < row['release_ns'] <= after[2]
                    or [stamp for stamp, _ in ordered] != [t for t, _ in row['frames']]):
                raise ValueError('合成帧序列截断或时序不符')
            first = next((index for (_, index), (_, pos) in zip(ordered, row['frames']) if pos == row['target']), None)
            if (first is None or metadata[first][0] != row['received_ns']
                    or metadata[first][1]['timestamp'] != row['compositor_timestamp']):
                raise ValueError('目标首帧到达时间与采集记录不符')
        elif not (row['frames'][0][1] == row['source']
                  and row['frames'][0][0] / 1e6 < start <= row['pressed_ns' if host == 'macos' else 'captured_ns'] / 1e6 <= row['move_ns'] / 1e6
                  <= row['visible_ms'] <= row['release'] / 1e6
                  and row['frames'][-1][0] >= row['release'] + 50_000_000):
            raise ValueError('拖拽输入时序不符')
        return
    if scenario in ('cold', 'warm', 'prepare'):
        if scenario == 'cold':
            receipt = read(folder / f"cold-{row['seq']}-input.json")
            identity = {k: row[k] for k in ('start_ms', 'pid', 'created_filetime', 'run', 'revision')}
            if (not 0 <= row['launch_ms'] < start or client_identity(receipt) != client_identity(row)
                    or receipt != identity | {'bounds': row['input_bounds']}):
                raise ValueError('冷开输入不符')
        first = row['first_workspace']
        preparing_drag = scenario == 'prepare' and row['seq'] == LOAD['cold'] + 1
        actions = ['open']
        if first == 'canvas' or (preparing_drag and first == 'picker'):
            actions.append('files')
        if preparing_drag and first == 'recent':
            actions.extend(['picker', 'files'])
        picker = row['picker_available']
        if (type(picker) is not bool or (first in ('recent', 'picker') and not picker)
                or (first == 'canvas' and picker) or row['actions'] != actions):
            raise ValueError('展开路径不符')
        target = 'files' if len(actions) > 1 else first
        if target not in OPEN_TEXT or row['expected'] not in OPEN_TEXT[target]:
            raise ValueError('工作区目标不符')
        expected = row['expected']
        if preparing_drag:
            empty = EMPTY_FILES[OPEN_TEXT['files'].index(expected)].replace(' ', '').rstrip('。.')
            if 'content_reference' in row:
                from PIL import Image
                if host != 'web' or expected != '会话文件' or not isinstance(row['content_observed'], str):
                    raise ValueError('文件正文参考图不适用于此样本')
                proof = row['content_reference']
                x, y, w, h = row['content_bounds']
                with Image.open(folder / f"prepare-{row['seq']}.png") as image:
                    if viewport:
                        image = css_frame(image, viewport)
                    if (w, h) != (120, 28) or not (0 <= x <= image.width-w and 0 <= y <= image.height-h):
                        raise ValueError('文件正文截图位置不符')
                    actual = file_reference(image.crop((x, y, x+w, y+h)), proof['png'])
                if actual != proof or not matches_reference(actual):
                    raise ValueError('拖拽前文件正文像素不符')
            elif not matches_text(empty.casefold(), row['content_observed'].casefold()):
                raise ValueError('拖拽前文件内容不符')
    elif scenario == 'switch':
        expected = '独立会话内容'
    else:
        if row['resource'] != SHEET:
            raise ValueError('资源身份错误')
        if scenario == 'edit':
            revision = 2
            if (row['commit'] != 'Enter' or not 0 <= row['input_ms'] <= start
                    or row['typing_ms'] != start - row['input_ms']):
                raise ValueError('提交输入时序错误')
        else:
            batch = 1 if scenario == 'update' else 100
            revision = 2 + (row['seq'] if batch == 1 else LOAD['update'] + batch)
            if row['notification_source'] != notification_source(host):
                raise ValueError('通知来源不符')
            events = notification_batch(row['notifications'], SHEET, revision, batch)
            if (row['batch'] != batch or row['events'] != batch or len(row['notifications']) != batch
                    or row['writes'] != [event['revision'] for _, event in events]
                    or not 0 <= row['input_ms'] <= events[0][0] or events[-1][0] != start):
                raise ValueError('写入与通知不符')
        if row['resource_revision'] != revision:
            raise ValueError('资源修订不符')
        expected = str(3201 + (revision-2) % 3)
    if row['expected'] != expected or not matches_text(expected, row['observed']):
        raise ValueError('画面内容不符')


def grid_headers(crop):
    from PIL import Image
    # SheetEditor puts column A above A1 and row 1 to its left. Windows OCR
    # drops isolated glyphs, so repeat the same two labels from this frame.
    labels = crop.convert('RGB').resize((116, 96))
    pair = Image.new('RGB', (152, 80), 'white')
    for x in (20, 76):
        pair.paste(labels.crop((88, 0, 116, 40)), (x, 20))
        pair.paste(labels.crop((0, 56, 28, 96)), (x + 28, 20))
    return pair


def cached_ocr(crop, scale, cache):
    key = (crop.size, scale, sha256(crop.tobytes()).digest())
    if key not in cache:
        cache[key] = recognize_crop(crop, scale)
    return cache[key]


def sheet_revision(image, bounds, cache):
    from PIL import ImageOps
    x, y, w, h = bounds
    crop = image.crop((x, y, x+w, y+h)).convert('RGB')
    if crop.getcolors(1) is not None:
        return None
    pattern = r'(?:Saved|已保存)[vV]([0-9]+)'
    match = re.fullmatch(pattern, cached_ocr(crop, 4, cache))
    if not match:
        match = re.fullmatch(pattern, cached_ocr(ImageOps.expand(crop, 6, 'white'), 3, cache))
    return match[1] if match else None


def validate_sheet_frame(row, image, cache):
    x, y, w, h = row['bounds']
    cell = image.crop((x, y, x+w, y+h)).convert('RGB')
    if (cached_ocr(cell, 4, cache) != row['expected'] or
            sheet_revision(image, row['revision_bounds'], cache) != str(row['resource_revision'])):
        raise ValueError('归档截图中的单元格值或修订不符')


def validate_open_frame(row, image, title, host, cache):
    from PIL import ImageOps

    expected = row['expected']
    observed = cached_ocr(title, 2 if host == 'web' else 1, cache)
    if host in ('windows', 'macos') and not matches_text(expected, observed) and row['scenario'] == 'prepare':
        observed = cached_ocr(ImageOps.expand(title, 10, 'white'), 1, cache)
    if not matches_text(expected, observed):
        raise ValueError('展开目标与归档截图不符')
    if expected == SHEET['id']:
        x, y, w, h = row['content_bounds']
        headers = grid_headers(image.crop((x, y, x+w, y+h)))
        if row['content_observed'] != 'A1A1' or cached_ocr(headers, 1, cache) != 'A1A1':
            raise ValueError('最近表格正文与归档截图不符')


def application_passes(host: str, row: dict) -> bool:
    """Check normalized observations only. A row cannot authenticate a capture."""
    if type(host) is not str or host not in HOSTS or type(row) is not dict:
        return False
    revision = row.get('displayed_revision')
    if (type(revision) is not str or not re.fullmatch(r'[1-9][0-9]{0,19}', revision)
            or int(revision) >= 2**64):
        return False
    executed = row.get('executed')
    if type(executed) is not bool:
        return False
    expected = dict(executed=executed, displayed_revision=revision, summary_readable=True,
                    frames_after_close=0, duplicate_writes=0, active_leases=0, implicit_sends=0,
                    skipped=False, simulated=False)
    if executed:
        expected.update(reason='', saves=1, curve_changed=True, chart_switched=True, draft_attached=True,
                        source_cleared=True, account_cleared=True, hidden_paused=True, hang_terminated=True,
                        recovered=True, history_readable=True, reopened_without_replay=True, cycles_released=True)
    else:
        reason = row.get('reason')
        if host in ('windows', 'macos') or reason not in ('remote_read_only', 'runtime_unavailable'):
            return False
        expected.update(reason=reason, saves=0)
    return row == expected and all(type(row[key]) is type(value) for key, value in expected.items())


def require_stage_adapter(stage):
    if type(stage) is not int or stage not in (1, 2, 3):
        raise ValueError('无效采集阶段')
    if stage == 3:
        # Reopen only with host observations and independent per-scene artifact checks.
        raise ValueError('阶段三缺少真实应用采集和场景截图复核适配器')


def validated(folder, *, reviewing=False):
    run = read(folder / 'run.json')
    require_stage_adapter(run['conditions'].get('stage'))
    if run.get('review_pending') and not reviewing:
        raise ValueError('采样待复核')
    if run.get('errors') or not run['rows']:
        raise ValueError('采样未完成')
    counts = run.get('workbench_get') or {}
    if counts.get('passed') is not True or type(counts.get('reads')) is not int or counts['reads'] < 0:
        raise ValueError('缺少有效读取计数')
    conditions = run['conditions']
    if (conditions['load'] != LOAD or conditions['build'] != 'release' or
            not all(conditions.get(k) for k in ('window', 'platform', 'device', 'host', 'scope', 'observer', 'connection'))):
        raise ValueError('构建或负载不符')
    if conditions['observer'] != digest(Path(__file__)) or conditions['scope'] != digest(HERE / 'host_scope.json'):
        raise ValueError('观测脚本或计量范围已变化，需同版重采')
    validate_identity(run)
    validate_clients(run)
    if conditions['host'] == 'windows' and windows_runtime(run['build']) != conditions.get('runtime'):
        raise ValueError('Windows 运行时与构建记录不符')
    if conditions['host'] == 'macos' or 'mac_observer' in conditions or conditions['platform'].lower().startswith('macos'):
        validate_mac_release(folder, run)
    elif core_options(run['core_build'], run['revision']) != conditions['core_options']:
        raise ValueError('Core 参数与运行记录不符')
    from PIL import Image
    shots = set()
    ocr_cache = {}
    if not re.fullmatch(r'[a-zA-Z0-9_-]+', run['run']) or (folder / run['run']).resolve() != folder.resolve() / run['run']:
        raise ValueError('无效运行号')
    if conditions['host'] == 'web':
        validate_cold_clients(run['rows'], read_launches(folder / run['run']))
    if any(row['scenario'] not in LOAD for row in run['rows']):
        raise ValueError('未知场景')
    viewport = conditions['window'] if conditions['host'] == 'web' and 'mac_observer' in conditions else None
    for row in run['rows'] + run['preparation']:
        validate_operation(row, folder / run['run'], conditions['host'], viewport)
        if (row['run'], row['revision'], row['device']) != (run['run'], run['revision'], conditions['device']):
            raise ValueError('样本身份不一致')
        relative = Path(row['shot'].replace('\\', '/'))
        shot = folder / relative
        if (relative.parts != (run['run'], f"{row['scenario']}-{row['seq']}.png") or shot.is_symlink()
                or shot.resolve().parent != folder.resolve() / run['run']
                or shot.resolve() in shots or digest(shot) != row['sha256']):
            raise ValueError('截图索引无效')
        shots.add(shot.resolve())
        with Image.open(shot) as im:
            if im.format != 'PNG' or row['correct'] is not True or not 0 < row['start_ms'] < row['visible_ms']:
                raise ValueError('截图格式或可见时间无效')
            if viewport:
                im = css_frame(im, viewport)
            keys = ['bounds']
            if row['scenario'] != 'drag':
                keys.append('revision_bounds' if row['scenario'] in ('update', 'burst') else 'input_bounds')
            if (row['scenario'] == 'prepare' and row['seq'] == LOAD['cold'] + 1) or row.get('expected') == SHEET['id']:
                keys.append('content_bounds')
            for key in keys:
                x, y, w, h = row[key]
                if not (0 <= x < x + w <= im.width and 0 <= y < y + h <= im.height):
                    raise ValueError('截图与元素位置不符')
            x, y, w, h = row['bounds']
            if 'content_bounds' in keys:
                cx, cy, cw, ch = row['content_bounds']
                if im.crop((cx, cy, cx+cw, cy+ch)).convert('RGB').getcolors(1) is not None:
                    raise ValueError('工作区正文为空白')
            title = im.crop((x, y, x+w, y+h)).convert('RGB')
            if title.getcolors(1) is not None:
                raise ValueError('目标区域为空白')
            if row['scenario'] in ('cold', 'warm', 'prepare'):
                validate_open_frame(row, im, title, conditions['host'], ocr_cache)
            elif row['scenario'] in ('update', 'burst') and (conditions['host'] == 'macos' or viewport):
                validate_sheet_frame(row, im, ocr_cache)
    run['summary'] = summaries(run)
    if any(s['wrong'] or s['missing'] or s['p95_ms'] is None for s in run['summary'].values()):
        raise ValueError('样本错误或缺失')
    return run


def summaries(run):
    return {name: summarize_run([r for r in run['rows'] if r['scenario'] == name], n)
            for name, n in LOAD.items()}


def digest(path):
    result = sha256()
    with path.open('rb') as f:
        for block in iter(lambda: f.read(1024 * 1024), b''):
            result.update(block)
    return result.hexdigest()


def capture(revision: str, host: str, stage: int, out: Path) -> int:
    out = out.resolve()
    darwin = sys.platform == 'darwin' and host in ('macos', 'web')
    if darwin and out.exists() and any(out.iterdir()):
        raise ValueError('macOS 采集需要空输出目录')
    conditions = {'device': platform.node(), 'platform': platform.platform(), 'host': host, 'stage': stage,
                      'build': 'release', 'load': LOAD, 'observer': digest(Path(__file__)), 'scope': digest(HERE / 'host_scope.json')}
    run = {'run': uuid.uuid4().hex, 'conditions': conditions, 'rows': [], 'errors': [], 'passed': False}
    try:
        run['revision'] = resolve(revision)
        if host == 'remote':
            run.update(client_version=None, server_version=None, link=None)
        if host == 'mobile':
            run.update(capabilities=None, fallback=None)
            conditions.pop('load')
        require_stage_adapter(stage)
        if not darwin and (host not in ('windows', 'web') or sys.platform != 'win32'):
            raise RuntimeError(f'{host} 缺少已验证的真实宿主和观测适配器')
        fresh = not (out / 'source').exists()
        release_dir = Path(os.environ.get('ALEPH_QA_MACOS_RELEASE', out)).resolve() if darwin else out
        if darwin and not release_dir.is_relative_to(ROOT):
            raise ValueError('构建必须位于本工作树')
        source = archive(run['revision'], release_dir)
        scope = read(HERE / 'host_scope.json')
        run['scope'] = count_scope(source, scope)
        if run['revision'] == resolve(OLD):
            counts = [run['scope']['files'][entry[0]] for entry in scope['legacy'][:4]]
            if counts != [417, 168, 44, 530] or run['scope']['legacy'] != 1451:
                raise ValueError(f'旧版行数不符 {counts}')
        run['version'] = (source / 'VERSION').read_text().strip()
        run['workbench_get'] = {'passed': False, 'reads': None, 'peak': None,
                                    'reason': '未取得客户端逐方法计数，进程 I/O 独立报告'}
        save(out / 'run.json', run)
        if darwin:
            macos(source, out, run)
        else:
            windows(source, out, run, fresh)
    except Exception as exc:  # noqa: BLE001 - Persist incomplete evidence for any host failure.
        run['errors'].append(f'{type(exc).__name__} {exc}')
    finally:
        run['summary'] = summaries(run) if host != 'mobile' else {}
        if host in ('windows', 'macos'):
            run['limitations'] = [DRIVER_LIMIT]
        for name, stats in run['summary'].items():
            stats['measurement'] = ('driver_event_to_data' if host in ('windows', 'macos') and name in ('update', 'burst') else
                                    'first_correct_frame' if name in ('cold', 'warm') else
                                    'event_to_data' if name in ('update', 'burst') else 'direct_feedback')
        if host != 'mobile':
            run['drag_resolution'] = drag_resolution(run['rows'], host)
        run['complete'] = (not run['errors'] and bool(run['summary']) and
                           all(not stat['wrong'] and not stat['missing'] for stat in run['summary'].values()) and
                           run.get('workbench_get', {}).get('passed', False))
        run['notification_load_verified'] = host == 'web' and run['complete']
        run['timing_passed'] = not run['errors'] and bool(run['summary']) and all(s['passed'] for s in run['summary'].values())
        run['passed'] = (run['notification_load_verified'] and run['timing_passed'] and run.get('workbench_get', {}).get('passed', False)
                         and run['drag_resolution']['product_threshold'] == 'passed')
        if darwin and run['complete']:
            pending = dict(run, review_pending=True, complete=False, passed=False, timing_passed=False,
                           notification_load_verified=False)
            save(out / 'run.json', pending)
            save(out / run['run'] / 'run.json', pending)
            try:
                validated(out, reviewing=True)
            except Exception as exc:
                run['errors'].append(f'复核失败 {type(exc).__name__} {exc}')
                run.update(complete=False, notification_load_verified=False, passed=False, timing_passed=False)
        if (out / run['run']).is_dir():
            save(out / run['run'] / 'run.json', run)
        save(out / 'run.json', run)
    print(json.dumps({'passed': run['passed'], 'errors': run['errors'], 'summary': run['summary'],
                          'notification_load_verified': run['notification_load_verified'],
                          'limitations': run.get('limitations', []), 'workbench_get': run.get('workbench_get')}))
    return int(not run['passed'])


def matrix(before, after, out, apps=False, after_server=None):
    sys.path.insert(0, str(HERE.parent))
    from catalog_matrix import run_matrix
    return run_matrix(resolve(before), resolve(after), out.resolve(), apps=apps,
                      after_server=resolve(after_server) if after_server else None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    record = commands.add_parser('capture')
    record.add_argument('--revision', required=True)
    record.add_argument('--host', required=True, choices=HOSTS)
    record.add_argument('--stage', required=True, type=int, choices=(1, 2, 3))
    diff = commands.add_parser('compare')
    pairs = commands.add_parser('matrix')
    pairs.add_argument('--apps', action='store_true', help='对比目录 v2 下的应用摘要协商')
    pairs.add_argument('--after-server', help='应用矩阵单独指定新服务提交，默认使用 --after')
    for key in ('--before', '--after'):
        pairs.add_argument(key, required=True)
        diff.add_argument(key, required=True, type=Path)
    package = commands.add_parser('package-web')
    package.add_argument('--revision', required=True)
    for command in (record, diff, package, pairs):
        command.add_argument('--out', type=Path, required=True)
    args = vars(parser.parse_args())
    return {'capture': capture, 'compare': compare, 'package-web': package_web, 'matrix': matrix}[args.pop('command')](**args)


def now():
    return time.monotonic_ns() / 1e6


async def recognize(image):
    from winrt.windows.graphics.imaging import BitmapPixelFormat, SoftwareBitmap
    from winrt.windows.media.ocr import OcrEngine
    from winrt.windows.storage.streams import DataWriter
    writer = DataWriter()
    writer.write_bytes(image.convert('RGBA').tobytes('raw', 'BGRA'))
    bitmap = SoftwareBitmap.create_copy_from_buffer(writer.detach_buffer(), BitmapPixelFormat.BGRA8, *image.size)
    engine = OcrEngine.try_create_from_user_profile_languages()
    if not engine:
        raise RuntimeError('Windows OCR 不可用')
    return ''.join((await engine.recognize_async(bitmap)).text.split())


def last_input():
    import ctypes
    info = (ctypes.c_uint32 * 2)(8, 0)
    if not ctypes.windll.user32.GetLastInputInfo(ctypes.byref(info)):
        raise ctypes.WinError()
    return info[1]


CLOSE_FILES = ('关闭会话文件', 'Close conversation files')
CLOSE_CANVAS = ('关闭画布库', 'Close Canvas library')
CLOSE_WORKSPACE = ('关闭工作区', 'Close workspace')
SEARCH = ('搜索工作区', 'Search workspace')
FILES = ('文件', 'Files')
SHEETS = ('表格', 'Sheets')
EMPTY_FILES = ('当前会话暂无文件。', 'No files in this conversation.')
OPEN_TEXT = {'files': ('会话文件', 'Conversationfiles'), 'picker': ('搜索工作区', 'Searchworkspace'),
             'recent': (SHEET['id'],)}


def pending_picker_text(rows):
    buttons = [r['name'] for r in rows if r['role'] == 'Button']
    closes = [name for name in buttons if name in CLOSE_WORKSPACE + CLOSE_FILES + CLOSE_CANVAS]
    if len(closes) > 1:
        raise RuntimeError('工作区关闭控件不唯一')
    if not closes or closes[0] not in CLOSE_WORKSPACE:
        return None
    lang = CLOSE_WORKSPACE.index(closes[0])
    if FILES[lang] not in buttons or SHEETS[lang] not in buttons:
        return None

    # The picker buttons can become visible before the header and search field.
    title = [(r['role'], r['name']) for r in rows if r['id'] == 'workspace-title']
    search = [r['name'] for r in rows if r['role'] == 'Edit' and r['name'] in SEARCH]
    opened = ('打开', 'Open')[lang]
    panes = [r['name'] for r in rows if r['id'] == 'panel-workspace-pane']
    if (title not in ([], [('Button', opened)]) or search not in ([], [SEARCH[lang]])
            or panes not in ([], [None], [''], [opened])
            or any(r['role'] == 'Edit' and r['name'] == 'A 1' for r in rows)
            or sum(name in FILES + SHEETS for name in buttons) != 2):
        raise RuntimeError('工作区选择器与对象冲突或控件不唯一')
    return None if title and search else OPEN_TEXT['picker'][lang]


def workspace_state(rows):
    names = {r['name'] for r in rows if r.get('role') == 'Button'}
    for lang, close in enumerate(CLOSE_WORKSPACE):
        if close not in names:
            continue
        title = [r['name'] for r in rows if r['id'] == 'workspace-title' and r['role'] == 'Button']
        edits = {r['name'] for r in rows if r['role'] == 'Edit'}
        if SEARCH[lang] in edits:
            if title == [('打开', 'Open')[lang]] and {FILES[lang], SHEETS[lang]} <= names:
                return 'picker', OPEN_TEXT['picker'][lang]
        elif title == [('会话文件', 'Conversation files')[lang]]:
            return 'files', OPEN_TEXT['files'][lang]
        elif title == [SHEET['id']] and 'A 1' in edits:
            return 'recent', SHEET['id']
        raise RuntimeError('工作区选择器、标题或对象不完整')
    for lang, close in enumerate(CLOSE_FILES):
        if close in names:
            return 'files', OPEN_TEXT['files'][lang]
    if names.intersection(CLOSE_CANVAS):
        return 'canvas', None
    raise RuntimeError('缺少可见的工作区关闭控件')


def recognize_crop(crop, scale):
    import asyncio
    if scale != 1:
        crop = crop.resize((scale*crop.width, scale*crop.height))
    if sys.platform == 'darwin':
        return mac.recognize(crop)
    with ThreadPoolExecutor(max_workers=1) as pool:
        return pool.submit(asyncio.run, recognize(crop)).result()


# Pin the independently rendered Noto Sans SC glyphs, not the observed screenshot.
EMPTY_ZH_REFERENCE = 'e31ddc590fc932691e7046610b661f208704c691a73000edb422391a980c0ea2'


def file_reference(crop, png):
    from base64 import b64decode
    from io import BytesIO

    from PIL import Image, ImageChops
    if not isinstance(png, str) or not png or len(png) > 32768:
        raise ValueError('文件正文参考图无效')
    raw = b64decode(png, validate=True)
    with Image.open(BytesIO(raw)) as im:
        if im.format != 'PNG' or im.size != (120, 28) or crop.size != im.size:
            raise ValueError('文件正文参考图格式或大小不符')
        reference = im.convert('RGB')
    digest = sha256(reference.tobytes()).hexdigest()
    crop = crop.convert('RGB')
    delta = [high for _, high in ImageChops.difference(crop, reference).getextrema()]
    return {'png': png, 'reference_sha256': digest, 'crop_sha256': sha256(crop.tobytes()).hexdigest(),
            'max_delta': delta}


def matches_reference(proof):
    # Chromium's compositor rounds red and green differently from the canvas.
    r, g, b = proof['max_delta']
    return proof['reference_sha256'] == EMPTY_ZH_REFERENCE and r <= 1 and g <= 1 and b == 0


class Panel:
    legacy_sheet = False

    def __init__(self, gateway, child, folder, run):
        import ctypes

        import win32gui
        import win32process
        from pywinauto import Desktop
        self.gateway, self.child, self.folder, self.run = gateway, child, folder, run
        self.gui, self.process = win32gui, win32process
        deadline = now() + 35000
        while child.poll() is None and now() < deadline:
            handles = []
            def owned(hwnd, _, handles=handles):
                if (win32process.GetWindowThreadProcessId(hwnd)[1] == child.pid
                        and win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd) == 'Aleph'):
                    handles.append(hwnd)
            win32gui.EnumWindows(owned, None)
            if len(handles) == 1:
                break
            time.sleep(.05)
        else:
            raise RuntimeError(f'没有唯一 Aleph 窗口，进程退出码 {child.poll()}')
        self.pid = child.pid
        self.created_filetime = process_created_filetime(child._handle)
        self.hwnd = handles[0]
        self.window = Desktop(backend='uia').window(handle=self.hwnd).wrapper_object()
        self.check()
        dpi = ctypes.windll.user32.GetDpiForWindow(ctypes.c_void_p(self.hwnd))
        width, height = round(1260 * dpi / 96), round(800 * dpi / 96)
        win32gui.SetWindowPos(self.hwnd, 0, 35, 35, width, height, 0x14)
        self.check()
        self.origin = win32gui.ClientToScreen(self.hwnd, (0, 0))
        self.size = win32gui.GetClientRect(self.hwnd)[2:]
        geometry = {'size': self.size, 'dpi': dpi}
        if run['conditions'].setdefault('window', geometry) != geometry:
            raise RuntimeError('窗口条件不一致')

    def resources(self):
        return counters(self.child._handle)

    def check(self):
        if (self.child.poll() is not None or self.gateway.poll() is not None
                or self.process.GetWindowThreadProcessId(self.hwnd)[1] != self.child.pid
                or self.gui.GetForegroundWindow() != self.hwnd or self.gui.IsIconic(self.hwnd)
                or not self.gui.IsWindowVisible(self.hwnd)):
            raise RuntimeError('隔离窗口丢焦或进程已退出，停止操作')
        if hasattr(self, 'size') and (self.size != self.gui.GetClientRect(self.hwnd)[2:]
                or self.origin != self.gui.ClientToScreen(self.hwnd, (0, 0))):
            raise RuntimeError('隔离窗口位置改变')

    def screen(self):
        from PIL import ImageGrab
        self.check()
        x, y = self.origin
        width, height = self.size
        for point in ((x, y), (x + width - 1, y), (x, y + height - 1),
                      (x + width - 1, y + height - 1), (x + width // 2, y + height // 2)):
            if self.gui.GetAncestor(self.gui.WindowFromPoint(point), 2) != self.hwnd:
                raise RuntimeError('隔离窗口被遮挡')
        image = ImageGrab.grab((x, y, x + width, y + height), all_screens=True)
        self.check()
        if image.size != self.size or all(lo == hi for lo, hi in image.getextrema()):
            raise RuntimeError(f'窗口截图不可用 {image.size} 预期 {self.size}')
        return image

    def tree(self):
        from _ctypes import COMError
        for _ in range(8):
            try:
                return self.snapshot()
            except COMError as exc:
                if exc.hresult != -2147220991:
                    raise
                self.check()
                time.sleep(.15)
        return self.snapshot()

    def snapshot(self):
        self.check()
        rows = []
        for node in self.window.descendants():
            info = node.element_info
            box = node.rectangle()
            rows.append({'name': info.name, 'role': info.control_type, 'id': info.automation_id,
                             'bounds': [box.left - self.origin[0], box.top - self.origin[1], box.width(), box.height()]})
        self.check()
        return rows

    def locate(self, *names, timeout=12):
        deadline = now() + timeout * 1000
        while True:
            rows = self.tree()
            for item in rows:
                x, y, w, h = item['bounds']
                if ((item['name'] in names or item['id'] in names) and
                        0 <= x < x + w <= self.size[0] and 0 <= y < y + h <= self.size[1]):
                    return item['bounds']
            if now() >= deadline:
                save(self.folder / 'unmatched.json', rows)
                self.screen().save(self.folder / 'unmatched.png')
                raise RuntimeError(f'未找到可见控件 {names}')
            time.sleep(.05)

    def hit(self, x, y):
        self.check()
        point = self.origin[0] + x, self.origin[1] + y
        if not (0 <= x < self.size[0] and 0 <= y < self.size[1]):
            raise RuntimeError('输入位置超出客户区')
        if self.gui.GetAncestor(self.gui.WindowFromPoint(point), 2) != self.hwnd:
            raise RuntimeError('输入位置被其他窗口遮挡')
        if self.gui.GetCursorPos() != self.pointer:
            raise RuntimeError('检测到外部指针移动')
        if last_input() != self.input_stamp:
            raise RuntimeError('检测到外部输入时间变化')
        return point

    def mouse(self, message, x, y, pressed=False):
        import win32api
        point = self.hit(x, y)
        if message == 0x200:
            win32api.SetCursorPos(point)
            self.pointer = point
        elif self.gui.GetCursorPos() != point:
            raise RuntimeError('指针位置变化')
        elif message == 0x201:
            if win32api.GetAsyncKeyState(1) < 0:
                raise RuntimeError('鼠标按键被占用')
            self.down = True
            win32api.mouse_event(2, 0, 0)
        elif message == 0x202:
            win32api.mouse_event(4, 0, 0)
            self.down = False
        self.input_stamp = last_input()
        self.hit(x, y)

    def click(self, rect):
        x, y, w, h = rect
        x, y = x + w // 2, y + h // 2
        self.mouse(0x200, x, y)
        time.sleep(.16)
        start = now()
        self.mouse(0x201, x, y, True)
        time.sleep(.04)
        self.mouse(0x202, x, y)
        return start

    def record(self, scenario, seq, start, end, rect, image, **fields):
        path = self.folder / f'{scenario}-{seq}.png'
        image.save(path, compress_level=1)
        row = dict(run=self.run['run'], revision=self.run['revision'], device=self.run['conditions']['device'],
                   pid=self.pid, created_filetime=self.created_filetime, scenario=scenario, seq=seq,
                   start_ms=start, visible_ms=end,
                   bounds=rect, shot=str(path.relative_to(self.folder.parent)), sha256=digest(path),
                   correct=True, **fields)
        if scenario == 'prepare':
            self.run.setdefault('preparation', []).append(row)
            return
        self.run['rows'].append(row)
        with (self.folder / 'samples.jsonl').open('a', encoding='utf-8') as log:
            print(json.dumps(row, ensure_ascii=False), file=log)

    def visible(self, scenario, seq, start, rect, expected, **fields):
        x, y, w, h = rect
        deadline = now() + 12000
        while True:
            original = self.screen()
            stamp = now()
            image = self.analysis_frame(original) if isinstance(self, WebPanel) else original
            crop = image.crop((x, y, x + w, y + h))
            if scenario == "switch" and not isinstance(self, WebPanel):
                from PIL import ImageOps
                crop = ImageOps.expand(crop, 10, "white")
            scale = 4 if expected.isdigit() else 2 if isinstance(self, WebPanel) else 1
            text = recognize_crop(crop, scale)
            correct = matches_text(expected, text)
            if scenario in ('update', 'burst') and (isinstance(self, MacPanel) or hasattr(self, 'observer')):
                correct = correct and sheet_revision(image, fields['revision_bounds'], {}) == str(fields['resource_revision'])
            if expected == SHEET['id']:
                cx, cy, cw, ch = fields['content_bounds']
                headers = grid_headers(image.crop((cx, cy, cx+cw, cy+ch)))
                fields['content_observed'] = recognize_crop(headers, 1)
                correct = correct and fields['content_observed'] == 'A1A1'
            elif 'content_bounds' in fields:
                from PIL import ImageOps
                fields.pop('content_reference', None)
                if not correct and not isinstance(self, WebPanel):
                    text = recognize_crop(ImageOps.expand(crop, 10, 'white'), scale)
                    correct = matches_text(expected, text)
                empty = EMPTY_FILES[OPEN_TEXT['files'].index(expected)].replace(' ', '').rstrip('。.')
                cx, cy, cw, ch = fields['content_bounds']
                content = image.crop((cx, cy, cx+cw, cy+ch))
                observed = recognize_crop(content, scale)
                body_ok = matches_text(empty.casefold(), observed.casefold())
                if not body_ok and not isinstance(self, WebPanel):
                    observed = recognize_crop(ImageOps.expand(content, 10, 'white'), scale)
                    body_ok = matches_text(empty.casefold(), observed.casefold())
                elif not body_ok and expected == '会话文件' and content.size == (120, 28):
                    proof = file_reference(content, self.empty_files_reference())
                    fields['content_reference'] = proof
                    body_ok = matches_reference(proof)
                fields['content_observed'] = observed
                correct = correct and body_ok
            if correct:
                if scenario in ('cold', 'warm', 'prepare'):
                    try:
                        if workspace_state(self.tree())[1] != expected:
                            raise RuntimeError('工作区在上屏时已变化')
                    except RuntimeError:
                        image.save(self.folder / f'{scenario}-{seq}-failed.png')
                        raise
                self.record(scenario, seq, start, stamp, rect, original, expected=expected, observed=text, **fields)
                return
            if now() > deadline:
                image.save(self.folder / f'{scenario}-failed.png')
                save(self.folder / f'{scenario}-failed.json', {'bounds': rect, 'text': text, **fields})
                body = f"，文件正文识别为 {fields['content_observed']}" if 'content_bounds' in fields else ''
                raise RuntimeError(f'{scenario} 未显示 {expected}，识别为 {text}{body}')
            if scenario in ("cold", "warm", "prepare"):
                rect = self.open_bounds(expected)
                x, y, w, h = rect
                if expected == SHEET['id']:
                    fields['content_bounds'] = self.grid_bounds()
                elif 'content_bounds' in fields:
                    fields['content_bounds'] = self.text_bounds(*EMPTY_FILES)
            if scenario == 'switch':
                rect = self.locate(expected)
                x, y, w, h = rect
            time.sleep(.01)

    def activate(self, rect, names):
        x, y, w, h = rect
        point = x + w // 2, y + h // 2
        self.hit(*point)
        for node in self.window.descendants(control_type='Button'):
            info = node.element_info
            if info.name not in names or info.control_type != 'Button':
                continue
            box = node.rectangle()
            if [box.left - self.origin[0], box.top - self.origin[1], box.width(), box.height()] != rect:
                continue
            if info.process_id != self.child.pid or not node.is_visible() or not node.is_enabled():
                raise RuntimeError('UIA 控件不属于测试进程或不可用')
            action = node.iface_invoke
            self.hit(*point)
            start = now()
            action.Invoke()
            self.hit(*point)
            return start
        raise RuntimeError('找不到同位置的测试按钮')

    def expand(self, scenario, seq, *, launch_ms=None):
        if scenario in ('cold', 'prepare'):
            chat = ('打开聊天 工作空间样本', 'Open chat 工作空间样本')
            self.activate(self.locate(*chat), chat)
            self.locate('固定工作空间内容')
        names = ('打开会话文件', '展开工作区', 'Open conversation files', 'Open workspace')
        opener = self.locate(*names)
        start = self.activate(opener, names)
        if scenario == 'cold':
            save(self.folder / f'cold-{seq}-input.json', {'start_ms': start, 'bounds': opener,
                 'pid': self.pid, 'created_filetime': self.created_filetime,
                 'run': self.run['run'], 'revision': self.run['revision']})
        self.locate(*CLOSE_FILES, *CLOSE_CANVAS, *CLOSE_WORKSPACE)
        rows = self.tree()
        pending = pending_picker_text(rows)
        if pending:
            deadline = now() + 12000
            current = pending
            while True:
                if now() >= deadline:
                    save(self.folder / 'unmatched.json', rows)
                    raise RuntimeError('工作区选择器、标题或对象不完整')
                if current != pending:
                    break
                time.sleep(.03)
                rows = self.tree()
                current = pending_picker_text(rows)
        first, expected = workspace_state(rows)
        if pending and (first, expected) != ('picker', pending):
            raise RuntimeError('展开期间工作区对象发生变化')
        actions = ['open']
        fields = {'picker_available': any(r['name'] in CLOSE_WORKSPACE for r in rows)}
        if scenario == 'cold':
            fields['launch_ms'] = launch_ms
        preparing_drag = scenario == 'prepare' and seq == LOAD['cold'] + 1
        if first == 'canvas' or (preparing_drag and first != 'files'):
            if first == 'recent':
                self.show_picker()
                actions.append('picker')
            actions.append('files')
            if first == 'canvas':
                if isinstance(self, WebPanel):
                    self.click_locator(self.page.get_by_label(re.compile('^(Files|文件)$')).first)
                else:
                    self.click(self.locate(*FILES))
                self.locate(*CLOSE_FILES)
                _, expected = workspace_state(self.tree())
            else:
                self.choose(FILES)
                self.locate('会话文件', 'Conversation files')
                _, expected = workspace_state(self.tree())
        if preparing_drag:
            fields['content_bounds'] = self.text_bounds(*EMPTY_FILES)
        elif expected == SHEET['id']:
            fields['content_bounds'] = self.grid_bounds()
        self.visible(scenario, seq, start, self.open_bounds(expected), expected, input_bounds=opener,
                     first_workspace=first, actions=actions, **fields)

    def grid_bounds(self):
        x, y, _, h = self.locate('A 1')
        scale = h / 28
        return [x-round(44*scale), y-round(24*scale), round(58*scale), round(48*scale)]

    def text_bounds(self, *names):
        x, y, w, h = self.locate(*names)
        # Web often exposes just the line box. Include its padding for OCR.
        if isinstance(self, WebPanel) and h < 24 and min(x, y) >= 6:
            return [x-6, y-6, w+12, h+12]
        return [x, y, w, h]

    def open_bounds(self, expected):
        if expected in OPEN_TEXT['picker']:
            return self.text_bounds(*SEARCH)
        if expected == SHEET['id']:
            return self.text_bounds('workspace-title')
        x, y, w, h = self.locate('panel-workspace-pane', '会话文件', 'Conversation files')
        self.title = [x, y, w, min(h, 145)]
        return self.title

    def show_picker(self):
        rows = self.tree()
        titles = [r['name'] for r in rows if r['id'] == 'workspace-title' and r['role'] == 'Button']
        if len(titles) != 1:
            raise RuntimeError('工作区标题按钮缺失或重复')
        title = titles[0]
        self.activate(self.locate('workspace-title'), (title,))
        self.locate(*SEARCH)

    def choose(self, names):
        rect = self.locate(*names)
        rows = self.tree()
        if (not any(r['name'] in SEARCH and r['role'] == 'Edit' for r in rows)
                or not any(r['name'] in names and r['role'] == 'Button' for r in rows)
                or not any(r['name'] in CLOSE_WORKSPACE and r['role'] == 'Button' for r in rows)):
            raise RuntimeError('选择器不再可用')
        self.activate(rect, names)
        deadline = now() + 3000
        while True:
            rows = self.tree()
            if not any(r['name'] in CLOSE_WORKSPACE for r in rows):
                raise RuntimeError('选择后缺少工作区控件')
            if not any(r['name'] in SEARCH for r in rows):
                return
            if now() >= deadline:
                raise RuntimeError('选择后工作区未切换')
            time.sleep(.03)

    def open_sheet(self, key):
        self.legacy_sheet = False
        rows = self.tree()
        state, _ = workspace_state(rows)
        actions = []
        if any(r['name'] in CLOSE_WORKSPACE for r in rows):
            if state != 'picker':
                self.show_picker()
                actions.append('picker')
            self.choose(SHEETS)
        else:
            self.click(self.locate(*SHEETS))
        item = self.locate(key['id'])
        if any(r['name'] in CLOSE_WORKSPACE for r in rows):
            self.activate(item, (key['id'],))
        else:
            self.click(item)
        cell = self.locate('A 1')
        self.run['sheet_actions'] = actions + ['sheets', key['id']]
        self.legacy_sheet = (key == SHEET and self.run['sheet_actions'] == ['sheets', SHEET['id']]
                             and self.run.get('revision') == resolve(OLD))
        return cell

    def activate_collapse(self):
        names = CLOSE_FILES + CLOSE_WORKSPACE
        self.activate(self.locate(*names), names)

    def collapse(self):
        self.activate_collapse()
        self.locate('打开会话文件', '展开工作区', 'Open conversation files', 'Open workspace')
        deadline = now() + 3000
        while True:
            rows = self.tree()
            if not rows:
                raise RuntimeError('收起后缺少无障碍树')
            if not any(r['id'] == 'panel-workspace-pane' for r in rows):
                return
            if now() > deadline:
                self.screen().save(self.folder / 'collapse-failed.png')
                raise RuntimeError('收起后仍有工作区')
            time.sleep(.03)

    def drags(self):
        x, y, width, height = self.locate('调整工作区宽度', 'Resize workspace')
        source, middle = x + width // 2, y + height // 2
        step = round(48 * self.run['conditions']['window']['dpi'] / 96)
        origin = source
        for seq in range(1, LOAD['drag'] + 1):
            target = origin - step if source == origin else origin
            source = self.drag(seq, source, target, middle, origin)
            if source not in (origin, origin - step):
                return

    def drag(self, seq, source, target, middle, origin):
        from PIL import ImageChops
        from screen_probe import capture_drag
        # Match the title glyphs at the two split positions, not the cursor.
        left, top, _, h = self.title
        left += source - origin + 8
        offset = min(source, target) - source
        x = left + offset
        width = 220 + abs(target - source)
        # macOS wraps file labels below the title. Keep the full strip for review.
        title_height = min(h, 58) if isinstance(self, MacPanel) else h
        template = self.screen().crop((left, top, left + 220, top + title_height))
        if template.convert('L').getextrema()[1] - template.convert('L').getextrema()[0] < 50:
            raise RuntimeError('标题没有可追踪标记')
        hit = []
        last = None

        def screen():
            nonlocal last
            image = last = self.strip(x, top, width, h)
            for pos in (source, target):
                delta = pos - source
                region = image.crop((delta - offset, 0, 220 + delta - offset, title_height))
                if not ImageChops.difference(template, region).getbbox():
                    if pos == target and not hit:
                        hit.append(image)
                    return pos
            return -1

        timings = {}

        def release():
            deadline = now() + 1500
            timings['deadline_ms'] = deadline
            while not self.has_capture():
                self.hit(source, middle)
                if now() >= deadline:
                    timings['failure'] = 'capture_timeout'
                    self.mouse(0x202, source, middle)
                    return time.monotonic_ns()
                time.sleep(.002)
            timings['pressed_ns' if isinstance(self, MacPanel) else 'captured_ns'] = time.monotonic_ns()
            self.mouse(0x200, target, middle, True)
            timings['move_ns'] = time.monotonic_ns()
            while not hit:
                self.hit(target, middle)
                if now() >= deadline:
                    timings['failure'] = 'target_timeout'
                    break
                if not self.has_capture():
                    timings['failure'] = 'capture_lost'
                    break
                time.sleep(.004)
            self.mouse(0x202, target, middle)
            return time.monotonic_ns()

        self.mouse(0x200, source, middle)
        time.sleep(.2)
        self.hit(source, middle)
        rect = self.locate('调整工作区宽度', 'Resize workspace')
        if rect[0] + rect[2] // 2 != source or rect[1] + rect[3] // 2 != middle:
            raise RuntimeError('按下前分隔条位置改变')
        event = capture_drag(screen, lambda: self.mouse(0x201, source, middle, True), release, source, target)
        stamp = next((t for t, pos in event['frames'] if t > event['start'] and pos == target), None)
        rows = self.tree()
        boxes = [r['bounds'] for r in rows if r['name'] in ('调整工作区宽度', 'Resize workspace')]
        rect = boxes[0] if len(boxes) == 1 else None
        position = rect[0] + rect[2] // 2 if rect and rect[1] + rect[3] // 2 == middle else None
        if 'failure' not in timings:
            try:
                if workspace_state(rows)[0] != 'files':
                    timings['failure'] = 'workspace_changed'
            except RuntimeError:
                timings['failure'] = 'workspace_missing'
        event.update(final_bounds=rect, **timings)
        if 'failure' in timings or not stamp or not hit or position != target:
            event.setdefault('failure', 'geometry_mismatch' if position != target else 'missing_frame')
            event.update(seq=seq, run=self.run['run'], revision=self.run['revision'], pid=self.pid,
                         created_filetime=self.created_filetime, capture_bounds=[x, top, width, h])
            self.run['errors'].append(f"drag {seq}: {event['failure']}")
            save(self.folder / f'drag-failed-{seq}.json', event)
            if last is not None:
                last.save(self.folder / f'drag-failed-{seq}.png')
            return position
        self.record('drag', seq, event.pop('start') / 1e6, stamp / 1e6,
                    [target - source - offset, 0, 220, title_height], hit[0], position=target,
                    workspace='files', capture_bounds=[x, top, width, h], **event)
        return position

    def has_capture(self):
        import ctypes
        from ctypes import wintypes

        class ThreadInfo(ctypes.Structure):
            _fields_ = [('size', wintypes.DWORD), ('flags', wintypes.DWORD),
                        ('active', wintypes.HWND), ('focus', wintypes.HWND),
                        ('capture', wintypes.HWND), ('menu', wintypes.HWND),
                        ('move', wintypes.HWND), ('caret', wintypes.HWND), ('rect', wintypes.RECT)]

        info = ThreadInfo()
        info.size = ctypes.sizeof(info)
        window = self.gui.WindowFromPoint(self.pointer)
        thread, pid = self.process.GetWindowThreadProcessId(window)
        if self.gui.GetAncestor(window, 2) != self.hwnd or pid != self.child.pid:
            raise RuntimeError('命中窗口不属于测试进程')
        if not ctypes.windll.user32.GetGUIThreadInfo(thread, ctypes.byref(info)):
            raise ctypes.WinError()
        capture = info.capture
        if not capture:
            return False
        if (self.process.GetWindowThreadProcessId(capture)[1] != self.child.pid
                or self.gui.GetAncestor(capture, 2) != self.hwnd
                or not (capture == window or self.gui.IsChild(window, capture) or self.gui.IsChild(capture, window))):
            raise RuntimeError('鼠标捕获窗口与测试控件不符')
        return True

    def strip(self, x, y, width, height):
        import win32ui
        from PIL import Image
        self.check()
        ox, oy = self.origin
        if not (0 <= x < x + width <= self.size[0] and 0 <= y < y + height <= self.size[1]):
            raise RuntimeError('拖拽截图超出客户区')
        for px, py in ((x, y), (x + width - 1, y + height - 1), (x + width // 2, y + height // 2)):
            if self.gui.GetAncestor(self.gui.WindowFromPoint((ox + px, oy + py)), 2) != self.hwnd:
                raise RuntimeError('拖拽标记被遮挡')
        handle = self.gui.GetDC(0)
        dc = win32ui.CreateDCFromHandle(handle)
        surface = dc.CreateCompatibleDC()
        bmp = win32ui.CreateBitmap()
        try:
            bmp.CreateCompatibleBitmap(dc, width, height)
            previous = surface.SelectObject(bmp)
            try:
                surface.BitBlt((0, 0), (width, height), dc, (ox + x, oy + y), 0x00CC0020)
                image = Image.frombytes('RGB', (width, height), bmp.GetBitmapBits(True), 'raw', 'BGRX')
            finally:
                surface.SelectObject(previous)
        finally:
            surface.DeleteDC()
            del dc
            self.gui.ReleaseDC(0, handle)
            self.gui.DeleteObject(bmp.GetHandle())
        self.check()
        return image

    def enter_value(self):
        import win32api
        time.sleep(.25)
        typing = now()
        for key in [ord(c) for c in '3201'] + [13]:
            point = self.gui.ScreenToClient(self.hwnd, self.pointer)
            self.hit(*point)
            if any(win32api.GetAsyncKeyState(k) < 0 for k in (key, 16, 17, 18, 91, 92)):
                raise RuntimeError('检测到外部按键')
            try:
                if key == 13:
                    commit = now()
                win32api.keybd_event(key, 0, 0, 0)
                self.input_stamp = last_input()
                self.hit(*point)
            finally:
                win32api.keybd_event(key, 0, 2, 0)
            self.input_stamp = last_input()
            self.hit(*point)
            if key != 13:
                time.sleep(.055)
        return typing, commit

    def click_cell(self, rect):
        return self.click(rect)

    def sheet(self, rpc, key, instance):
        from workbench_dual import sheet_edit
        cell = self.open_sheet(key)
        input_bounds = cell
        cell_click = self.click_cell(cell)
        typing, start = self.enter_value()
        cell = self.locate("A 1")
        self.visible('edit', 1, start, cell, '3201', input_bounds=input_bounds, input_ms=typing,
                     cell_click_ms=cell_click, typing_ms=start - typing, commit='Enter', resource=key, resource_revision=2)

        def verify(revision, text):
            current = rpc('workbench.get', {'key': key, 'presentation': 'editor'})
            doc = current['document']
            if (doc['key'] != key or doc['revision'] != str(revision)
                    or doc['body']['cells']['r']['c'] != text):
                raise RuntimeError('Core 修订或内容与上屏数据不符')
            self.run['final_document'] = doc

        revision = 2
        time.sleep(.5)
        verify(revision, '3201')
        first_event = len(self.events)
        for scenario, count, batch in [('update', LOAD['update'], 1), ('burst', 1, 100)]:
            if isinstance(self, WebPanel):
                self.traffic.peak = len(self.traffic.pending)
            self.run[scenario + '_start'] = self.resources()
            for seq in range(1, count + 1):
                start = now()
                offset = len(self.events)
                writes = []
                for _ in range(batch):
                    self.check()
                    text = str(3201 + (revision - 1) % 3)
                    receipt = rpc('workbench.apply', {'edit': sheet_edit(key, revision, text), 'session_instance': instance})
                    revision += 1
                    if receipt['revision'] != str(revision):
                        raise RuntimeError('更新修订错误')
                    writes.append(receipt['revision'])
                expected = {'session_key': key['session'], 'kind': 'sheet', 'id': key['id'], 'revision': str(revision)}
                deadline = now() + 2000
                while True:
                    matches = [stamp for stamp, event in self.events[offset:]
                               if all(event.get(k) == v for k, v in expected.items())]
                    if matches:
                        break
                    if now() > deadline:
                        raise RuntimeError(f'没有观测到对应修订的通知 {revision}')
                    if isinstance(self, WebPanel):
                        self.page.wait_for_timeout(5)
                    else:
                        rpc('workbench.list', {'session': key['session']})
                notifications = notification_batch(self.events[offset:], key, revision, batch)
                revision_bounds = self.locate(f'Saved v{revision}', f'已保存 v{revision}')
                cell = self.locate('A 1')
                self.visible(scenario, seq, matches[0], cell, text, batch=batch, resource=key, revision_bounds=revision_bounds,
                             resource_revision=revision, input_ms=start, events=len(notifications),
                             notifications=notifications, writes=writes,
                             notification_source=self.run['conditions']['notification_source'])
                verify(revision, text)
            self.run[scenario + '_end'] = self.resources()
        switch = self.locate('打开聊天 对照会话', 'Open chat 对照会话')
        start = self.click(switch)
        rect = self.locate('独立会话内容')
        self.visible('switch', 1, start, rect, '独立会话内容', input_bounds=switch)
        notification_batch(self.events[first_event:], key, revision, revision - 2)
        if any(r['name'] == 'A 1' for r in self.tree()):
            raise RuntimeError('切换后残留旧表格')


def process_created_filetime(process):
    import ctypes

    # Keep all 100 ns ticks; converting through datetime loses precision.
    created, exited, kernel, user = (ctypes.c_uint64() for _ in range(4))
    if not ctypes.windll.kernel32.GetProcessTimes(ctypes.c_void_p(int(process)), ctypes.byref(created),
                                                ctypes.byref(exited), ctypes.byref(kernel), ctypes.byref(user)):
        raise ctypes.WinError()
    return created.value


def counters(process):
    import ctypes

    import win32process
    handle = int(process)
    count = ctypes.c_ulong()
    if not ctypes.windll.kernel32.GetProcessHandleCount(ctypes.c_void_p(handle), ctypes.byref(count)):
        raise ctypes.WinError()
    times = win32process.GetProcessTimes(handle)
    return {'time_ms': now(), 'handles': count.value, 'working_set_bytes': win32process.GetProcessMemoryInfo(handle)['WorkingSetSize'],
                'cpu_ms': (times['UserTime'] + times['KernelTime']) / 10000, 'process_io': win32process.GetProcessIoCounters(handle)}


def profile_for_capture(root, port, web):
    from nsh_s2_shell import run as s2
    home, profile = root / 'home', root / 'profile'
    for folder in (home, profile, home / 'roaming', home / 'local', home / 'tmp'):
        folder.mkdir()
    s2.write_config(profile, port, web, tls_enabled=bool(web))
    with (profile / 'config.toml').open('a', encoding='utf-8') as config:
        language = "en" if web else "zh-Hans"
        config.write(f'\n[general]\nlanguage = "{language}"\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
    s2.seed_session_history(profile, index=False)
    for index, title, text in [(119, '对照会话', '独立会话内容'), (120, '工作空间样本', '固定工作空间内容')]:
        key = f'agent:main:main:s{index}'
        session = profile / 'data/sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
        meta = session / 'metadata.json'
        stamp = int(time.time()) - (120 - index)
        save(meta, read(meta) | {'topic': title, 'message_count': 1, 'last_active_at': stamp})
        save_line = {'id': f'sample-{index}', 'role': 'user', 'content': text, 'timestamp': stamp,
                         'metadata': None, 'input_tokens': 0, 'output_tokens': 0, 'tool_call_id': None, 'tool_name': None}
        (session / 'transcript.jsonl').write_text(json.dumps(save_line) + '\n', encoding='utf-8')
    env = ({'PATH': os.environ['PATH'], 'TMPDIR': str(home / 'tmp')} if sys.platform == 'darwin' else
           {k: v for k, v in os.environ.items() if not k.startswith('ALEPH_')})
    env.update(ALEPH_HOME=str(profile), USERPROFILE=str(home), HOME=str(home), APPDATA=str(home / 'roaming'),
               LOCALAPPDATA=str(home / 'local'), TEMP=str(home / 'tmp'), TMP=str(home / 'tmp'),
               ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_HOTKEY='disabled', NO_PROXY='127.0.0.1,localhost')
    return env


CORE_OPTIONS = ['build', '--locked', '--jobs', '1', '--release', '--config',
                'profile.release.package.alephcore.opt-level=0', '--config',
                'profile.release.package.alephcore.codegen-units=512', '-p', 'alephcore', '--bin', 'aleph-server']


def core_options(record, revision):
    command = record.get('command')
    if (record.get('revision') != revision or record.get('exit') != 0 or not command
            or Path(command[0]).name.lower() not in ('cargo', 'cargo.exe') or command[1:] != CORE_OPTIONS):
        raise ValueError('Core 构建配置、修订或退出状态不匹配')
    return command[1:]


def release_server(folder, commit):
    server = folder / 'source/target/release/aleph-server.exe'
    manifest = folder / 'build.json'
    identity = read(manifest if manifest.is_file() else folder / 'server.json')
    if identity['revision'] != commit or identity['server_sha256'] != digest(server):
        raise ValueError('Web 与 release 服务器身份不符')
    return server, identity


def windows_runtime(identity):
    if 'runtime' not in identity:
        return None
    runtime = identity['runtime']
    if (not isinstance(runtime, dict) or runtime.get('variant') != 'nsh-0.11.0-rdp'
            or not all(isinstance(runtime.get(k), str) and re.fullmatch('[0-9a-f]{64}', runtime[k])
                       for k in ('original_sha256', 'presence_sha256'))
            or runtime['original_sha256'] == runtime['presence_sha256']):
        raise ValueError('Windows 运行时配置或依赖摘要无效')
    return runtime


def release(source, out, commit, fresh):
    server, host = [source / 'target/release' / f'{name}.exe' for name in ('aleph-server', 'aleph-nsh-shell')]
    marker = out / 'build.json'
    if fresh:
        with (out / 'build.log').open('wb') as log:
            for command in (['just', 'panel-tsx-bundle'],
                            ['cargo', *CORE_OPTIONS],
                            ['cargo', 'build', '--locked', '--release', '-p', 'aleph-nsh-shell', '--features', 'packaged-tsx-panel']):
                sp.run(command, cwd=source, check=True, stdout=log, stderr=sp.STDOUT)
                if command[1:] == CORE_OPTIONS:
                    save(out / 'core-build.json', {'revision': commit, 'exit': 0, 'command': command})
        save(marker, {'revision': commit, 'server_sha256': digest(server), 'host_sha256': digest(host)})
    identity = read(marker)
    if (identity['revision'] != commit or digest(server) != identity['server_sha256']
            or digest(host) != identity['host_sha256']):
        raise ValueError('release 产物与归档不符')
    return server, host, identity


def notification_batch(events, key, revision, batch):
    identity = {'session_key': key['session'], 'kind': key['kind'], 'id': key['id']}
    matched = [(stamp, event) for stamp, event in events if all(event.get(k) == v for k, v in identity.items())]
    if ([event.get('revision') for _, event in matched] != [str(i) for i in range(revision - batch + 1, revision + 1)]
            or any(a[0] > b[0] for a, b in pairwise(matched))):
        raise ValueError('通知资源或修订序列不符')
    return matched


def record_event(events, message):
    params = message.get('params') or {}
    if message.get('method') == 'workbench.changed':
        events.append((now(), params))
    elif params.get('topic') == 'workbench.changed':
        events.append((now(), params['data']))


def decode_frame(frame):
    if isinstance(frame, bytes):
        if len(frame) < 4 or int.from_bytes(frame[:4], 'big') != len(frame) - 4:
            raise ValueError('Web v1 帧长度不符')
        frame = frame[4:]
    return json.loads(frame)


class WebTraffic:
    def __init__(self):
        self.events = []
        self.pending = set()
        self.reads = self.peak = self.sent_bytes = self.received_bytes = 0

    def sent(self, frame):
        self.sent_bytes += len(frame.encode() if isinstance(frame, str) else frame)
        request = decode_frame(frame)
        if request.get('method') == 'workbench.get':
            self.reads += 1
            self.pending.add(request['id'])
            self.peak = max(self.peak, len(self.pending))

    def received(self, frame):
        self.received_bytes += len(frame.encode() if isinstance(frame, str) else frame)
        message = decode_frame(frame)
        record_event(self.events, message)
        self.pending.discard(message.get('id'))

    def stats(self):
        return {'reads': self.reads, 'peak': self.peak, 'pending': len(self.pending),
                    'sent_bytes': self.sent_bytes, 'received_bytes': self.received_bytes}


def web_reads(start, end):
    if (start['reads'] <= 0 or start['pending'] or end['pending'] or end['reads'] < start['reads']
            or end['received_bytes'] <= start['received_bytes'] or end['sent_bytes'] < start['sent_bytes']):
        raise ValueError('Web 读取未校准、未结束或传输量无效')
    return {'passed': True, 'reads': end['reads'] - start['reads'], 'peak': end['peak'],
            'sent_bytes': end['sent_bytes'] - start['sent_bytes'],
            'received_bytes': end['received_bytes'] - start['received_bytes']}


# Keep blur evidence while Playwright is waiting, even if focus returns before the next call.
FOCUS_WATCH = """(() => {
    let lost = false;
    const blur = () => { lost = true; };
    window.addEventListener('blur', blur);
    document.addEventListener('visibilitychange', () => { if (document.hidden) blur(); });
    Object.defineProperty(window, '__alephQaFocused', {
        value: () => !lost && !document.hidden && document.hasFocus()
    });
})()"""


def position_chrome(cdp):
    own = cdp.send('Browser.getWindowForTarget')
    cdp.send('Browser.setWindowBounds', {'windowId': own['windowId'], 'bounds': {'left': 40, 'top': 38}})


BIND_CELL = """([x,y,w,h,legacySheet]) => {
    const cell = document.elementFromPoint(x+w/2, y+h/2);
    const selector = '[data-testid="panel-workspace-pane"]';
    const pane = cell?.closest(selector);
    const label = pane?.getAttribute('aria-label');
    if (label !== 'sample-sheet' && !(legacySheet && ['表格', 'Sheets'].includes(label)))
        throw Error('wrong sheet');
    let blurred = false;
    const valid = () => !blurred && cell?.tagName === 'INPUT' && cell.isConnected &&
        cell.getAttribute('aria-label') === 'A 1' && pane.getAttribute('aria-label') === label &&
        cell.closest(selector) === pane && cell.getClientRects().length > 0 &&
        cell.checkVisibility({opacityProperty:true, visibilityProperty:true});
    if (!valid()) throw Error('A 1 editor missing');
    cell.addEventListener('blur', () => { blurred = true; }, {once:true});
    return () => valid() && document.activeElement === cell;
}"""


class WebPanel(Panel):

    def __init__(self, gateway, browser, page, folder, run, *, narrow_composition=False):

        self.gateway, self.browser, self.page, self.folder, self.run = gateway, browser, page, folder, run
        self.traffic = WebTraffic()
        self.page.on('websocket', self.listen)
        self.capture_session = page.context.new_cdp_session(page)
        self.session = browser.new_browser_cdp_session()
        self.pid = next(p['id'] for p in self.session.send('SystemInfo.getProcessInfo')['processInfo'] if p['type'] == 'browser')
        if sys.platform == 'darwin':
            page.add_init_script(FOCUS_WATCH)
            page.evaluate(FOCUS_WATCH)
            mac.attach(self, run['build']['chrome'], min_width=390 if narrow_composition else 640)
            gpu = mac.gpu_identity(self.session.send('SystemInfo.getInfo')['gpu'])
            if run['conditions'].setdefault('chrome_gpu', gpu) != gpu:
                raise RuntimeError('Chrome 硬件加速条件变化')
            return
        import win32api
        handle = win32api.OpenProcess(0x1000, False, self.pid)
        try:
            self.created_filetime = process_created_filetime(handle)
        finally:
            handle.Close()

    def listen(self, socket):
        if not socket.url.endswith('/v1/ws'):
            return
        socket.on('framesent', self.traffic.sent)
        socket.on('framereceived', self.traffic.received)

    def check(self):
        if self.gateway.poll() is not None or self.page.is_closed():
            raise RuntimeError('Web 客户端或本机服务器退出')
        if hasattr(self, 'observer'):
            mac.check(self)
            if (self.page.context.pages != [self.page]
                    or (hasattr(self, 'panel_origin') and not self.page.url.startswith(self.panel_origin))
                    or not self.page.evaluate('() => window.__alephQaFocused?.()')):
                raise RuntimeError('Web 测试页面失焦或已变化')

    def align_chrome_viewport(self):
        self.check()
        conditions = self.run['conditions']
        width, height = conditions['window']['width'], conditions['window']['height']
        # Playwright can report devicePixelRatio 1 on a Retina backing surface.
        metrics = self.capture_session.send('Page.getLayoutMetrics')
        css, pixels = metrics['cssVisualViewport'], metrics['visualViewport']
        size = pixels['clientWidth'], pixels['clientHeight']
        if (css['clientWidth'], css['clientHeight']) != (width, height) or size not in (
                (width, height), (2 * width, 2 * height)):
            raise RuntimeError('Chrome 可见视口与设定尺寸或像素比例不符')
        scale = 1 if size == (width, height) else 2
        if conditions.setdefault('chrome_device_scale_factor', scale) != scale:
            raise RuntimeError('Chrome 设备像素比例变化')
        self.capture_session.send('Emulation.setDeviceMetricsOverride', {
            'width': width, 'height': height, 'screenWidth': width, 'screenHeight': height,
            'mobile': False, 'deviceScaleFactor': scale})
        self.page.wait_for_timeout(350)
        if self.screen().size != size:
            raise RuntimeError('Chrome 配对后截屏与可见视口像素尺寸不符')
        self.check()

    def screen(self):
        from base64 import b64decode
        from io import BytesIO

        from PIL import Image
        self.check()
        # Capture the full surface losslessly without waiting for Playwright's font/layout checks.
        result = self.capture_session.send('Page.captureScreenshot', {'format': 'png', 'optimizeForSpeed': True})
        return Image.open(BytesIO(b64decode(result['data']))).convert('RGB')

    def analysis_frame(self, image):
        return css_frame(image, self.run['conditions']['window']) if hasattr(self, 'observer') else image

    def empty_files_reference(self):
        return self.page.evaluate("""text => {
            const canvas = document.createElement('canvas');
            canvas.width = 120; canvas.height = 28;
            const ctx = canvas.getContext('2d');
            ctx.fillStyle = '#f7fdff'; ctx.fillRect(0, 0, 120, 28);
            ctx.fillStyle = '#636978'; ctx.font = '12px Noto Sans SC';
            ctx.fillText(text, 6, 18);
            return canvas.toDataURL().split(',')[1];
        }""", EMPTY_FILES[0])

    def tree(self):
        self.check()
        return self.page.evaluate("""() => Array.from(document.querySelectorAll('[aria-label],[data-testid]'))
            .filter(n => n.getBoundingClientRect().width > 0 && n.getBoundingClientRect().height > 0 &&
                         getComputedStyle(n).visibility === 'visible' && !n.matches(':disabled,[aria-disabled=true]'))
            .map(n => ({name:n.getAttribute('aria-label'), id:n.getAttribute('data-testid'),
                        role:n.matches('button,[role=button]') ? 'Button' :
                             n.matches('input,textarea,[role=textbox]') ? 'Edit' : 'Group'}))""")

    def locate(self, *names, timeout=12):
        self.check()
        if names[0].startswith('打开聊天') and not any(
                self.page.get_by_role('button', name=name, exact=True).count() for name in names):
            self.open_sessions()
        deadline = now() + 1000 * timeout
        while True:
            box = self.page.evaluate("""names => {
              const items = [...document.querySelectorAll('[aria-label],[data-testid],button,span')];
              for (const n of items) {
                if (!names.includes(n.getAttribute('aria-label')) && !names.includes(n.getAttribute('data-testid'))
                    && !names.includes(n.textContent.trim())) continue;
                const {x,y,width:w,height:h} = n.getBoundingClientRect();
                if (w && h && x>=0 && y>=0 && x+w<=innerWidth+1 && y+h<=innerHeight+1)
                  return [x,y,w,h].map(Math.round);
              }
            }""", list(names))
            if box:
                return box
            if now() > deadline:
                save(self.folder / 'unmatched.json', self.tree())
                self.screen().save(self.folder / 'unmatched.png')
                raise RuntimeError(f'未找到 Web 控件 {names}')
            self.page.wait_for_timeout(50)

    def grid_bounds(self):
        # PanelInput labels the inset input. SheetEditor aligns the headers with
        # its outer box, whose right edge may be clipped in a narrow pane.
        box = self.page.get_by_label('A 1', exact=True).locator('..').bounding_box()
        if not box:
            raise RuntimeError('最近表格缺少 A 1 外框')
        return [round(box['x'])-44, round(box['y'])-24, 58, 48]

    def open_sessions(self, sample=None):
        self.check()

        def button(pattern):
            return self.page.get_by_role('button', name=re.compile(pattern))

        def can_receive_click(target):
            return target.is_visible() and target.evaluate("""node => {
                const {x, y, width, height} = node.getBoundingClientRect();
                return node.contains(document.elementFromPoint(x + width/2, y + height/2)) &&
                    !node.matches(':disabled,[aria-disabled=true]');
            }""")

        def click_visible_control(*controls, wait=True):
            # DOM order can put an outgoing menu ahead of the session list.
            if wait:
                available = controls[0]
                for control in controls[1:]:
                    available = available.or_(control)
                if sample is not None:
                    available = available.or_(sample)
                available.filter(visible=True).first.wait_for(state='visible')
                self.check()
            deadline = now() + 12000
            checked_scroll = False
            while True:
                if sample is not None and can_receive_click(sample):
                    return None
                for control in controls:
                    if can_receive_click(control.first):
                        self.click_locator(control.first)
                        return control
                if not wait:
                    return None
                # During layout changes a hidden duplicate may precede the visible button.
                for control in controls:
                    target = control.filter(visible=True).first
                    if can_receive_click(target):
                        self.click_locator(target)
                        return control
                if now() >= deadline:
                    raise RuntimeError('会话导航目标不可点击')
                if not checked_scroll and sample is not None and sample.is_visible():
                    # Let Playwright reveal clipped rows only after checking the menu.
                    self.check()
                    sample.scroll_into_view_if_needed(timeout=max(1, deadline - now()))
                    self.check()
                    checked_scroll = True
                    continue
                self.page.wait_for_timeout(50)
                self.check()

        row = button(r'^(Open sessions|会话)$')
        switcher = button(r'^(Chat tools and pages|聊天工具与页面)$')
        more = button(r'^(?:More(?:,|$)|更多(?:，|$))')
        target = click_visible_control(row, switcher, more, wait=sample is not None)
        if target is None or target is row:
            return
        self.check()
        legacy = button(r'^(More: Sessions|更多：会话)$')
        chat = button(r'^(More: Chat|更多：对话|更多：聊天)$')
        target = click_visible_control(legacy, chat)
        if target is chat:
            self.check()
            click_visible_control(button(r'^(Back to sessions|返回会话列表)$'))

    def activate(self, rect, names):
        self.check()
        if names in (FILES, SHEETS, (SHEET['id'],)):
            label = re.compile('^(?:' + '|'.join(map(re.escape, names)) + ')$')
            button = self.page.get_by_role('button', name=label)
            # The pane may still be resizing when the button first becomes
            # actionable. Never repeat the actual mouse input below.
            deadline = now() + 12000
            previous = None
            while now() < deadline:
                self.check()
                button.click(trial=True, timeout=max(1, deadline - now()))
                box = button.bounding_box(timeout=max(1, deadline - now()))
                if box and box == previous:
                    rect = [box[k] for k in ('x', 'y', 'width', 'height')]
                    break
                previous = box
            else:
                raise RuntimeError('目标按钮未稳定')
        if not self.page.evaluate("""([names, [x,y,w,h]]) => {
            const node = document.elementFromPoint(x+w/2,y+h/2)?.closest('button,[role=button]');
            return node && !node.matches(':disabled,[aria-disabled=true]') &&
              names.includes(node.getAttribute('aria-label') || node.textContent.trim());
        }""", [names, rect]):
            raise RuntimeError('目标按钮已变化或不可用')
        return self.click(rect)

    def click_locator(self, locator):
        if not hasattr(self, 'observer'):
            locator.click()
            return
        self.check()
        locator.click(trial=True)
        self.check()
        box = locator.bounding_box()
        if not box or not locator.evaluate("""(node, {x,y,width,height}) =>
            node.contains(document.elementFromPoint(x+width/2, y+height/2)) &&
            !node.matches(':disabled,[aria-disabled=true]')""", box):
            raise RuntimeError('Web 目标控件已变化')
        self.click([box[k] for k in ('x', 'y', 'width', 'height')])

    def check_input(self):
        if hasattr(self, 'observer'):
            self.check()

    def click(self, rect):
        x, y, w, h = rect
        self.check_input()
        if hasattr(self, 'observer'):
            self.page.mouse.move(x + w / 2, y + h / 2)
            self.check()
            start = now()
            self.page.mouse.down()
            self.check()
            self.page.mouse.up()
        else:
            start = now()
            self.page.mouse.click(x + w / 2, y + h / 2)
        self.check_input()
        return start

    def click_cell(self, rect):
        self.check_input()
        if hasattr(self, 'observer'):
            self.cell_guard = self.page.evaluate_handle(BIND_CELL, [*rect, self.legacy_sheet])
        return self.click(rect)

    def check_cell(self):
        self.check_input()
        if hasattr(self, 'observer') and not self.cell_guard.evaluate('check => check()'):
            raise RuntimeError('A 1 编辑框已失焦或已替换')

    def enter_value(self):
        self.check_input()
        typing = now()
        if hasattr(self, 'observer'):
            for digit in '3201':
                self.check_cell()
                self.page.keyboard.type(digit)
        else:
            self.page.keyboard.type('3201')
        self.check_cell()
        commit = now()
        self.page.keyboard.press('Enter')
        self.check_input()
        return typing, commit

    def drags(self):
        for seq in range(1, LOAD['drag'] + 1):
            self.drag_frame(seq)

    def drag_frame(self, seq):
        from base64 import b64decode
        from io import BytesIO

        from PIL import Image, ImageChops
        x, y, w, h = self.locate('Resize workspace', '调整工作区宽度')
        source, middle = x + w // 2, y + h // 2
        dx = -48 if seq % 2 else 48
        left, top, _, height = self.locate('workspace-title', 'Conversation files', '会话文件')
        height = min(58, height)
        template = self.analysis_frame(self.screen()).crop((left, top, left + 160, top + height))
        low, high = template.convert('L').getextrema()
        if high - low < 50:
            raise RuntimeError('标题没有可追踪标记')
        session = self.capture_session
        received = []

        def collect(frame):
            received.append((time.monotonic_ns(), frame))
            session.send('Page.screencastFrameAck', {'sessionId': frame['sessionId']})

        session.on('Page.screencastFrame', collect)
        try:
            session.send('Page.startScreencast', {'format': 'png', 'everyNthFrame': 1})
            self.check_input()
            self.page.mouse.move(source, middle)
            self.page.wait_for_timeout(220)
            self.check_input()
            before = clock_pair()
            self.page.mouse.down()
            try:
                self.check_input()
                self.page.mouse.move(source + dx, middle)
            finally:
                self.check_input()
                self.page.mouse.up()
            release = time.monotonic_ns()
            self.page.wait_for_timeout(450)
        finally:
            session.send('Page.stopScreencast')
            session.remove_listener('Page.screencastFrame', collect)
        after = clock_pair()
        evidence = {'seq': seq, 'clock_pairs': [before, after], 'release_ns': release,
                    'metadata': [[arrival, frame['metadata']] for arrival, frame in received]}
        save(self.folder / f'drag-clock-{seq}.json', evidence)
        frames = []
        first = None
        for stamp, index in compositor_order(before, after, evidence['metadata']):
            arrival, frame = received[index]
            image = Image.open(BytesIO(b64decode(frame['data']))).convert('RGB')
            analysis = self.analysis_frame(image)
            pos = -1
            for delta in (0, dx):
                region = analysis.crop((left + delta, top, left + delta + 160, top + height))
                if not ImageChops.difference(template, region).getbbox():
                    pos = source + delta
                    break
            frames.append([stamp, pos])
            if pos == source + dx and first is None:
                first = stamp, arrival, frame['metadata']['timestamp'], image
            else:
                phase = 'tail' if first else 'prior'
                image.save(self.folder / f'drag-{seq}-{phase}-{len(frames)}.png', compress_level=1)
        if first:
            stamp, arrival, timestamp, image = first
            rect = self.locate('Resize workspace', '调整工作区宽度')
            try:
                if workspace_state(self.tree())[0] != 'files':
                    raise RuntimeError('拖拽终点已不是文件工作区')
            except RuntimeError:
                image.save(self.folder / f'drag-failed-{seq}.png')
                save(self.folder / f'drag-failed-{seq}.json', evidence | {'frames': frames})
                raise
            self.record('drag', seq, before[2] / 1e6, stamp / 1e6, [left + dx, top, 160, height], image,
                        workspace='files', position=rect[0] + rect[2] // 2, final_bounds=rect, source=source, target=source + dx,
                        frames=frames, release_ns=release, clock_pairs=[before, after], received_ns=arrival,
                        compositor_timestamp=timestamp, first_frame_upper_bound=True)
            return
        self.screen().save(self.folder / f'drag-failed-{seq}.png')
        save(self.folder / f'drag-failed-{seq}.json', evidence | {'frames': frames})
        raise RuntimeError('未观测到目标位置的有效合成帧，门槛不可判定')

    def resources(self):
        if hasattr(self, 'observer'):
            return mac.resources(self) | {'websocket': self.traffic.stats()}
        import win32api
        handle = win32api.OpenProcess(0x410, False, self.pid)
        try:
            return counters(handle) | {'websocket': self.traffic.stats()}
        finally:
            handle.Close()


def web_profile(root):
    directory = root / ('chrome-' + uuid.uuid4().hex)
    if sys.platform == 'darwin':
        directory.mkdir()
        default = directory / 'Default'
        default.mkdir()
        with (default / 'Preferences').open('x', encoding='utf-8') as preferences:
            json.dump({'translate': {'enabled': False}}, preferences)
    return directory


@contextmanager
def web_client(gateway, server, root, env, port, folder, run, group, *, viewport=None, locale='en-US',
               native_ime=False, observe_sent=None, observe_socket=None, diagnostics=True):
    from nsh_s2_shell.run import pairing_ticket
    from playwright.sync_api import Error, sync_playwright
    certificate = root / 'profile/data/tls/cert.pem'
    spki = sp.check_output(['node', '-e', """
        const {X509Certificate, createHash} = require('node:crypto');
        const cert = new X509Certificate(require('node:fs').readFileSync(process.argv[1]));
        console.log(createHash('sha256').update(cert.publicKey.export({type:'spki',format:'der'})).digest('base64'));
    """, str(certificate)], text=True).strip()
    chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', mac.CHROME if sys.platform == 'darwin' else
                       'C:/Program Files/Google/Chrome/Application/chrome.exe')
    with sync_playwright() as driver:
        try:
            viewport = viewport or {'width': 1320, 'height': 844}
            context = driver.chromium.launch_persistent_context(
                user_data_dir=web_profile(root), executable_path=chrome, locale=locale, viewport=viewport,
                headless=sys.platform != 'darwin', env=env if sys.platform == 'darwin' else None,
                service_workers='block', args=['--ignore-certificate-errors-spki-list=' + spki]
                + (['--force-renderer-accessibility'] if native_ime else []))
            browser = context.browser
            run['conditions'].update(window=viewport, browser=browser.version)
            page = context.pages[0]
            if native_ime:
                if len(context.pages) != 1 or page.url != 'about:blank':
                    raise RuntimeError('测试上下文初始页异常')
                initial, page = page, context.new_page()
                initial.close()
            if observe_socket:
                page.on('websocket', observe_socket)
            if observe_sent:
                def observe(socket):
                    if socket.url.endswith('/v1/ws'):
                        socket.on('framesent', observe_sent)
                page.on('websocket', observe)
            page.set_default_timeout(30000)
            if sys.platform == 'darwin':
                position_chrome(page.context.new_cdp_session(page))
                page.wait_for_timeout(350)
            panel = WebPanel(gateway, browser, page, folder, run,
                             narrow_composition=group == 'composition' and viewport['width'] == 390)
            progress = {'pid': panel.pid, 'created_filetime': panel.created_filetime,
                        'group': group, 'paired': False, 'http': []}
            diag = launch_path(folder, progress)
            def response(reply):
                if reply.status >= 400 or reply.url.endswith('/v1/session'):
                    progress['http'].append(reply.status)
            page.on('response', response)
            panel.check()
            panel.panel_origin = f'https://127.0.0.1:{port}/'
            page.goto(panel.panel_origin + 'v1/panel/')
            panel.check_input()
            ticket = page.get_by_placeholder('Pairing ticket or device token')
            ready = page.get_by_text('Gateway: healthy', exact=True).or_(
                page.get_by_role('textbox', name='Message', exact=True)).or_(
                page.get_by_role('button', name='Open chat 工作空间样本', exact=True))
            pair = page.get_by_text('Pair with ticket', exact=True)
            if group == 'composition' and locale == 'zh-Hans':
                ticket = ticket.or_(page.get_by_placeholder('配对票据或设备令牌'))
                pair = pair.or_(page.get_by_text('使用票据配对', exact=True))
                ready = ready.or_(page.get_by_text('Gateway 状态：healthy', exact=True)).or_(
                    page.get_by_role('textbox', name='消息', exact=True)).or_(
                    page.get_by_role('button', name='打开聊天 工作空间样本', exact=True))
            ready.or_(ticket).first.wait_for()
            panel.check()
            if ticket.is_visible():
                progress['paired'] = True
                value = pairing_ticket(server, root, env)
                panel.check()
                if sys.platform == 'darwin':
                    panel.click_locator(ticket)
                    if not ticket.evaluate('node => node === document.activeElement && !node.value'):
                        raise RuntimeError('配对输入框不可用')
                    panel.check()
                    page.keyboard.insert_text(value)
                else:
                    ticket.fill(value)
                panel.check()
                panel.click_locator(pair)
            ready.first.wait_for()
            progress['ready'] = True
            if not progress['paired'] or 204 not in progress['http']:
                raise RuntimeError('Web 缺少本轮配对确认')
            save(diag, progress)
            panel.check()
            if sys.platform == 'darwin':
                panel.align_chrome_viewport()
                if diagnostics:
                    mac.screen(panel).save(folder / f'window-{panel.pid}.png')
            yield panel
            panel.check_input()
        except Error as exc:
            from sheet_feedback import CheckFailed, ReopenStage, safe_error
            if isinstance(getattr(exc, '_sheet_reopen_stage', None), ReopenStage):
                raise CheckFailed(safe_error(exc)) from None
            if diagnostics and 'progress' in locals() and not page.is_closed():
                progress['controls'] = [n['name'] for n in panel.tree() if n['name']][:25]
                save(diag, progress)
                page.screenshot(path=str(diag.with_suffix('.png')), mask=[page.locator('input,textarea')])
            raise RuntimeError(f'Chrome {exc.__class__.__name__} {str(exc).splitlines()[0]}') from None
        finally:
            if 'context' in locals():
                context.close()


@contextmanager
def native_client(gateway, host, identity, root, env, pipe, log, folder, run):
    import ctypes

    from nsh_desktop_ipc_windows import check_windows_image
    from nsh_s2_shell.run import stop
    child = sp.Popen([host], cwd=root, env=env | {'ALEPH_SHELL_PANEL_IPC': pipe}, stdout=log, stderr=sp.STDOUT)
    try:
        check_windows_image(ctypes.WinDLL('kernel32', use_last_error=True), child, identity['host_sha256'])
        import win32api
        panel = Panel(gateway, child, folder, run)
        original = panel.pointer = panel.gui.GetCursorPos()
        panel.down = False
        panel.input_stamp = last_input()
        try:
            yield panel
        finally:
            if panel.down:
                win32api.mouse_event(4, 0, 0)
            if panel.gui.GetCursorPos() == panel.pointer:
                win32api.SetCursorPos(original)
    finally:
        stop(child)


def native_log(profile):
    files = list((profile / 'logs').glob('aleph-server.log.*'))
    if len(files) != 1:
        raise ValueError('需要隔离进程单份服务器日志')
    return files[0]


def native_reads(text, writes, driver_reads):
    clean = re.sub(r'\x1b\[[0-9;]*m', '', text)
    calls = []
    for line in clean.splitlines():
        if 'rpc request' not in line or 'middleware::metrics' not in line:
            continue
        match = re.search(r'method="?(workbench\.\w+)', line)
        if match:
            if not re.search(r'status="?ok\b', line):
                raise ValueError('工作台调用出错或日志格式不符')
            calls.append(match[1])
    if ('workbench.list' not in calls or calls.count('workbench.apply') != writes
            or calls.count('workbench.get') < driver_reads):
        raise ValueError('没有完整的已知请求日志，无法计数')
    return calls.count('workbench.get') - driver_reads


def count_native(panel, rpc, key, instance, log):
    from workbench_dual import sheet_edit
    panel.expand('prepare', LOAD['cold'] + 2)
    panel.open_sheet(key)
    time.sleep(.4)
    offset = log.stat().st_size
    rpc('workbench.list', {'session': key['session']})
    rpc('workbench.get', {'key': key})
    time.sleep(.2)
    native_reads(log.read_bytes()[offset:].decode('utf-8', errors='replace'), 0, 1)
    first_event = len(panel.events)
    for revision in range(1, 101):
        panel.check()
        text = str(3201 + (revision - 1) % 3)
        result = rpc('workbench.apply', {'edit': sheet_edit(key, revision, text), 'session_instance': instance})
        if result['revision'] != str(revision + 1):
            raise RuntimeError('计数轮修订不符')
    panel.locate('已保存 v101', 'Saved v101')
    panel.visible('check', 1, now(), panel.locate('A 1'), text)
    document = rpc('workbench.get', {'key': key})
    if document['revision'] != '101' or document['body']['cells']['r']['c'] != text:
        raise RuntimeError('计数轮最终数据不符')
    time.sleep(.5)
    panel.check()
    rpc('workbench.list', {'session': key['session']})
    notifications = notification_batch(panel.events[first_event:], key, 101, 100)
    reads = native_reads(log.read_bytes()[offset:].decode('utf-8', errors='replace'), 100, 2)
    return {'passed': True, 'reads': reads, 'writes': 100, 'driver_reads': 2, 'revision': 101, 'peak': None,
            'sheet_actions': panel.run['sheet_actions'], 'sheet_entry': sheet_entry(panel.run['preparation'][-1]),
            'timing': False, 'log_offset': offset, 'notifications': notifications,
            'notification_source': 'driver-only', 'client_notifications': None}


class MacPanel(Panel):
    def __init__(self, gateway, child, host, folder, run):
        self.gateway, self.child, self.folder, self.run = gateway, child, folder, run
        self.pid = child.pid
        mac.attach(self, host, native=True)
        self.size = run['conditions']['mac_window']['size']
        # The normalized image uses one pixel per AX point.
        run['conditions']['window'] = {'size': self.size, 'dpi': 96}
        self.locate('打开聊天 工作空间样本', 'Open chat 工作空间样本')
        self.screen().save(folder / f'window-{self.pid}.png')

    check = mac.check
    screen = mac.screen
    resources = mac.resources

    def tree(self):
        self.check()
        return self.observer('tree')['rows']

    def hit(self, x, y):
        self.check()
        if not 0 <= x < self.size[0] or not 0 <= y < self.size[1]:
            raise RuntimeError('点击位置超出窗口')

    def mouse(self, kind, x, y, held=False, *, button=None, cell=False):
        self.hit(x, y)
        target = {} if button is None else {'button': button}
        if cell:
            target['cell'] = True
            target['legacySheet'] = self.legacy_sheet
        self.observer('mouse', kind=kind, x=x, y=y, **target)

    def click_cell(self, rect):
        return self.click(rect, cell=True)

    def click(self, rect, *, button=None, resolve=None, cell=False):
        x, y, w, h = rect
        point = x + w // 2, y + h // 2
        self.mouse(0x200, *point)
        if button is not None and resolve() != button:
            raise RuntimeError('AX 按钮已变化')
        start = now()
        self.mouse(0x201, *point, button=button, cell=cell)
        self.mouse(0x202, *point)
        return start

    def activate_collapse(self):
        names = CLOSE_FILES + CLOSE_WORKSPACE
        deadline = now() + 1000
        identity = None

        def resolve():
            nonlocal identity
            targets = [row for row in self.tree() if row['role'] == 'Button' and row['name'] in names]
            if len(targets) != 1:
                raise RuntimeError('AX 收起按钮缺失或不唯一')
            target = targets[0]
            current = target['name'], target['id']
            if identity is not None and current != identity:
                raise RuntimeError('AX 收起按钮已替换')
            identity = current
            x, y, w, h = target['bounds']
            if not (0 <= x < x + w <= self.size[0] and 0 <= y < y + h <= self.size[1]):
                raise RuntimeError('AX 收起按钮超出窗口')
            return {key: target[key] for key in ('name', 'role', 'bounds')}

        previous = None
        stable = 0
        while now() < deadline:
            button = resolve()
            remaining = deadline - now()
            if remaining <= 0:
                break
            stable = stable + 1 if button == previous else 1
            if stable == 3:
                return self.click(button['bounds'], button=button, resolve=resolve)
            previous = button
            time.sleep(min(.05, remaining / 1000))
        raise RuntimeError('AX 收起按钮未稳定')

    def activate(self, rect, names):
        picker = names in (FILES, SHEETS)

        def resolve():
            rows = self.tree()
            targets = [r for r in rows if r['name'] in names and r['role'] == 'Button'
                       and (picker or r['bounds'] == rect)]
            if picker and (len(targets) != 1 or workspace_state(rows)[0] != 'picker'):
                raise RuntimeError('选择器不再可用')
            if not targets:
                raise RuntimeError('AX 按钮已变化')
            target = targets[0]
            x, y, w, h = target['bounds']
            if picker and not (0 <= x < x + w <= self.size[0] and 0 <= y < y + h <= self.size[1]):
                raise RuntimeError('选择器目标超出窗口')
            return {key: target[key] for key in ('name', 'role', 'bounds')}

        if picker:
            resolve()
            time.sleep(.65)
        button = resolve()
        if picker and resolve() != button:
            raise RuntimeError('AX 按钮已变化')
        return self.click(button['bounds'], button=button, resolve=resolve)

    def has_capture(self):
        # The observer tracks the held press independently of OS capture.
        return self.observer('check')['down']

    def strip(self, x, y, width, height):
        return mac.screen(self, [x, y, width, height])

    def enter_value(self):
        time.sleep(.25)
        typing = now()
        for code in (20, 19, 29, 18):  # ANSI 3, 2, 0, 1
            self.check()
            self.observer('key', code=code)
            time.sleep(.055)
        commit = now()
        self.observer('key', code=36)
        return typing, commit


@contextmanager
def mac_client(gateway, host, identity, root, env, pipe, log, folder, run):
    from nsh_s2_shell.run import stop
    if digest(host) != identity['host_sha256']:
        raise ValueError('启动前宿主已变化')
    child = sp.Popen([host], cwd=root, env=env | {'ALEPH_SHELL_PANEL_IPC': pipe}, stdout=log, stderr=sp.STDOUT,
                     start_new_session=True)
    try:
        yield MacPanel(gateway, child, host, folder, run)
    finally:
        stop(child)


def mac_observer():
    return {path.name: digest(path) for path in [*mac.SOURCES, HERE / 'adaptive_macos.py', HERE / 'baseline.py',
                                                   HERE / 'metrics.py', HERE / 'screen_probe.py']}


def mac_artifacts(source, revision):
    import mmap
    if (source.is_symlink() or not source.is_relative_to(ROOT)
            or (source.parent / 'archive.commit').read_text().strip() != revision):
        raise ValueError('缺少本工作树的独立归档')
    binaries = source / 'target/release'
    build = {'revision': revision, 'archive': str(source.parent.relative_to(ROOT)),
             'provider_revision': (source / 'VERSION').read_text().strip()}
    for key, name in [('server', 'aleph-server'), ('host', 'aleph-nsh-shell')]:
        binary = binaries / name
        if binary.resolve() != binary or not os.access(binary, os.X_OK):
            raise ValueError('缺少独立 release 产物')
        build[key + '_sha256'] = digest(binary)
    bundle = source / 'interfaces/panel/out-bundle'
    build['panel'] = {name: digest(bundle / name) for name in ('bundle.js', 'capabilities.json')}
    with (binaries / 'aleph-nsh-shell').open('rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as shell:
        for name in build['panel']:
            payload = (bundle / name).read_bytes()
            if not payload or shell.find(payload) < 0:
                raise ValueError('宿主与内嵌 Panel 构建不符')
    build['web_package'] = mac_web_files(source)
    return build


MAC_RELEASE_POLICY = 'cargo-env-v3'


def prepare_mac_release(source, revision):
    import baseline
    out = source.parent
    if source.resolve() != source or not source.is_relative_to(ROOT) or source.name != 'source':
        raise ValueError('缺少本工作树的独立归档')
    receipt = out / 'mac-release.json'
    if receipt.is_symlink():
        raise ValueError('构建收据路径不符')
    if receipt.exists():
        return
    # Even empty RUSTFLAGS can mask the archive's configured compiler flags.
    for key, value in os.environ.items():
        if key == 'CARGO_BUILD_JOBS' or (key == 'RUSTC_WRAPPER' and not value):
            continue
        if (key.startswith(('CARGO_PROFILE_', 'CARGO_BUILD_', 'CARGO_TARGET_'))
                or key in ('CARGO_INCREMENTAL', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS',
                           'RUSTC', 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER')):
            raise ValueError(f'构建环境含外部编译覆盖参数 {key}')
    # Cargo may restore a removed executable from either internal layout.
    binaries = source / 'target/release'
    previous = out / ('unverified-' + uuid.uuid4().hex)
    for package, name in [('alephcore', 'aleph-server'), ('aleph-nsh-shell', 'aleph-nsh-shell')]:
        stem = name.replace('-', '_')
        deps = (path for path in (binaries / 'deps').glob(stem + '-*')
                if re.fullmatch(stem + '-[0-9a-f]+', path.name))
        builds = (path for path in (binaries / 'build' / package).glob('*/out/' + stem)
                  if re.fullmatch('[0-9a-f]+', path.parent.parent.name))
        for path in [binaries / name, *deps, *builds]:
            if path.resolve() != path:
                raise ValueError('构建产物路径不符')
            if path.is_file():
                destination = previous / path.relative_to(binaries)
                destination.parent.mkdir(parents=True, exist_ok=True)
                path.rename(destination)
    commands = []
    baseline.release(out, revision, executed=commands)
    if commands != baseline.RELEASE_COMMANDS or archive(revision, out) != source:
        raise ValueError('生产构建命令或归档不符')
    save(receipt, dict(policy=MAC_RELEASE_POLICY, commands=commands, artifacts=mac_artifacts(source, revision),
                       builder=digest(HERE / 'baseline.py')))


def mac_build(source, revision, web):
    import baseline
    receipt = source.parent / 'mac-release.json'
    if not receipt.is_file() or receipt.is_symlink():
        raise ValueError('缺少生产构建收据')
    build = mac_artifacts(source, revision)
    if read(receipt) != dict(policy=MAC_RELEASE_POLICY, commands=baseline.RELEASE_COMMANDS,
                             artifacts=build, builder=digest(HERE / 'baseline.py')):
        raise ValueError('生产构建收据不符')
    build['receipt_sha256'] = digest(receipt)
    if web:
        chrome = Path(os.environ.get('ALEPH_BROWSER_LIVE_CHROME_PATH', mac.CHROME)).resolve()
        build.update(chrome=str(chrome), chrome_sha256=digest(chrome))
    return build


def mac_web_files(source):
    files = {}
    for folder in (source / WEB_DIR, source / 'target/nsh-web-panel'):
        current = {f.relative_to(folder).as_posix(): digest(f) for f in folder.rglob('*') if f.is_file()}
        if 'index.html' not in current or (files and current != files):
            raise ValueError('Web 打包与 Core 暂存不符')
        files = current
    return files


def validate_mac_release(folder, run):
    from baseline import MAC_OPTIONS
    conditions, build = run['conditions'], run['build']
    web = conditions['host'] == 'web'
    if (sys.platform != 'darwin' or conditions['host'] not in ('web', 'macos') or not conditions['metal']
            or not conditions['mac_window']['size'] or conditions['mac_observer'] != mac_observer()
            or conditions['core_options'] != MAC_OPTIONS or conditions['device'] != platform.node()
            or conditions['platform'] != platform.platform() or resolve(run['revision']) != run['revision']):
        raise ValueError('macOS 观测器、机器或构建参数不符')
    if not web:
        mac.native_scale(conditions['mac_window'])
    release_dir = (ROOT / build['archive']).resolve()
    if not release_dir.is_relative_to(ROOT) or not (release_dir / 'source').is_dir():
        raise ValueError('缺少原始构建归档')
    source = archive(run['revision'], release_dir)
    if (mac_build(source, run['revision'], web) != build or read(folder / 'build.json') != build
            or count_scope(source, read(HERE / 'host_scope.json')) != run['scope']):
        raise ValueError('macOS 构建或计量范围已变化')
    if web:
        gpu = conditions['chrome_gpu']
        mac.gpu_identity({'featureStatus': {'gpu_compositing': gpu['compositing']}, 'auxAttributes': {'glRenderer': gpu['renderer']}})
        if build['web_package'] != run['web_package'] or conditions['chrome_sha256'] != build['chrome_sha256']:
            raise ValueError('Web 产物已变化')
    evidence = folder / run['run']
    if not re.fullmatch('[a-f0-9]{32}', run['run']) or evidence.resolve() != folder.resolve() / run['run']:
        raise ValueError('无效运行号')
    if read(evidence / 'run.json') != run:
        raise ValueError('运行副本不符')
    if [json.loads(line) for line in (evidence / 'samples.jsonl').read_text().splitlines()] != run['rows']:
        raise ValueError('原始采样与报告不符')
    from PIL import Image
    for row in [r for r in run['rows'] if r['scenario'] == 'cold'] + run['preparation']:
        name = f"window-{row['pid']}.png"
        if (evidence / name).is_symlink() or digest(evidence / name) != run['windows'][name]:
            raise ValueError('窗口画面不符')
        with Image.open(evidence / name) as image:
            if image.format != 'PNG' or list(image.size) != conditions['mac_window']['size'] or image.getcolors(1) is not None:
                raise ValueError('窗口画面尺寸不符或空白')
    if not web:
        counts = evidence / 'counts'
        if (read(counts / 'run.json')['workbench_get'] != run['workbench_get']
                or digest(counts / 'metrics.log') != run['metrics_sha256']
                or native_reads((counts / 'metrics.log').read_text(), 100, 2) != run['workbench_get']['reads']):
            raise ValueError('独立计数轮不符')


def macos(source, out, run):
    from baseline import MAC_OPTIONS
    conditions = run['conditions']
    web = source / WEB_DIR if conditions['host'] == 'web' else None
    conditions.update(mac_observer=mac_observer(), core_options=MAC_OPTIONS, groups=['cold+warm', 'drag', 'sheet'],
                      notification_source=notification_source(conditions['host']), **mac.probe()('preflight'))
    mac.verify_ocr()
    prepare_mac_release(source, run['revision'])
    host, server = source / 'target/release/aleph-nsh-shell', source / 'target/release/aleph-server'
    identity = run['build'] = mac_build(source, run['revision'], web)
    save(out / 'build.json', identity)
    if web:
        conditions.update(connection='https-loopback-paired', cold_interval_s=22, drag_capture='cdp-screencast-png',
                          chrome_sha256=identity['chrome_sha256'])
        run['web_package'] = identity['web_package']
        run['web_build'] = {'revision': run['revision'], 'command': WEB_COMMAND + ['--stage-core'],
                            'files': run['web_package']}
    else:
        conditions.update(connection='desktop-ipc-only', drag_capture='macos-window-title-strip', workspace_input='window-checked-hid-mouse')
    run_sessions(server, host, identity, web, out, run)
    evidence = out / run['run']
    run['windows'] = {p.name: digest(p) for p in evidence.glob('window-*.png')}
    if not web:
        run['metrics_sha256'] = digest(evidence / 'counts/metrics.log')


def windows(source, out, run, fresh):
    import ctypes
    sys.path.insert(0, str(HERE.parent))
    web = None
    if run['conditions']['host'] == 'web':
        web = source / WEB_DIR
        if fresh:
            build_web(web, out, run['revision'])
        run['web_build'] = web_manifest(web, out, run['revision'])
        run['web_package'] = run['web_build']['files']
        sibling = out.parent / 'windows'
        server, identity = release_server(sibling, run['revision'])
        host = None
        run['conditions'].update(connection='https-loopback-paired', cold_interval_s=22, groups=['cold+warm', 'drag', 'sheet'], drag_capture='cdp-screencast-png')
    else:
        server, host, identity = release(source, out, run['revision'], fresh)
        runtime = windows_runtime(identity)
        if runtime is not None:
            run['conditions']['runtime'] = runtime
        ctypes.windll.user32.SetProcessDPIAware()
        import pywinauto
        run['conditions'].update(connection='desktop-ipc-only', automation=pywinauto.__version__,
                                 groups=['cold+warm', 'drag', 'sheet'], drag_capture='desktop-title-strip',
                                 workspace_input='uia-invoke',
                                 screen=[ctypes.windll.user32.GetSystemMetrics(i) for i in (0, 1)])
    run['conditions']['notification_source'] = notification_source(run['conditions']['host'])
    run['core_build'] = read((sibling if web else out) / 'core-build.json')
    run['conditions']['core_options'] = core_options(run['core_build'], run['revision'])
    run['build'] = identity
    run_sessions(server, host, identity, web, out, run)


def run_sessions(server, host, identity, web, out, run):
    folder = out / run['run']
    folder.mkdir()
    session(server, host, identity, web, folder, run)
    if not web:
        counts = folder / 'counts'
        counts.mkdir()
        separate = {'run': run['run'], 'revision': run['revision'], 'conditions': run['conditions'].copy(), 'rows': []}
        try:
            session(server, host, identity, None, counts, separate, counting=True)
            run['workbench_get'] = separate['workbench_get']
        except (OSError, ValueError, RuntimeError) as exc:
            run['workbench_get']['reason'] = str(exc)
        finally:
            save(counts / 'run.json', separate)


@contextmanager
def capture_paths(folder, purpose):
    import tempfile
    if sys.platform != 'darwin':
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            yield Path(tmp), rf'\\.\pipe\aleph-{purpose}-' + uuid.uuid4().hex
        return
    # IPC requires trusted ancestors even when the checkout is on an external volume.
    with (tempfile.TemporaryDirectory(dir=ROOT / 'target/qa') as tmp,
          tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
        pipe = str(Path(runtime) / 'g.sock')
        if len(os.fsencode(pipe)) >= 104:
            raise ValueError('macOS IPC 路径过长')
        yield Path(tmp), pipe


def session(server, host, identity, web, folder, run, counting=False):
    from nsh_s2_shell import run as s2
    darwin = sys.platform == 'darwin'
    with capture_paths(folder, 'workspace') as (root, pipe), (folder / 'desktop.log').open('wb') as log:
        port = s2.fixture_port()
        env = profile_for_capture(root, port, web)
        env.pop('RUST_LOG', None)
        if counting:
            env['RUST_LOG'] = 'alephcore::gateway::middleware::metrics=debug'
        gateway = sp.Popen([server, '--config', str(root / 'profile/config.toml'), '--bundled-content-only',
                            '--desktop-ipc', pipe, *(['--bind', '127.0.0.1', '--port', str(port)] if web else ['--desktop-ipc-only']),
                            '--desktop-shutdown-stdin', 'start'],
                           cwd=root, env=env, stdin=sp.PIPE, stdout=log, stderr=sp.STDOUT,
                           creationflags=0 if darwin else sp.CREATE_NO_WINDOW)
        try:
            events = []
            if darwin:
                mac.process(gateway.pid, server)
                deadline = now() + 120000
                while not Path(pipe).is_socket() or (web and not (root / 'profile/data/tls/cert.pem').is_file()):
                    if gateway.poll() is not None or now() >= deadline:
                        raise RuntimeError('隔离 Gateway 未就绪')
                    time.sleep(.05)
            with s2.desktop_rpc(pipe, child=gateway, observe_event=lambda f: record_event(events, f),
                                expected=identity['server_sha256'],
                                features=['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1']) as rpc:
                key = SHEET
                instance = rpc('workbench.list', {'session': key['session'], 'presentation': 'editor'})['session_instance']
                body = {'kind': 'sheet', 'rows': ['r'], 'columns': ['c'], 'cells': {}}
                rpc('workbench.create', {'document': {'key': key, 'revision': '0', 'body': body},
                                             'request_id': str(uuid.uuid4()), 'session_instance': instance})
                launch = None
                groups = ['cold'] * LOAD['cold'] + ['drag', 'sheet']
                for seq, group in enumerate(groups, 1):
                    # Pairing and WebSocket upgrades share the ten-per-minute auth window.
                    if web and launch is not None:
                        interval = run['conditions']['cold_interval_s']
                        time.sleep(max(0, interval - (now() - launch) / 1000))
                    launch = now()
                    client = (web_client(gateway, server, root, env, port, folder, run, group) if web else
                              (mac_client if darwin else native_client)(gateway, host, identity, root, env, pipe, log, folder, run))
                    with client as panel:
                        panel.events = panel.traffic.events if web else events
                        if counting:
                            run['workbench_get'] = count_native(panel, rpc, key, instance, native_log(root / 'profile'))
                            break
                        if group != 'cold':
                            panel.expand('prepare', seq)
                            if now() - launch > 30000:
                                raise RuntimeError('准备过久，未开始连续操作')
                            run[group + '_opened'] = panel.resources()
                            if group == 'drag':
                                panel.drags()
                            else:
                                panel.sheet(rpc, key, instance)
                                if web:
                                    start, end = [run[k]['websocket'] for k in ('burst_start', 'burst_end')]
                                    run['workbench_get'] = web_reads(start, end)
                            run[group + '_finished'] = panel.resources()
                            continue
                        panel.expand('cold', seq, launch_ms=launch)
                        save(folder / 'progress.json', {'cold': seq, 'pid': panel.pid,
                                                        'created_filetime': panel.created_filetime})
                        if seq != LOAD['cold']:
                            continue
                        run['opened'] = panel.resources()
                        for index in range(1, LOAD['warm'] + 1):
                            panel.collapse()
                            panel.expand('warm', index)
                        panel.collapse()
                        run['hidden_start'] = panel.resources()
                        if web:
                            panel.page.wait_for_timeout(1000)
                        else:
                            time.sleep(1)
                        panel.check()
                        run['hidden_end'] = panel.resources()
                        run['finished'] = panel.resources()
        finally:
            try:
                gateway.communicate(input=b'\n', timeout=90)
            finally:
                s2.stop(gateway)
        if web:
            validate_cold_clients(run['rows'], read_launches(folder))
        if counting:
            offset = run['workbench_get']['log_offset'] if darwin else 0
            raw = native_log(root / 'profile').read_bytes()[offset:].decode('utf-8', errors='replace')
            (folder / 'metrics.log').write_text('\n'.join(line for line in raw.splitlines()
                if 'middleware::metrics' in line and 'rpc request' in line), encoding='utf-8')
        if gateway.returncode:
            raise RuntimeError(f'Gateway 退出码 {gateway.returncode}')


if __name__ == '__main__':
    raise SystemExit(main())
