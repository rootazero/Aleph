#!/usr/bin/env python3
"""Compare packaged Settings navigation against an isolated local Gateway."""

import argparse
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
import tomllib

from run import HERE, KEY_COMMA, capture, press, s2, stored_prefs, system_events

PAGE_HEADINGS = {
    'providers': ('AI Providers', 'AI 提供商'),
    'embedding-providers': ('Embedding Providers', '嵌入提供商'),
    'reranking-providers': ('Reranking Providers', '重排序提供商'),
    'generation-providers': ('Generation Providers', '生成提供商'),
    'acp': ('ACP Harnesses', 'ACP 适配器'),
    'channels': ('Channels', '频道管理'),
}


def read_pages():
    source = HERE.parent.parent / 'interfaces/panel/shell/settingsSections.ts'
    pages = re.findall(r'\["([a-z-]+)", "([^"]+)", "([^"]+)"\]', source.read_text(encoding='utf-8'))
    s2.require(len(pages) == 25, 'Settings catalog changed. Update the route census.')
    return pages


def labels(ax, pid):
    result = subprocess.run([str(ax), 'list', str(pid)], check=True, capture_output=True, text=True, timeout=5)
    return {label for row in json.loads(result.stdout) for label in row['labels']}


def wait_label(ax, pid, label, *, visible=True):
    options = {label} if isinstance(label, str) else set(label)
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        current = labels(ax, pid)
        if bool(options & current) == visible:
            return
        time.sleep(0.1)
    raise RuntimeError(f'Desktop control {label} wanted visible={visible}. Available: {sorted(current)}')


def elapsed_ms(started):
    return (time.perf_counter() - started) * 1000


def toggle_settings(pid):
    system_events(pid, f'  key code {KEY_COMMA} using command down')


def native(args, desktop, gateway, pages, report):
    ax = args.ax
    general = ('System language', '系统语言')
    opening = general if args.baseline else ('Settings overview', '设置概览')
    overview = ('Settings page: Overview', '设置页：概览')
    chat = ('Chat tools and pages', '聊天工具与页面')
    sidebar = lambda english, chinese: (f'Settings page: {english}', f'设置页：{chinese}')
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
    report.update(warm=[], cold=[], routes=[])

    def sample(pid, action, ready, *, visible=True):
        started = time.perf_counter()
        action()
        wait_label(ax, pid, ready, visible=visible)
        return elapsed_ms(started)

    def exercise(pid):
        wait_label(ax, pid, chat)
        for _ in range(20):
            settings = sample(pid, lambda: toggle_settings(pid), opening)
            general_time = sample(pid, lambda: press(ax, pid, *sidebar('General', '常规')), general)
            appearance = sample(pid, lambda: press(ax, pid, *sidebar('Appearance', '外观')), ('Mode dark', '模式 深色'))
            back = (lambda: press(ax, pid, *sidebar('General', '常规'))) if args.baseline else (lambda: press(ax, pid, *overview))
            return_settings = sample(pid, back, opening)
            return_chat = sample(pid, lambda: toggle_settings(pid), opening, visible=False)
            report['warm'].append(dict(settings=settings, general=general_time, appearance=appearance,
                                       returnSettings=return_settings, returnChat=return_chat))
        toggle_settings(pid)
        wait_label(ax, pid, opening)
        capture(desktop, pid, 'settings')
        for slug, title, chinese in pages:
            heading = (title, chinese) if args.baseline else PAGE_HEADINGS.get(slug, (title, chinese))
            duration = sample(pid, lambda: press(ax, pid, *sidebar(title, chinese)), heading)
            report['routes'].append(dict(section=slug, milliseconds=duration))
            if slug in ('general', 'policies'):
                capture(desktop, pid, slug)

    desktop.run('settings-warm', ipc, 0, exercise)
    for number in range(5):
        started = time.perf_counter()

        def cold(pid):
            wait_label(ax, pid, chat)
            toggle_settings(pid)
            wait_label(ax, pid, opening)
            report['cold'].append(dict(launchToSettings=elapsed_ms(started)))

        desktop.run(f'settings-cold-{number + 1}', ipc, 0, cold)
    print(f"PASS Desktop {len(report['warm'])} warm cycles, {len(report['cold'])} cold launches and {len(report['routes'])} page routes", flush=True)


