"""Measure an already configured Aleph Web Panel in Windows Edge. See first_ai_startup.md."""
import argparse
import json
import math
import os
from pathlib import Path
import shlex
import statistics
import subprocess
import sys
import time
from urllib.parse import urlsplit

if __package__:
    from .nsh_panel_parity import DEFAULT_THRESHOLDS, ratio
else:
    from nsh_panel_parity import DEFAULT_THRESHOLDS, ratio

ROOT = Path(__file__).resolve().parents[1] / '.superpowers' / 'first-ai'
DEFAULT_URL = 'http://127.0.0.1:18790/v1/panel/'
VARIANTS = ('baseline', 'candidate')
METRICS = ('first_contentful_paint_ms', 'composer_ready_ms')

# Observe the real Chat.tsx input without typing, focusing it or sending a message.
OBSERVE = """() => {
    const input = document.querySelector(
        'textarea[aria-label="Message"],textarea[aria-label="消息"],'+
        'textarea[placeholder="Message Aleph"],textarea[placeholder="发送消息…"]');
    if (!input || input.matches(':disabled,:read-only') || document.hidden ||
        !input.checkVisibility({opacityProperty: true, visibilityProperty: true})) return false;
    const rect = input.getBoundingClientRect();
    if (document.elementFromPoint(rect.x + rect.width/2, rect.y + rect.height/2) !== input)
        return false;
    const paint = performance.getEntriesByName('first-contentful-paint')[0];
    if (!paint) return false;
    return {first_contentful_paint_ms: paint.startTime, composer_ready_ms: performance.now()};
}"""


def hello_response(frame):
    if not isinstance(frame, bytes) or len(frame) < 5 or int.from_bytes(frame[:4], 'big') != len(frame) - 4:
        return False
    try:
        reply = json.loads(frame[4:])
    except (ValueError, UnicodeError):
        return False
    return (isinstance(reply, dict) and reply.get('id') == 1 and
            isinstance(reply.get('result'), dict) and 'limits' in reply['result'])


def measure(variant, mode, setup):
    from playwright.sync_api import sync_playwright

    url = os.environ.get(f'ALEPH_{variant.upper()}_URL', DEFAULT_URL)
    parts = urlsplit(url)
    if (parts.scheme not in ('http', 'https') or not parts.hostname or parts.username is not None
            or parts.query or parts.fragment or parts.path != '/v1/panel/'):
        raise ValueError('expected a clean Gateway URL ending in /v1/panel/')
    ws_url = ('wss' if parts.scheme == 'https' else 'ws') + '://' + parts.netloc + '/v1/ws'
    with sync_playwright() as playwright:
        context = playwright.chromium.launch_persistent_context(
            ROOT / variant / mode, channel='msedge', headless=False,
            viewport={'width': 1280, 'height': 800})
        try:
            page = context.pages[0]
            if mode == 'cold':
                context.new_cdp_session(page).send('Network.clearBrowserCache')
            connected = False

            def received(frame):
                nonlocal connected
                if not connected:
                    connected = hello_response(frame)

            def socket_opened(socket):
                if socket.url == ws_url:
                    socket.on('framereceived', received)

            page.on('websocket', socket_opened)
            response = page.goto(url, wait_until='commit')
            if not response or not response.ok or page.url != url:
                raise RuntimeError('Panel navigation failed or redirected')
            if setup:
                input('请在 Edge 完成配对，确认聊天页正常显示后按回车。')
                return None
            metrics = page.wait_for_function(OBSERVE, timeout=30000).json_value()
            deadline = time.monotonic() + 10
            while not connected and time.monotonic() < deadline:
                page.wait_for_timeout(50)
            if not connected:
                raise RuntimeError('missing successful Gateway system.hello')
            return dict(metrics, browser=context.browser.version, url=url,
                        variant=variant, mode=mode, timestamp_ns=time.time_ns())
        finally:
            context.close()


