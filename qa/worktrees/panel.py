#!/usr/bin/env python3
"""Render Projects, Chat and Workbench with a disposable Core over IPC and paired WSS."""
import argparse
import ast
import asyncio
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import AsyncExitStack, asynccontextmanager
import json
import os
import re
from pathlib import Path
import secrets
import shutil
import ssl
import sys
import subprocess
import time
import tempfile
import tomllib
from types import SimpleNamespace

from PIL import Image

from baseline import ROOT, browser, dual, run, samples, start_desktop, terminal
from auto_mode_gateway import native_endpoint
from desktop_ipc import desktop_rpc
from gateway_network_access import LIST, boot, fixture_env, setting, status, tcp_listeners

PANEL = ROOT / 'interfaces/panel'
# Only the embedding host changes. The production Shell owns all SDKs and leases.
HOST = '''const listeners = new Map();
const state = { state: "connected", subject: SUBJECT, endpoint: "isolated", pairing: false, live_events: true, durable_layout_storage: true };
function emit(name, value) { for (const handler of [...(listeners.get(name) ?? [])]) handler(value); }
let epoch = 0, delayedRefusal;
export async function rpc(method, params = {}) {
  if (method === "qa.settle") { delayedRefusal(); return; }
  const owner = epoch;
  const response = await fetch(URL_HERE, {method: "POST", body: JSON.stringify({method, params})});
  const {events, ...answer} = await response.json();
  if (method === "chat.send" && params.message === "switch-turn") {
    await new Promise(resolve => { delayedRefusal = resolve; });
  }
  if (epoch === owner) for (const event of events) emit("aleph.event", event);
  return answer;
}
export async function reconnect(member = false) {
  ++epoch;
  emit("aleph.connection", {...state, state:"disconnected", subject:null});
  const result = await rpc("qa.reconnect", {member});
  if (member) state.subject = result.result;
  ++epoch;
  emit("aleph.connection", state);
}
export const host = {
  available: () => true,
  on(name, fn) {
    if (!listeners.has(name)) listeners.set(name, new Set());
    listeners.get(name).add(fn); return () => listeners.get(name).delete(fn);
  },
  async call(name, data) {
    if (name === "aleph.rpc") return rpc(data.method, data.params);
    if (name === "aleph.connection") return state;
    if (name === "aleph.layout.read") return JSON.stringify({version:1,order:[],hidden:[],active:{plugin_id:"aleph",tab_id:"projects"}});
    if (name === "aleph.initialRoute") return {module:"aleph:projects"};
    if (name === "aleph.navigate") emit("aleph.route.changed", data);
    return null;
  },
};'''
APP = '''import { cleanup, mount, View } from "nsh";
import { createPanelI18n } from "./i18n";
import { Shell } from "./shell/Shell";
import { host, rpc, reconnect } from "./shell/qaHost";
import { PanelAction } from "./ui";
function Fixture() {
  let reading = false;
  const timer = setInterval(async () => {
    if (!reading) { reading = true; try { await rpc("qa.events"); } finally { reading = false; } }
  }, 350);
  cleanup(() => clearInterval(timer));
  return <View class="min-h-0 flex-1 bg-background">
    <Shell i18n={createPanelI18n(() => "en")} />
    <View class="flex-row flex-wrap">
      <PanelAction label="QA reconnect" onPress={() => reconnect()} />
      <PanelAction label="QA settle" onPress={() => void rpc("qa.settle")} />
      <PanelAction label="QA queue" onPress={() => void rpc("qa.queue")} />
      <PanelAction label="QA release" onPress={() => void rpc("qa.release")} />
      <PanelAction label="QA rename" onPress={() => void rpc("qa.rename")} />
      <PanelAction label="QA member" onPress={() => reconnect(true)} />
      <PanelAction label="QA away" onPress={() => void host.call("aleph.navigate", {module:"aleph:chat"})} />
      <PanelAction label="QA back" onPress={() => void host.call("aleph.navigate", {module:"aleph:projects"})} />
      <PanelAction label="QA rejoin" onPress={() => void rpc("qa.rejoin")} />
      <PanelAction label="QA revoke" onPress={() => void rpc("qa.revoke")} />
    </View>
  </View>;
}
mount(Fixture);'''
STEPS = '''const wait = async text => { await app.waitFor(text); await app.wait(100); };
const press = async text => { await wait(text); await app.press(text); };
const check = (ok, what) => { if (!ok) throw Error(what); };
const shot = async name => { await app.wait(250); await app.screenshot(OUTPUT + name + '.png'); };
try {
  await app.setViewport(1650, 1080);
  await press('label:Open project Shared panel'); await press('Development tasks'); await press('New task');
  await app.type('label:Task title', 'Tree-5'); await app.type('label:Description', 'draft-five');
  await press('Run first turn after creation');
  await press('Create task'); await wait('Unconfirmed. Check the Git repository, path, permissions and revision, then retry.');
  await press('QA reconnect'); await press('label:Open project Shared panel'); await press('Development tasks');
  await press('Recover unconfirmed creation'); await shot('creation-retry');
  check(app.value('label:Task title') === 'Tree-5' && app.value('label:Description') === 'draft-five', 'creation parameters lost');
  await press('Create task'); await wait('Task recovered. Check history and drafts before sending manually.');
  await wait('label:Message');
  check(app.value('label:Message') === 'draft-five', 'initial description');
  await wait('Start preview'); await wait('Untracked'); await wait('New terminal'); await shot('wide');
  await app.setViewport(600, 960); await wait('Diff');
  for (const n of [1,2,3,4,5,1]) {
    await press('Tasks'); await press('Tree-' + n); await wait('label:Message');
    if (n === 5) check(app.value('label:Message') === 'draft-five', 'restored fifth draft');
    if (n === 1 && app.value('label:Message') === 'draft-one') continue;
    if (n !== 5) check(!app.value('label:Message'), 'cross-tree draft ' + n);
    if (n === 1) await app.type('label:Message', 'draft-one');
  }
  check(app.value('label:Message') === 'draft-one', 'first draft lost');
  const tree = async n => { await press('Tasks'); await press('Tree-' + n); };
  const message = 'label:Message';
  await shot('narrow');
  for (let i = 0; i < ITERATIONS; i++) {
    const n = i % 2 ? 1 : 3;
    await press('Tasks');
    const start = Date.now();
    await app.press('Tree-' + n); await app.waitFor(message);
    check(app.value(message) === (n === 1 ? 'draft-one' : ''), 'switch draft ' + n);
    const switched = Date.now() - start;
    await press('Diff'); await press('Untracked'); await app.waitFor('? file.txt');
    const read = Date.now();
    await app.press('? file.txt'); await app.waitFor('PATCH-' + n);
    check(!app.shows('PATCH-' + (4 - n)), 'foreign patch');
    console.log('TASK_TIMING', switched, Date.now() - read);
    await press('Chat');
  }
  if (ITERATIONS % 2) { await tree(1); await wait(message); }
  await press('Manage task'); await press('Archive'); await wait('Confirm archive'); await shot('archive');
  await press('Cancel archive'); await tree(2); await wait(message);
  await app.type(message,'normal-turn'); await press('label:Send'); await app.wait(900);
  check(app.value(message) === 'normal-turn', 'refused draft'); await shot('refused');
  await tree(3); await wait(message); await app.type(message, 'switch-turn'); await press('label:Send');
  await tree(2); await wait(message); await press('QA settle'); await app.wait(350);
  check(app.value(message) === 'normal-turn', 'late refusal overwrote the new tree');
  await tree(3); await wait(message); check(app.value(message) === 'switch-turn', 'late refusal not restored');
  await app.clear(message); await tree(2); await wait(message); check(app.value(message) === 'normal-turn', 'remounted refusal');
  await press('label:Send'); await app.wait(1800); await shot('sent');
  await tree(1); await press('Diff'); await press('Untracked'); await press('? file.txt'); await app.wait(500); await shot('diff');
  await tree(3); await press('Diff'); await press('Untracked'); await press('? file.txt'); await app.wait(400); await shot('other-diff');
  await tree(1);
  await press('Terminal'); await wait('No terminal sessions'); await press('New terminal'); await wait('label:Terminal input'); await app.wait(700);
  await app.type('label:Terminal input','pwd > proof; echo PTY-OK'); await app.submit('label:Terminal input');
  await app.wait(1300); await shot('terminal');
  await press('Preview'); await wait('label:Executable'); await app.type('label:Executable', EXECUTABLE);
  await app.clear('label:JSON arguments'); await app.type('label:JSON arguments', '["serve.py"]');
  await press('Start preview'); await wait('Deny'); await shot('approval');
  await press('Deny'); await wait('Approval unconfirmed. Retry or refresh.'); await shot('error');
  await press('Chat'); await press('Preview'); await press('Deny'); await wait('Start denied'); await shot('recovered');
  await app.type('label:Executable', EXECUTABLE); await app.clear('label:JSON arguments'); await app.type('label:JSON arguments','["serve.py"]');
  await press('Start preview'); await press('Allow once'); await wait('Stop preview'); await app.wait(1600); await shot('browser');
  await tree(3); await press('Preview'); await wait('label:Executable'); await app.type('label:Executable', EXECUTABLE);
  await app.clear('label:JSON arguments'); await app.type('label:JSON arguments', '["serve.py"]');
  await press('Start preview'); await press('Allow once'); await wait('Stop preview'); await app.wait(1400); await shot('other-browser');
  await tree(1); await wait('Stop preview'); await app.wait(1100); await shot('restored-browser');
  await tree(3); await press('Chat');
  await press('Tasks'); await press('label:Select task Tree-5'); await press('label:Select task Tree-1');
  await press('Start selected (2)'); await wait('Running'); await press('QA queue'); await wait('Failed'); await wait('Complete'); await shot('batch'); await press('Retry');
  await wait('Running'); await press('QA reconnect'); await press('label:Open project Shared panel'); await press('Development tasks');
  await wait('Running'); await shot('running-reconnected'); await press('Tree-3'); await wait(message); await press('QA release');
  await app.type(message, 'retained'); await app.wait(1800); await app.keyboard.press('x'); await app.wait(300);
  check(app.value(message) === 'retainedx', 'background terminal event stole focus'); await shot('focused');
  if (app.shows('label:Alerts')) await press('label:Alerts');
  else { await press('label:More'); await press('label:More: Alerts'); }
  await wait('label:Close alerts'); await shot('task-alert');
  await press(app.texts().find(text => text.startsWith('Open task · ')));
  await wait('Tree-5'); await wait(message); await shot('task-return');
  await tree(4); await wait(message); await app.type(message, 'cached-turn'); await press('Tasks');
  for (let i = 0; i < 2; i++) {
    await press('label:Select task Tree-4'); await press('Start selected (1)'); await wait('Retry');
  }
  await press('Retry'); await app.wait(1800); await shot('cached');
  check(!app.shows('Running') && !app.shows('Retry') && !app.shows('Failed'), 'cached receipt did not settle');
  await press('Tree-3'); await wait(message);
  await press('QA rename'); await app.wait(1200);
  check(app.value(message) === 'retainedx','project update lost draft');
  await press('QA reconnect'); await press('label:Open project Renamed'); await press('Development tasks'); await wait(message);
  check(app.value(message) === 'retainedx','reconnect draft');
  await shot('reconnected'); await press('Review requests'); await app.wait(800); await shot('reviews');
  await press(app.texts().find(t => t.startsWith('Merge · '))); await app.wait(1000); await shot('page');
  check(!app.shows('Confirm local merge'), 'premature confirmation');
  for (let i = 0; i < 24 && !app.shows('Confirm local merge'); i++) {
    await press('Next patch page'); await app.wait(400);
  }
  await wait('Confirm local merge'); await shot('confirm'); await press('Confirm local merge'); await wait('Operation completed'); await shot('merged');
  await tree(3); await wait(message); await press('Manage task'); await press('Archive'); await press('Confirm archive');
  await wait('Restore'); await shot('archived');
  await tree(2); await wait(message); await press('Manage task');
  await app.clear('label:Task title'); await app.type('label:Task title', 'Retire-2'); await press('Save title');
  await wait('Retire-2'); await press('Manage task'); await press('Archive'); await press('Confirm archive');
  for (const attempt of [1, 2]) {
    await press('Request removal'); await wait('Requested. Awaiting manager confirmation.');
    await press('Review requests'); await app.wait(700);
    await press(app.texts().find(t => t.startsWith('Remove · '))); await wait('Confirm removal');
    check(!app.shows('Next patch page') && !app.shows('Confirm local merge'), 'removal requested a patch');
    await shot('remove-' + attempt); await press('Confirm removal');
    if (attempt === 1) {
      await wait('Conflict. Refresh, check branches and local changes, or merge manually.'); await shot('ignored');
      await press('Tasks'); await press('Retire-2'); await press('Reconcile'); await wait('Restore');
    } else {
      await wait('New task'); await app.wait(1000); await press('Tasks'); await wait('Tree-1');
      check(!app.shows('Retire-2'), 'removed task still listed'); await shot('removed');
    }
  }
  if (WEB) {
    await press('QA member'); await wait('QA reader'); await app.setViewport(1650, 1080);
    const zh = app.shows('刷新项目');
    const input = zh ? 'label:消息' : 'label:Message';
    await press(zh ? 'label:打开项目 Renamed' : 'label:Open project Renamed'); await press(zh ? '开发任务' : 'Development tasks');
    await press('Member task'); await wait(input);
    await wait(zh ? '终端不可用，需要操作员权限和终端服务。' : 'Terminal unavailable. Operator access and terminal service required.');
    check(!app.shows(zh ? '新建终端' : 'New terminal'), 'unprivileged terminal'); await shot('member');
    await app.type(input, 'private-draft'); await press('QA away'); await app.wait(700);
    check(!app.shows('Member task') && !app.shows(zh ? '管理任务' : 'Manage task'), 'project remained mounted');
    await press('QA rejoin'); await app.wait(700);
    await press('QA back'); await press(zh ? 'label:打开项目 Renamed' : 'label:Open project Renamed');
    await press(zh ? '开发任务' : 'Development tasks'); await press('Member task'); await wait(input);
    check(!app.value(input), 'private draft survived background revocation'); await shot('rejoined');
    await app.type(input, 'private-again'); await press('QA revoke'); await app.wait(1400);
    check(!app.shows(input) && !app.shows(zh ? '管理任务' : 'Manage task') && !app.shows('Member task'), 'sensitive view after revocation');
    await shot('cleared');
  }
} catch (error) { console.log(app.texts().slice(-50)); await shot('failure'); throw error; }'''