MODEL_ROUTES = (
    ('providers', 'Model providers', '模型提供商', 'Settings QA provider', 'Open model providers'),
    ('generation-providers', 'Generation', '生成', 'Settings QA generation', None),
    ('reranking-providers', 'Reranking', '重排序', 'Reranking timeout', None),
    ('embedding-providers', 'Embedding', '嵌入', 'Settings QA embedder', 'Open embedding providers'),
)


# One editable field per route, using values independent of any vendor service.
MODEL_SAVES = {
    'providers': dict(field='Provider base URL', save='Save model provider', receipt='Model provider saved.',
                      optionalEdit='Edit model provider', value='http://127.0.0.1:1/fixture-'),
    'generation-providers': dict(field='Generation models', save='Save generation provider',
                                 receipt='Generation provider saved.', value='fixture-image-'),
    'reranking-providers': dict(field='Reranking timeout', save='Save reranking settings',
                                receipt='Reranking settings saved.'),
    'embedding-providers': dict(field='Embedding provider models', baselineField='Embedding models',
                                save='Save embedding provider', receipt='Embedding provider saved.',
                                optionalEdit='Edit embedding provider', value='fixture-embedding-'),
}


def saved_model_value(config_path, section):
    config = tomllib.loads(config_path.read_text(encoding='utf-8'))
    if section == 'providers':
        return config['providers']['Settings QA provider']['base_url']
    if section == 'generation-providers':
        return config['generation']['image_providers']['Settings QA generation']['models'][0]
    if section == 'embedding-providers':
        rows = config['memory']['embedding']['providers']
        return next(provider['models'][0] for provider in rows if provider['id'] == 'qa-embedding')
    return str(config['memory']['rerank']['timeout_ms'])


def seed_model_settings(config_path):
    config = config_path.read_text(encoding='utf-8')
    config = config.replace('providers = []\nactive_provider_id = ""', '''active_provider_id = "qa-embedding"
[[memory.embedding.providers]]
id = "qa-embedding"
name = "Settings QA embedder"
preset = "ollama"
api_base = "http://127.0.0.1:1/v1"
models = ["fixture-embedding"]
dimensions = 3
enabled = true
verified = true''', 1)
    config += '''
[general]
language = "en"

[providers."Settings QA provider"]
protocol = "openai"
base_url = "http://127.0.0.1:1"
models = ["fixture-model"]
enabled = true
top_p = 0.75
top_k = 20

[generation]
default_image_provider = "Settings QA generation"
[generation.image_providers."Settings QA generation"]
provider_type = "openai"
base_url = "http://127.0.0.1:1/v1"
models = ["fixture-image"]
capabilities = ["image"]
enabled = true

[memory.rerank]
enabled = true
provider = "vllm"
api_base = "http://127.0.0.1:1/v1"
models = ["fixture-reranker"]
timeout_ms = 3000
'''
    config_path.write_text(config, encoding='utf-8')