def summarize(rows, mode, runs):
    groups = {}
    for row in rows:
        if row['mode'] != mode or row['variant'] not in VARIANTS:
            raise ValueError('unexpected mode or variant')
        groups.setdefault(row['variant'], []).append(row)
    if len({row['browser'] for row in rows}) != 1:
        raise ValueError('missing or mixed browser versions')
    failures = []
    result = {}
    for metric in METRICS:
        stats = result[metric] = {}
        for variant in VARIANTS:
            data = groups.get(variant, [])
            if len(data) != runs or len({r['url'] for r in data}) != 1:
                raise ValueError('unexpected sample count or mixed URLs')
            values = sorted(r[metric] for r in data)
            if any(not math.isfinite(v) or v <= 0 for v in values):
                raise ValueError('invalid event clock')
            q1, _, q3 = statistics.quantiles(values, method='inclusive')
            fence = 1.5 * (q3 - q1)
            stats[variant] = dict(count=runs, median=statistics.median(values),
                                  p95=values[math.ceil(.95 * runs) - 1],
                                  outliers=[v for v in values if not q1 - fence <= v <= q3 + fence])
        for key in ('median', 'p95'):
            change = ratio(stats['candidate'][key], stats['baseline'][key])
            stats[key + '_change_percent'] = round((change - 1) * 100, 2)
            if change > DEFAULT_THRESHOLDS['latency_' + key + '_ratio']:
                failures.append(f'{metric}:{key}')
    return dict(metrics=result, failures=failures)


def benchmark(mode, reverse):
    if not os.getenv('ALEPH_CANDIDATE_URL') or os.getenv('ALEPH_CANDIDATE_URL') == os.getenv(
            'ALEPH_BASELINE_URL', DEFAULT_URL):
        raise ValueError('configure distinct baseline and candidate Gateway URLs')
    folder = ROOT / f'{mode}-{time.time_ns()}'
    folder.mkdir(parents=True)
    print(folder, flush=True)
    order = VARIANTS[::-1] if reverse else VARIANTS
    warmups = 3 if mode == 'warm' else 0
    # Hyperfine otherwise benchmarks each command in one uninterrupted batch.
    for index in range(-warmups, 20):
        output = folder / ('warmups.jsonl' if index < 0 else 'samples.jsonl')
        commands = [shlex.join([
            Path(sys.executable).as_posix(), Path(__file__).resolve().as_posix(), '--variant', variant,
            '--mode', mode, '--output', output.as_posix()]) for variant in order]
        subprocess.run(['hyperfine', '-N', '--runs', '1', '--show-output',
                        '--export-json', str(folder / f'pair-{index}.json'), *commands], check=True)
    return folder / 'samples.jsonl'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mode', choices=('warm', 'cold'), required=True)
    command = parser.add_mutually_exclusive_group(required=True)
    command.add_argument('--variant', choices=VARIANTS)
    command.add_argument('--benchmark', action='store_true')
    parser.add_argument('--reverse', action='store_true')
    command.add_argument('--report', type=Path)
    parser.add_argument('--setup', action='store_true')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.setup and not args.variant:
        parser.error('--setup requires --variant')
    if args.reverse and not args.benchmark:
        parser.error('--reverse requires --benchmark')
    if args.benchmark:
        args.report = benchmark(args.mode, args.reverse)
    if args.report:
        rows = [json.loads(line) for line in args.report.read_text(encoding='utf-8').splitlines()]
        report = summarize(rows, args.mode, 20)
        text = json.dumps(report, indent=2)
        if args.benchmark:
            (args.report.parent / 'report.json').write_text(text, encoding='utf-8')
        print(text)
        return int(bool(report['failures']))
    sample = measure(args.variant, args.mode, args.setup)
    if sample:
        ROOT.mkdir(parents=True, exist_ok=True)
        with (args.output or ROOT / 'samples.jsonl').open('a', encoding='utf-8') as log:
            print(json.dumps(sample), file=log)
        print(json.dumps(sample))
    return 0


if __name__ == '__main__':
    sys.exit(main())