DEFAULT_STEPS = STEPS.split('try {')[0] + '''try {
  await app.setViewport(600, 960);
  await press('label:Open project Shared panel'); await press('Development tasks'); await press('Tree-1');
  await press('Diff'); await press('Untracked'); await press('More files');
  await press('? page-00'); await wait('FIRST-VERSION');
  await press('Chat'); await wait('label:Message'); await press('Diff'); await wait('SECOND-VERSION');
  await shot('relocated'); await press('Refresh tasks'); await wait('Reconcile');
  check(!app.shows('label:Message') && !app.shows('SECOND-VERSION'), 'external checkout still executable');
  await shot('frozen');
} catch (error) { console.log(app.texts().slice(-50)); await shot('failure'); throw error; }'''


def measurements(log, n):
    if b'Worktree Panel' not in log or b'1 passed, 0 failed' not in log:
        raise ValueError('Missing successful NSH Worktree Panel test')
    values = re.findall(rb'TASK_TIMING\s+(\d+)\s+(\d+)', log)
    return {name: samples([float(row[index]) for row in values], n)
            for index, name in enumerate(('switch', 'diff'))}


def prepare(target, out, evidence):
    # Build the fixture Rust crates and platform host before opening any business connection.
    source = HOST.replace('URL_HERE', '""').replace('SUBJECT', '""')
    (out / 'shell').mkdir()
    for item in (PANEL / 'shell').iterdir():
        if item.name != 'Shell.tsx':
            (out / 'shell' / item.name).symlink_to(item)
    shell = (PANEL / 'shell/Shell.tsx').read_text()
    assert shell.count(', host,') == 1
    (out / 'shell/Shell.tsx').write_text('import { host } from "./qaHost";\n' + shell.replace(', host,', ','))
    (out / 'shell/qaHost.ts').write_text(source)
    manifest = json.loads((PANEL / 'nsh.json').read_text())
    manifest['rust'] = str(PANEL)
    manifest['capabilities']['network'] = {'hosts': ['127.0.0.1']}
    manifest.pop('web', None)
    for directory in ['modules', 'ui', 'i18n', 'theme.json']:
        (out / directory).symlink_to(PANEL / directory)
    (out / 'nsh.json').write_text(json.dumps(manifest))
    fixture = out / 'App.tsx'
    fixture.write_text(APP)
    lockfile = PANEL / '.nsh/rust/Cargo.lock'
    if lockfile.exists():
        (out / '.nsh/rust').mkdir(parents=True)
        shutil.copy2(lockfile, out / '.nsh/rust/Cargo.lock')
    (out / 'Prepare.tsx').write_text('import {mount, Text} from "nsh"; mount(() => <Text>Ready</Text>);')
    test = out / 'Prepare.test.tsx'
    test.write_text('import { open, test } from "nsh/test";\ntest("Prepare worktree renderer", async () => {\n'
                    'await open("./Prepare.tsx");\n});\n')
    start = time.monotonic()
    with (evidence / f'{target}-prepare.log').open('wb') as log:
        try:
            subprocess.run(['nsh', 'test', '--target', target, test], stdout=log, stderr=subprocess.STDOUT, check=True)
        finally:
            elapsed = dual.elapsed(start)
            print(target, 'renderer preparation ms', elapsed, flush=True)
            (evidence / f'{target}-prepare.json').write_text(json.dumps({'ms': elapsed, 'target': target}))
    return elapsed