def native_models(args, desktop, gateway, pages, config_path, report):
    ax = args.ax
    titles = {key: (f'Settings page: {en}', f'设置页：{zh}') for key, en, zh in pages}
    titles['overview'] = ('Settings page: Overview', '设置页：概览')
    report.update(routes=[], saves=[], screenshots=[])

    def exercise(pid):
        wait_label(ax, pid, ('Chat tools and pages', '聊天工具与页面'))
        subprocess.run([str(ax), 'size', str(pid), '1100', '760'], check=True, timeout=5)
        toggle_settings(pid)
        press(ax, pid, *titles['general'])
        wait_label(ax, pid, ('System language', '系统语言'))
        wait_label(ax, pid, 'Settings page: Model providers')
        for section, _, _, marker, initial in MODEL_ROUTES:
            is_baseline = args.model_baseline
            options = (marker, f'{marker} · Default', f'{marker} · Verified', f'{marker} · Default · Verified',
                       f'{marker} · Active', f'Edit generation provider {marker}')

            def open_models():
                press(ax, pid, *titles['overview'])
                wait_label(ax, pid, ('Settings overview', '设置概览'))
                started = time.perf_counter()
                press(ax, pid, *titles[section])
                if is_baseline and initial:
                    press(ax, pid, initial)
                wait_label(ax, pid, options)
                return elapsed_ms(started)

            for _ in range(args.samples):
                report['routes'].append(dict(section=section, milliseconds=open_models()))
            report['screenshots'].append(str(capture(desktop, pid, f'model-{section}')))

            if not is_baseline:
                snapshot = subprocess.run([str(ax), 'list', str(pid)], capture_output=True, text=True, check=True, timeout=5)
                (Path(args.out) / f'desktop-model-{section}-ax.json').write_text(snapshot.stdout, encoding='utf-8')
            workload = MODEL_SAVES[section]
            field = workload.get('baselineField', workload['field']) if is_baseline else workload['field']
            for index in range(args.samples):
                open_models()
                if section in ('providers', 'generation-providers') or (section == 'embedding-providers' and not is_baseline):
                    press(ax, pid, *options)
                if 'edit' in workload:
                    press(ax, pid, workload['edit'])
                if 'optionalEdit' in workload:
                    wait_label(ax, pid, (field, workload['optionalEdit']))
                    if workload['optionalEdit'] in labels(ax, pid):
                        press(ax, pid, workload['optionalEdit'])
                if index == 0:
                    wait_label(ax, pid, field)
                    report['screenshots'].append(str(capture(desktop, pid, f'model-{section}-detail')))
                    if section == 'providers' and not is_baseline:
                        press(ax, pid, 'Choose provider protocol')
                        report['screenshots'].append(str(capture(desktop, pid, 'model-providers-protocol')))
                        wait_label(ax, pid, 'Use OpenAI Responses protocol')
                        press(ax, pid, 'Use OpenAI Compatible protocol', 'Use OpenAI Chat Completions protocol')
                value = f"{workload['value']}desktop-{index}" if 'value' in workload else str(3100 + index)
                subprocess.run([str(ax), 'replace-text', str(pid), field, value], check=True, timeout=8)
                wait_label(ax, pid, workload['receipt'], visible=False)
                started = time.perf_counter()
                press(ax, pid, workload['save'])
                wait_label(ax, pid, workload['receipt'])
                duration = elapsed_ms(started)
                s2.require(saved_model_value(config_path, section) == value,
                           f'Desktop {section} save receipt disagrees with persisted field')
                report['saves'].append(dict(section=section, milliseconds=duration))

        if not args.model_baseline:
            press(ax, pid, *titles['appearance'])
            press(ax, pid, 'Mode dark')
            wait_label(ax, pid, 'Mode dark')
            s2.require(stored_prefs(desktop)['appearance']['mode'] == 'dark', 'Desktop did not persist Dark appearance')
            press(ax, pid, *titles['general'])
            press(ax, pid, 'Chinese')
            wait_label(ax, pid, '设置页：模型提供商')
            headings = ('AI 提供商', '生成提供商', '重排序提供商', '嵌入提供商')
            for (section, *_), heading in zip(MODEL_ROUTES, headings, strict=True):
                press(ax, pid, *titles[section])
                wait_label(ax, pid, heading)
                report['screenshots'].append(str(capture(desktop, pid, f'model-{section}-zh-dark')))
            subprocess.run([str(ax), 'size', str(pid), '760', '760'], check=True, timeout=5)
            press(ax, pid, *titles['reranking-providers'])
            wait_label(ax, pid, '重排序提供商')
            press(ax, pid, 'vLLM · 当前启用', 'vLLM')
            wait_label(ax, pid, '返回重排序服务商')
            report['screenshots'].append(str(capture(desktop, pid, 'model-reranking-zh-dark-compact')))
            press(ax, pid, '返回重排序服务商')
            wait_label(ax, pid, '重排序提供商')

    report['host'] = desktop.run('model-settings', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, 0, exercise)
    print(f"PASS Desktop {len(report['routes'])} populated routes and {len(report['saves'])} persisted saves", flush=True)