async def render(target, out, evidence, subject, call, frames, provider, n, defaults=False):
    """Relay this test window's JSON RPC to one authenticated connection."""
    key = '/' + secrets.token_urlsafe(32)
    counts, failures = Counter(), []
    lock = asyncio.Lock()
    decisions, sends, patches, pages, observed = [], [], [], [], []
    receipts, cached, queued, recovered = {}, [], [], []
    issued_sessions = set()
    creations = []

    async def receive(reader, writer):
        try:
            header = (await reader.readuntil(b'\r\n\r\n')).decode().splitlines()
            if header[0].split()[:2] != ['POST', key]:
                return
            size = int(next(line.split(':')[1] for line in header if line.lower().startswith('content-length:')))
            assert 0 < size < 100000
            request = json.loads(await reader.readexactly(size))
            method, params = request['method'], request['params']
            async with lock:
                counts[method] += 1
                if method == 'exec.approval.resolve':
                    decisions.append(params)
                replay = method == 'chat.send' and params['message'] == 'cached-turn'
                if method == 'chat.send' and not replay and params['message'] != 'switch-turn':
                    sends.append(params)
                    if len(sends) == 5:
                        provider.fail = False
                if method == 'chat.send' and (len(sends) == 1 or params['message'] == 'switch-turn'):
                    reply = {'error': {'code': -32008, 'message': 'QA pre-dispatch refusal'}}
                elif method == 'exec.approval.resolve' and counts[method] == 1:
                    # Inject a pre-dispatch refusal. The second click reaches Core with the same key.
                    reply = {'error': {'code': -32008, 'message': 'QA pre-dispatch refusal'}}
                else:
                    reply = await call(method, params)
                if method == 'worktrees.create':
                    row = reply['result']
                    creations.append((params, row['id'], row['resources']))
                    if len(creations) == 1:
                        reply = {'error': {'code': -32000, 'message': 'QA dropped creation receipt'}}
                if replay:
                    cached.append((params, reply['result']['run_id']))
                    # Drop two actual receipts, first retry via selection, then via Retry.
                    if len(cached) < 3:
                        reply = {'error': {'code': -32000, 'message': 'QA dropped receipt'}}
                if 'error' in reply:
                    failures.append((method, reply['error'].get('code')))
                events = []
                for frame in frames:
                    topic, data = frame['method'], frame.get('params', {})
                    if topic == 'event':
                        topic, data = data['topic'], data.get('data')
                    if topic.startswith(('stream.', 'approval.', 'pty.', 'projects.', 'worktrees.')):
                        events.append(dict(topic=topic, data=data))
                frames.clear()
                observed.extend((event['topic'], event['data'].get('run_id')) for event in events)
                result = reply.get('result')
                if method in ('worktrees.list', 'worktrees.refresh') and result and len(result) == 5:
                    issued_sessions.update(r['id'] for row in result for r in row['resources'] if r['kind'] == 'session')
                if method == 'worktrees.diff' and result:
                    patches.append((result['id'], result['patch']))
                if method == 'worktrees.reviews' and result and params.get('ticket'):
                    pages.append(result['patch'])
                    print(target, 'review page', len(pages), len(pages[-1].encode()), result.get('next_cursor'), flush=True)
                if method == 'qa.rejoin':
                    assert any(e['topic'] == 'projects.changed' and e['data'].get('affected_user') == result for e in events)
                    print(target, 'member removal and readmission delivered together', flush=True)
                if method == 'qa.queue' and result:
                    queued.append(result)
                if method == 'chat.history' and result and params.get('limit') == 1 and 'run_observation' in params and counts['qa.reconnect']:
                    recovered.append((result.get('active_run'), result.get('run_observation', {}).get('markers', [])))
                if method == 'chat.send' and result and not replay:
                    receipts[len(sends)] = result['run_id']
                if method in ('chat.send', 'worktrees.merge', 'worktrees.archive', 'pty.spawn', 'exec.approval.resolve') or method.startswith('qa.') and method != 'qa.events':
                    print(target, method, reply.get('error', {}).get('code', 'ok'), flush=True)
            body = json.dumps(dict(reply, events=events)).encode()
            writer.write(b'HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: application/json\r\n'
                         + f'Content-Length: {len(body)}\r\nConnection: close\r\n\r\n'.encode() + body)
            await writer.drain()
        finally:
            writer.close()

    async with await asyncio.start_server(receive, '127.0.0.1', 0) as server:
        url = f'http://127.0.0.1:{server.sockets[0].getsockname()[1]}{key}'
        source = HOST.replace('URL_HERE', json.dumps(url)).replace('SUBJECT', json.dumps(subject))
        steps = (DEFAULT_STEPS if defaults else STEPS).replace('OUTPUT', json.dumps(str(evidence / (target + '-')))).replace('EXECUTABLE', json.dumps(sys.executable))
        steps = steps.replace('WEB', json.dumps(target == 'web')).replace('ITERATIONS', str(n + 1 if n else 0))
        (out / 'shell/qaHost.ts').write_text(source)
        test = out / 'App.test.tsx'
        test.write_text('import {open, test} from "nsh/test";\ntest("Worktree Panel", async () => {\n'
                        'const app = await open("./App.tsx", {network: "live"});\n' + steps + f'\n}}, {360000 + n * 10000});\n')
        process = await asyncio.create_subprocess_exec('nsh', 'test', '--target', target, test,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        log, _ = await process.communicate()
        name = f'{target}-defaults' if defaults else target
        (evidence / f'{name}.log').write_bytes(log)
        print(target, counts, failures, flush=True)
        print(log.decode(errors='replace')[-1500:], flush=True)
        if defaults:
            assert process.returncode == 0 and not any(code == -32002 for _, code in failures)
            assert counts['worktrees.refresh'] >= 2 and counts['worktrees.changes'] >= 4
            assert len(patches) >= 2 and 'FIRST-VERSION' in patches[0][1] and 'SECOND-VERSION' in patches[-1][1]
            return dict(refresh=counts['worktrees.refresh'], pages=counts['worktrees.changes'], patches=len(patches))
        assert process.returncode == 0 and counts['worktrees.create'] == 2
        assert len(creations) == 2 and creations[0] == creations[1] and len(creations[0][2]) == 1
        assert counts['worktrees.refresh'] > 1 and counts['worktrees.rename'] == 1
        assert counts['worktrees.remove'] == 4 and counts['worktrees.archive'] == 2
        assert len(issued_sessions) == 5 and counts['chat.send'] == 9
        for name, channel in [('browser', 1), ('other-browser', 0), ('restored-browser', 1)]:
            # Allow the native screenshot's display colour conversion.
            with Image.open(evidence / f'{target}-{name}.png') as image:
                colors = image.convert('RGB').getcolors(image.width * image.height)
                area = sum(n for n, rgb in colors if rgb[channel] - max(rgb[1-channel], rgb[2]) > 70)
                assert area > image.width * image.height * .04, (name, area)
        assert [row['decision'] for row in decisions] == ['deny', 'deny', 'allow-once', 'allow-once']
        assert decisions[0] == decisions[1] and decisions[0]['idempotency_key']
        assert len(sends) == 5 and sends[0]['message'] == sends[1]['message'] == 'normal-turn'
        first, second = sends[2:4]
        assert {first['message'], second['message']} == {'draft-one', 'draft-five'}
        assert first['session_key'] != second['session_key'] and first['worktree_id'] != second['worktree_id']
        failed = next(index for index in (3, 4) if sends[index - 1]['message'] == 'draft-five')
        original, retried = sends[failed - 1], sends[4]
        assert retried['idempotency_key'] != original['idempotency_key']
        assert all(retried[k] == original[k] for k in ('message', 'session_key', 'worktree_id'))
        assert len(set(receipts.values())) == 4
        for index, run in receipts.items():
            assert ('stream.run_accepted', run) in observed
            assert ('stream.run_error' if index == failed else 'stream.run_complete', run) in observed
        assert len(queued) == 1 and queued[0]['active'] == receipts[failed]
        waiter = queued[0]['pending']
        assert ('stream.run_queued', waiter) in observed and ('stream.run_complete', waiter) in observed
        assert len(cached) == 3 and cached[0] == cached[1] == cached[2]
        assert observed.count(('stream.run_accepted', cached[0][1])) == 1
        assert observed.count(('stream.run_complete', cached[0][1])) == 1
        assert any(active == receipts[5] for active, _ in recovered), recovered
        assert any(m['run_id'] == cached[0][1] and m['phase'] == 'finished' for _, markers in recovered for m in markers), recovered
        assert len(pages) > 2 and 'end-marker' in pages[-1]
        assert max(len(page.encode()) for page in pages) <= 65536
        assert 'x' * 1100000 + '\n+end-marker' in ''.join(pages)
        print(target, 'queued', queued, 'replayed', cached[0][1], 'recovered active', receipts[5], flush=True)
        assert counts['worktrees.merge'] == counts['pty.spawn'] == 1
        assert any(topic == 'pty.screen' for topic, _ in observed)
        assert any(topic == 'projects.changed' for topic, _ in observed)
        print(target, 'verified', len(issued_sessions), 'sessions, runs', receipts, 'failed', failed,
              'review pages', list(map(len, pages)), 'events', Counter(t for t, _ in observed), flush=True)
        result = dict(sessions=len(issued_sessions), review_pages=len(pages),
                      calls={k: v for k, v in counts.items() if not k.startswith('qa.')})
        if n:
            result.update(measurements(log, n))
        return patches, result


class Model(dual.Provider):
    fail = True

    async def respond(self, server, writer, request):
        messages = str(request['messages'])
        batch = request.get('stream') and messages.rfind('draft-five') > messages.rfind('queued-turn')
        if self.fail and batch:
            self.busy.set()
            await asyncio.wait_for(self.queued.wait(), timeout=30)
            server.respond(writer, b'event: error\ndata: {"type":"error","error":{"type":"invalid_request_error","message":"QA rejected turn"}}\n\n', 'text/event-stream')
            return
        if not self.fail and batch:
            await asyncio.wait_for(self.release.wait(), timeout=60)
        await super().respond(server, writer, request)


@asynccontextmanager
async def independent(target, binary, home, out, port):
    if target == 'macos':
        with start_desktop(binary, home, out) as (local, process):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            assert not tcp_listeners(process.pid)
            yield ipc, process, None
            listeners = tcp_listeners(process.pid)
            assert not listeners, listeners
        return
    config = home / 'config.toml'
    config.write_text(config.read_text().replace('network_enabled = false', 'network_enabled = true'))
    with boot(binary, home, out, 'gateway') as (process, _):
        async with asyncio.timeout(30):
            while True:
                assert process.poll() is None, 'standalone gateway exited'
                record = await asyncio.to_thread(status, binary, home)
                if record.get('url') == f'https://127.0.0.1:{port}' and record.get('pid') == process.pid:
                    break
                await asyncio.sleep(.1)
        assert not record.get('desktop_ipc')
        tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
        output = subprocess.check_output([binary, 'pair'], env=fixture_env(home), text=True, timeout=10)
        ticket = re.search(r'expires in \d+ min\):\s+(\S+)', output)[1]
        async with dual.panel(port, tls, 'qa-control', bootstrap_ticket=ticket) as (owner, _):
            yield owner.result, process, tls
            assert not status(binary, home).get('desktop_ipc')


async def verify(target, binary, out, evidence, iterations=0, *, defaults=False):
    provider = Model(out)
    provider.release, provider.busy, provider.queued = asyncio.Event(), asyncio.Event(), asyncio.Event()
    async with dual.profile(out, provider) as (home, port):
        root = home.parent / 'workspaces/panel'
        run('git', 'init', '-q', '-b', 'main', str(root))
        shutil.copyfile(Path(__file__).with_name('preview_fixture.py'), root / 'serve.py')
        run('git', 'add', '.', cwd=root)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=root)
        chrome = Path('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome') if sys.platform == 'darwin' else Path(shutil.which('chromium') or shutil.which('google-chrome') or 'missing')
        assert chrome.is_file()
        config = home / 'config.toml'
        text = config.read_text().replace('[policies.browser]\nenabled = false', '[policies.browser]\nenabled = true')
        if '[policies.browser]' not in text:
            text += '\n[policies.browser]\nenabled = true\n'
        if not defaults:
            text += '\n[gateway.rate_limit.rpc_default]\nmax_requests = 2000\n'
        config.write_text(text + f'\n[general]\nlanguage = "en"\n[general.browser.runtime]\nbinary_path = {json.dumps(str(chrome))}\n[policies.terminal]\nenabled = true\n')
        async with independent(target, binary, home, out, port) as (control, process, tls):
            turn = dual.Turn('ordinary')
            await dual.finish(control, provider, turn, await dual.send(control, provider, turn), {'samples': {}, 'turns': {}})
            assert not (root / '.worktrees').exists()
            for label in ('draft-five', 'draft-one', 'normal-turn', 'queued-turn', 'cached-turn'):
                turn = dual.Turn(label)
                turn.marker = label
                provider.turns[label] = turn
            project = (await control('projects.create', {'name': 'Shared panel'}))['project']['id']
            await control('projects.bind_workspace', {'id': project, 'path': str(root)})
            frames = []
            scope = {'project_id': project}
            async with AsyncExitStack() as stack:
                member = None

                async def connect(as_member=False):
                    await stack.aclose()
                    frames.clear()
                    if target == 'web':
                        ticket = (await control('gateway.ticket.create', {'user_id': member} if as_member else {}))['ticket']
                        web, hello = await stack.enter_async_context(dual.panel(port, tls, 'qa-panel', bootstrap_ticket=ticket, local_frames=frames))
                        return web.call, hello.get('subject') or hello['user_id']
                    endpoint = native_endpoint(binary, home, process)
                    desktop = stack.enter_context(desktop_rpc(endpoint, name='qa-panel', observe_event=frames.append))

                    async def send(method, params):
                        try:
                            return {'result': await asyncio.to_thread(desktop, method, params)}
                        except RuntimeError as exc:
                            if ' failed: ' not in str(exc):
                                raise
                            return {'error': ast.literal_eval(str(exc).split(' failed: ', 1)[1])}
                    return send, None

                client, subject = await connect()
                if defaults:
                    assert 'rpc_default' not in config.read_text()
                    tree = await control('worktrees.create', dict(scope, title='Tree-1', operation_id='defaults'))
                    path = Path(tree['path'])
                    for index in range(64):
                        (path / f'page-{index:02d}').write_text('FIRST-VERSION\n')
                    generations = []

                    async def default_call(method, params):
                        if method == 'qa.events':
                            return {'result': True}
                        response = await client(method, params)
                        if method == 'worktrees.diff' and 'result' in response:
                            generations.append(response['result']['generation'])
                            if len(generations) == 1:
                                (path / 'page-00').write_text('SECOND-VERSION\n')
                            elif len(generations) == 2:
                                assert generations[0] != generations[1]
                                run('git', 'switch', '--detach', '-q', cwd=path)
                        return response

                    return await render(target, out, evidence, subject or '0123456789abcdef0123456789abcdef',
                                        default_call, frames, provider, 0, defaults=True)
                trees = []
                for n in range(1, 5):
                    response = await client('worktrees.create', dict(scope, title=f'Tree-{n}', operation_id=f'task-{n}'))
                    assert 'result' in response, response
                    tree = response['result']
                    trees.append(tree)
                    path = Path(tree['path'])
                    if n == 2:
                        continue
                    (path / 'file.txt').write_text(f'PATCH-{n}\n')
                    (path / 'marker.json').write_text(json.dumps([f'Tree-{n}', [20, 190, 80] if n == 1 else [190, 20, 80]]))
                checkout = Path(trees[3]['path'])
                (checkout / 'large').write_text('x' * 1100000 + '\nend-marker\n')
                run('git', 'add', '.', cwd=checkout)
                run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'review', cwd=checkout)
                expected = run('git', 'rev-parse', 'HEAD', cwd=checkout)
                proposal = await control('worktrees.merge', dict(id=trees[3]['id'], revision=trees[3]['revision'], operation_id='proposal'))

                batch = None
                retired = trees[1]
                checkout2 = Path(retired['path'])
                ref = run('git', 'rev-parse', retired['branch'], cwd=root)
                ignored = checkout2 / 'only-copy'
                with (root / '.git/info/exclude').open('a') as exclude:
                    exclude.write('\nonly-copy\n')
                removals = []
                last_control_read = time.monotonic()

                async def call(method, params):
                    nonlocal client, member, batch, last_control_read
                    if method == 'chat.send' and params['message'] == 'draft-five':
                        batch = params
                    if method == 'worktrees.remove':
                        assert params['id'] == retired['id']
                        reply = await client(method, params)
                        if not params.get('ticket'):
                            removals.append(reply['result']['ticket'])
                            if len(removals) == 1:
                                ignored.write_text('keep')
                        else:
                            assert params['ticket'] == removals[-1]
                            if len(removals) == 1:
                                assert reply['error']['data'] == 'conflict' and ignored.read_text() == 'keep'
                                failed = await control('worktrees.get', {'worktree_id': retired['id']})
                                assert failed['state'] == 'needs_attention' and 'only-copy' in failed['diagnostic']
                                ignored.unlink()
                            else:
                                assert reply['result']['state'] == 'removed' and not checkout2.exists()
                                assert run('git', 'rev-parse', retired['branch'], cwd=root) == ref
                                removed = await control('worktrees.get', {'worktree_id': retired['id']})
                                assert removed['resources'] == retired['resources'] and removed['title'] == 'Retire-2'
                                history = await control('chat.history', {'session_key': retired['resources'][0]['id'], 'limit': 20})
                                assert 'normal-turn' in str(history)
                        return reply
                    if method == 'qa.queue':
                        await asyncio.wait_for(provider.busy.wait(), timeout=10)
                        follow = await client('chat.send', dict(batch, message='queued-turn', queue_mode='queue', idempotency_key='qa-queued'))
                        queued = follow['result']['run_id']
                        history = await client('chat.history', {'session_key': batch['session_key'], 'limit': 1})
                        assert history['result']['active_run'] and any(row['run_id'] == queued for row in history['result']['pending']), history
                        provider.queued.set()
                        return {'result': {'active': history['result']['active_run'], 'pending': queued}}
                    if method == 'qa.reconnect':
                        if params.get('member'):
                            account = await client('users.create', {'display_name': 'QA reader', 'role': 'member'})
                            member = account['result']['user']['user_id']
                            await control('projects.member.add', {'id': project, 'user_id': member})
                        client, identity = await connect(bool(member))
                        if member:
                            row = await client('worktrees.create', dict(scope, title='Member task', operation_id='member'))
                            assert 'result' in row, row
                        return {'result': identity}
                    if method == 'qa.release':
                        asyncio.get_running_loop().call_later(1, provider.release.set)
                        return {'result': True}
                    if method in ('qa.rejoin', 'qa.revoke'):
                        await control('projects.member.remove', {'id': project, 'user_id': member})
                        assert 'error' in await client('worktrees.list', scope)
                        if method == 'qa.rejoin':
                            # Hold the relay lock until even the first Panel directory read will see membership again.
                            await control('projects.member.add', {'id': project, 'user_id': member})
                            assert 'result' in await client('worktrees.list', scope)
                            return {'result': member}
                        return {'result': True}
                    if method == 'qa.rename':
                        return {'result': await control('projects.rename', {'id': project, 'name': 'Renamed'})}
                    if method == 'qa.events':
                        # Both RPC helpers consume pushed frames only while reading a response.
                        if time.monotonic() - last_control_read >= 2:
                            await control('gateway.metrics.run_concurrency', {})
                            last_control_read = time.monotonic()
                        await client('gateway.metrics.run_concurrency', {})
                        return {'result': True}
                    return await client(method, params)

                assert proposal['ticket']
                patches, result = await render(target, out, evidence, subject or '0123456789abcdef0123456789abcdef', call, frames, provider, iterations)
                assert len(set(removals)) == 2 and not checkout2.exists()
                provider.check()
                assert all(turn.done for turn in provider.turns.values())
                assert run('git', 'rev-parse', 'HEAD', cwd=root) == expected
                for index in (1, 3):
                    own = [patch for tree, patch in patches if tree == trees[index-1]['id'] and 'PATCH-' in patch]
                    assert own and all(re.findall(r'\+PATCH-(\d+)', patch) == [str(index)] for patch in own)
                assert all(not (Path(tree['path']) / 'proof').exists() for tree in trees[1:])
                assert (Path(trees[0]['path']) / 'proof').read_text().strip() == trees[0]['path']
                # Archiving Tree-3 retired its proxy. Stop Tree-1 before checking for leaked listeners.
                if target == 'macos':
                    assert setting(await control(LIST, {}))['runtime_state'] == 'disabled'
                active = trees[0]['id']
                service, = await control('worktrees.preview.list', dict(worktree_id=active))
                stopped = await control('worktrees.preview.stop', dict(id=active, process_id=service['process_id'],
                                                                       operation_id='stop-remaining-preview'))
                assert stopped['stopped'] and not await control('worktrees.preview.list', dict(worktree_id=active))
    return dict(result, transport='ipc' if target == 'macos' else 'wss',
                independent=True, cases=['create', 'runs', 'pty', 'changes', 'preview', 'lifecycle'],
                removal=dict(ignored_refused=True, checkout_absent=True, branch_retained=True, history_retained=True))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    targets = parser.add_mutually_exclusive_group(required=True)
    targets.add_argument('--both', action='store_true')
    targets.add_argument('--target', choices=('macos', 'web'))
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/aleph-server')
    parser.add_argument('--evidence', type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error('Assertions must be enabled')
    assert '<Workbench ' in (PANEL / 'modules/Projects.tsx').read_text(), 'missing New task entry in Projects'
    if sys.platform == 'darwin':
        tempfile.tempdir = '/private/tmp'
    evidence = args.evidence or Path(tempfile.mkdtemp(prefix='worktree-panel-evidence-'))
    evidence.mkdir(parents=True, exist_ok=True)
    print('Panel evidence', evidence.resolve(), flush=True)
    with tempfile.TemporaryDirectory() as scratch:
        base, binary = Path(scratch), args.server.resolve()
        source = binary.parent
        if not (source / 'aleph-providers/terminal').exists():
            version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['package']['version']
            revision = os.environ.get('ALEPH_TERMINAL_PROVIDER_REVISION', version)
            binary, _ = terminal.installed(base, binary, source / 'aleph-terminal-provider', revision)
            shutil.copytree(source / 'aleph-providers/sandbox', binary.parent / 'aleph-providers/sandbox')
        if not (binary.parent / 'aleph-providers/browser').exists():
            staged = base / 'preview'
            staged.mkdir()
            providers = binary.parent / 'aleph-providers'
            binary = browser.stage(staged, SimpleNamespace(server=binary, provider=source / 'aleph-browser-provider', require_epochs=False))
            shutil.copytree(providers, staged / 'aleph-providers', dirs_exist_ok=True)

        exercise(binary, base, evidence.resolve(), ['macos', 'web'] if args.both else [args.target])


def exercise(binary, base, evidence, targets, n=0):
    elapsed = {}
    for target in targets:
        out = base / target
        out.mkdir()
        elapsed[target] = prepare(target, out, evidence)

    def run_target(target):
        out = base / target
        defaults = asyncio.run(verify(target, binary, out, evidence, defaults=True))
        result = asyncio.run(verify(target, binary, out, evidence, n))
        return dict(result, preparation_ms=elapsed[target], defaults=defaults)

    with ThreadPoolExecutor(max_workers=len(targets)) as pool:
        return dict(zip(targets, pool.map(run_target, targets), strict=True))


if __name__ == '__main__':
    main()