def native_effects(args, desktop, gateway, report):
    settings = ('Settings overview', '设置概览')
    appearance = ('Settings page: Appearance', '设置页：外观')
    general = ('Settings page: General', '设置页：常规')
    switcher = ('Chat tools and pages', '聊天工具与页面')
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
    report['effects'] = []

    def edit(pid):
        wait_label(args.ax, pid, switcher)
        press(args.ax, pid, *switcher)
        press(args.ax, pid, 'More: Settings', '更多：设置')
        wait_label(args.ax, pid, settings)
        press(args.ax, pid, *general)
        wait_label(args.ax, pid, ('Launch at login requires an installed Aleph app.', '开机启动需要已安装的 Aleph 应用。'))
        report['effects'].append('unbundled native shell reports launch-at-login unavailable')
        press(args.ax, pid, *appearance)
        press(args.ax, pid, 'Mode glass')
        press(args.ax, pid, 'Material liquid')
        capture(desktop, pid, 'settings-glass-liquid')
        saved = stored_prefs(desktop)['appearance']
        s2.require(saved['mode'] == 'glass' and saved['material'] == 'liquid', 'Desktop did not save both appearance axes')
        toggle_settings(pid)
        wait_label(args.ax, pid, 'Material liquid', visible=False)
        wait_label(args.ax, pid, switcher)
        report['effects'].append('bottom switcher enters Settings and returns to Chat after saving Glass and Liquid')

    def reopen(pid):
        wait_label(args.ax, pid, switcher)
        toggle_settings(pid)
        wait_label(args.ax, pid, settings)
        press(args.ax, pid, *appearance)
        wait_label(args.ax, pid, 'Material liquid')
        capture(desktop, pid, 'settings-glass-liquid-restored')
        saved = stored_prefs(desktop)['appearance']
        s2.require(saved['mode'] == 'glass' and saved['material'] == 'liquid', 'Desktop changed persisted appearance on reopen')
        report['effects'].append('Desktop reload preserves Glass and Liquid')

    desktop.run('settings-effects-edit', ipc, 1, edit)
    desktop.run('settings-effects-reopen', ipc, 1, reopen)
    print('PASS Desktop Settings switcher, native status and preference reload', flush=True)


def run(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    pages = read_pages()
    report = {'platform': sys.platform, 'baseline': args.baseline, 'model_baseline': args.model_baseline,
              'server_sha256': s2.sha256(args.server),
              'shell_sha256': s2.sha256(args.shell), 'web_index_sha256': s2.sha256(args.web / 'index.html')}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-settings-', dir='/tmp') as directory:
            root = Path(directory)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir(mode=0o700)
            aleph.mkdir(mode=0o700)
            port = s2.fixture_port()
            s2.write_config(aleph, port, args.web)
            config_path = aleph / 'config.toml'
            if args.models:
                seed_model_settings(config_path)
            grants_path = aleph / 'approval-grants.json'
            if args.effects:
                grants_path.write_text(json.dumps({'version': 1, 'grants': [{
                    'fingerprint': 'fixture-settings-grant', 'tool': 'fixture-settings-tool',
                    'summary': 'Settings QA standing grant', 'scope': 'always',
                    'granted_at_ms': 1700000000000,
                }]}), encoding='utf-8')
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                # Repeated route transitions can also consume the Web v1 unsupported-method bucket.
                for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                    config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
            shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
            desktop = s2.Desktop(args.shell, args.winlist, root, shell_env, out)
            with (out / 'gateway.log').open('w', encoding='utf-8') as log:
                gateway = s2.Gateway(args.server, root, env, port, log)
                try:
                    gateway.start('platform.sock')
                    if not args.desktop_only and not args.desktop_effects:
                        fixture = {
                            'baseline': args.baseline, 'pages': pages, 'origin': f'https://127.0.0.1:{port}',
                            'pageHeadings': {} if args.baseline else PAGE_HEADINGS,
                            'certificate': (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'),
                            'ticket': s2.pairing_ticket(args.server, root, env), 'out': str(out),
                            'models': args.models, 'modelBaseline': args.model_baseline, 'modelEffects': args.model_effects,
                            'modelRoutes': MODEL_ROUTES, 'modelSaves': MODEL_SAVES, 'samples': args.samples,
                            'configPath': str(config_path),
                        }
                        if args.effects:
                            with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                                db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                           "VALUES ('u-settings-member', 'Settings QA', 'member', 'active', 1700000000)")
                            fixture['memberTicket'] = s2.pairing_ticket(args.server, root, env, 'u-settings-member')
                        fixture_path = root / 'settings.json'
                        fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                        subprocess.run(['node', str(HERE / 'web-settings.cjs'), str(fixture_path)],
                                       env={**os.environ, 'NODE_PATH': str(args.node_modules)}, check=True,
                                       timeout=600 if args.models else 240)
                        if args.models:
                            for section, workload in MODEL_SAVES.items():
                                expected = f"{workload['value']}web-{args.samples - 1}" if 'value' in workload else str(3199 + args.samples)
                                s2.require(saved_model_value(config_path, section) == expected,
                                           f'Web {section} save receipt disagrees with persisted field')
                        if args.effects:
                            grants = json.loads(grants_path.read_text(encoding='utf-8'))
                            s2.require(grants['grants'] == [], 'Core did not persist the grant revocation')
                    if args.models and not args.web_only:
                        report['desktop'] = {}
                        native_models(args, desktop, gateway, pages, config_path, report['desktop'])
                    elif args.desktop_effects:
                        report['desktop'] = {}
                        native_effects(args, desktop, gateway, report['desktop'])
                    elif not (args.web_only or args.effects or args.model_effects):
                        report['desktop'] = {}
                        native(args, desktop, gateway, pages, report['desktop'])
                finally:
                    if gateway.child is not None:
                        report['gateway_exit'] = gateway.stop()
    finally:
        (out / 'settings-routes.json').write_text(json.dumps(report, indent=2), encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'node-modules', 'out'):
        parser.add_argument(f'--{name}', type=Path, required=True)
    parser.add_argument('--baseline', action='store_true')
    parser.add_argument('--models', action='store_true', help='measure populated model routes and persisted saves')
    parser.add_argument('--model-baseline', action='store_true', help='allow explicit directory loads on the old model pages')
    parser.add_argument('--samples', type=int, default=20, choices=range(1, 21), metavar='1..20')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--desktop-only', action='store_true')
    mode.add_argument('--web-only', action='store_true')
    mode.add_argument('--effects', action='store_true', help='run the candidate Web mutation and role checks')
    mode.add_argument('--model-effects', action='store_true', help='replay the model settings mutations in Web')
    mode.add_argument('--desktop-effects', action='store_true', help='run candidate Desktop settings effects')
    options = parser.parse_args()
    if options.model_baseline and not options.models:
        parser.error('--model-baseline requires --models')
    if options.effects or options.model_effects or options.desktop_effects:
        if options.baseline or options.models:
            parser.error('effect checks require the candidate build without --models')
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'node_modules'):
        setattr(options, name, getattr(options, name).resolve(strict=True))
    run(options)
