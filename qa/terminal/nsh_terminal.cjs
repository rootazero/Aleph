const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { chromium, expect } = require('@playwright/test');
const WebSocket = require('ws');

const windows = process.platform === 'win32';
const shell = windows ? {
  output: (left, right) => `[Console]::WriteLine('${left}'+'${right}')`,
  alternate: "[Console]::Write([char]27+'[?1049h'); [Console]::WriteLine('ALT-'+'SCREEN'); Start-Sleep -Seconds 3; [Console]::Write([char]27+'[?1049l')",
  imeStart: "[Console]::WriteLine('IME-'+'",
  imeEnd: "')",
  burst: "1..160 | ForEach-Object { [Console]::WriteLine('burst-'+$_) }; [Console]::WriteLine('burst-'+'complete')",
} : {
  output: (left, right) => `printf '%s%s\\n' '${left}' '${right}'`,
  alternate: "printf '\\033[?1049hALT-%s\\n' SCREEN; sleep 3; printf '\\033[?1049l'",
  imeStart: "printf 'IME-%s\\n' '",
  imeEnd: "'",
  burst: "i=1; while [ $i -le 160 ]; do printf 'burst-%s\\n' \"$i\"; i=$((i+1)); done; printf 'burst-%s\\n' complete",
};

async function revokePanelDevice(origin, ticket) {
  const socket = new WebSocket(`${origin.replace(/^https/, 'wss')}/ws`, { origin });
  const adminDevice = 'terminal-qa-admin';
  let id = 0;
  async function call(method, params) {
    const request = ++id;
    const response = new Promise((resolve, reject) => {
      const receive = body => {
        const reply = JSON.parse(body);
        if (reply.id !== request) return;
        clearTimeout(timeout);
        socket.off('message', receive);
        if (reply.error) reject(new Error(`${method} failed (${reply.error.code})`));
        else resolve(reply.result);
      };
      const timeout = setTimeout(() => {
        socket.off('message', receive);
        reject(new Error(`${method} timed out`));
      }, 5_000);
      socket.on('message', receive);
    });
    socket.send(JSON.stringify({ jsonrpc: '2.0', id: request, method, params }));
    return response;
  }
  try {
    await new Promise((resolve, reject) => { socket.once('open', resolve); socket.once('error', reject); });
    const auth = await call('connect', {
      client_info: { name: 'terminal-qa-admin' }, bootstrap_ticket: ticket, device_id: adminDevice,
    });
    assert.equal(auth.authorized, true);
    const { devices } = await call('gateway.devices.list', {});
    const owner = devices.filter(device => device.user_id === 'u-owner' && device.device_id !== adminDevice);
    assert.equal(owner.length, 1, 'fixture needs exactly one browser owner device');
    const result = await call('gateway.devices.revoke', { device_id: owner[0].device_id });
    assert.equal(result.revoked, true);
  } finally {
    socket.close();
  }
}

async function main() {
  const { origin, width, bookmark, spki, operator, member, admin, expectedWasm, benchmark, workspace, fontSize } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome', args: spki ? [`--ignore-certificate-errors-spki-list=${spki}`] : [] });
  const pair = async (context, ticket) => {
    await context.route(`${origin}/__terminal_qa__`, route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }));
    const page = await context.newPage();
    await page.goto(`${origin}/__terminal_qa__`);
    const status = await page.evaluate(async token => (await fetch('/v1/session', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ bootstrap_ticket: token }),
    })).status, ticket);
    await page.close();
    assert.equal(status, 204);
  };
  const calls = [];
  const assets = [];
  const events = [];
  const faults = [];
  const consoleErrors = [];
  let inputEvidence = null;
  const context = await browser.newContext({ viewport: { width, height: 800 }, locale: 'en-US' });
  if (operator) await pair(context, operator);
  const page = await context.newPage();
  page.on('pageerror', error => faults.push(error.message));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  await page.addInitScript(() => {
    globalThis.terminalInputEvents = [];
    for (const type of ['input', 'beforeinput', 'keydown', 'focusin', 'submit']) {
      document.addEventListener(type, event => {
        if (event.target?.placeholder === 'Terminal input') {
          globalThis.terminalInputEvents.push([type, event.key ?? null, event.target.value]);
        }
      }, true);
    }
  });
  page.on('request', request => assets.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const call = JSON.parse(payload.subarray(4));
      calls.push(call);
      if (call.id !== undefined) pending.set(call.id, call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const frame = JSON.parse(payload.subarray(4));
      const call = pending.get(frame.id);
      if (call) call.reply = frame;
      else if (frame.error || frame.method) events.push(frame);
    });
  });
  try {
    const composer = page.getByPlaceholder('Terminal input');
    const add = page.getByRole('button', { name: 'New terminal' });
    const destination = `${origin}/v1/panel/#/terminal`;
    const wasm = expectedWasm && page.waitForResponse(response =>
      response.ok() && response.url() === `${origin}${expectedWasm.path}`, { timeout: 20_000 });
    wasm?.catch(() => {});
    const start = performance.now();
    await page.goto(bookmark ? `${origin}/terminal` : destination);
    assert.equal(page.url(), destination);
    let wasmSha256;
    if (wasm) {
      const response = await wasm;
      assert.match(response.headers()['content-type'], /^application\/wasm/);
      const delivered = await context.request.get(response.url());
      assert.equal(delivered.status(), 200);
      wasmSha256 = createHash('sha256').update(await delivered.body()).digest('hex');
      assert.equal(wasmSha256, expectedWasm.sha256);
    }
    await page.getByText('No terminal sessions', { exact: true }).waitFor();
    const readyMs = performance.now() - start;
    const spawn = performance.now();
    await add.click();
    await composer.waitFor();
    await page.waitForFunction(() => !document.querySelector('[placeholder="Terminal input"]')?.disabled);
    const spawnMs = performance.now() - spawn;
    await composer.click();
    if (windows && workspace) {
      await page.keyboard.insertText("Set-PSReadLineOption -PredictionSource None; [Console]::WriteLine('QA-'+'ready')");
      await composer.press('Enter');
      await page.getByText('QA-ready', { exact: true }).waitFor({ timeout: 15_000 });
    }
    await page.keyboard.insertText(shell.output('nsh-live-', 'PTY-verified'));
    await composer.press('Enter');
    inputEvidence = await composer.evaluate(element => ({ focused: document.activeElement === element, value: element.value, events: globalThis.terminalInputEvents }));
    const renderedMarker = page.getByText('nsh-live-PTY-verified', { exact: true });
    await renderedMarker.waitFor({ timeout: 20_000 });
    if (fontSize != null) {
      const appearance = calls.find(call => call.method === 'pty.list' && call.reply?.result)?.reply.result.appearance;
      assert.equal(appearance?.font_size_px, fontSize);
      assert.equal(await renderedMarker.evaluate(element => getComputedStyle(element).fontSize), `${fontSize}px`);
    }
    const typeCommand = async command => {
      await composer.click();
      await page.keyboard.insertText(command);
      await composer.press('Enter');
    };
    const history = page.getByRole('button', { name: 'History', exact: true });
    await typeCommand(shell.alternate);
    await page.getByText('ALT-SCREEN', { exact: true }).waitFor({ timeout: 12_000 });
    assert(await history.isDisabled(), 'history must be fenced on the alternate screen');
    await page.getByText('ALT-SCREEN', { exact: true }).waitFor({ state: 'hidden', timeout: 12_000 });
    const cdp = await context.newCDPSession(page);
    await composer.click();
    await page.keyboard.insertText(shell.imeStart);
    await cdp.send('Input.imeSetComposition', { text: 'ni', selectionStart: 2, selectionEnd: 2 });
    await cdp.send('Input.insertText', { text: '你' });
    await page.keyboard.insertText(shell.imeEnd);
    await composer.press('Enter');
    await page.getByText('IME-你', { exact: true }).waitFor({ timeout: 15_000 });
    const committed = calls.filter(call => call.method === 'pty.input').map(call => Buffer.from(call.params.data, 'base64').toString());
    assert.equal(committed.filter(part => part === '你').length, 1);
    assert(!committed.includes('ni'));
    if (workspace) {
      const command = shell.output('nsh-paste-', 'verified');
      const priorCalls = calls.length;
      await composer.evaluate((element, text) => {
        const clipboardData = new DataTransfer();
        clipboardData.setData('text/plain', text);
        element.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
      }, command);
      await composer.press('Enter');
      await page.getByText('nsh-paste-verified', { exact: true }).waitFor({ timeout: 15_000 });
      const pasteWrites = calls.slice(priorCalls).filter(call => call.method === 'pty.input')
        .map(call => Buffer.from(call.params.data, 'base64').toString());
      assert.equal(pasteWrites.filter(part => part.includes(command)).length, 1);
      const fastCommand = shell.output('nsh-fast-', 'verified');
      const priorFastCalls = calls.length;
      await composer.evaluate((element, text) => {
        for (const character of text) {
          element.value += character;
          element.dispatchEvent(new InputEvent('input', { data: character, bubbles: true }));
        }
      }, fastCommand);
      await composer.press('Enter');
      await page.getByText('nsh-fast-verified', { exact: true }).waitFor({ timeout: 15_000 });
      const fastWrites = calls.slice(priorFastCalls).filter(call => call.method === 'pty.input')
        .map(call => Buffer.from(call.params.data, 'base64').toString());
      assert.equal(fastWrites.join(''), `${fastCommand}\r`);
    }
    await history.click();
    await page.getByText('Terminal history', { exact: true }).waitFor();
    await expect.poll(() => calls.some(call => call.method === 'pty.history' && call.reply?.result)).toBe(true);
    await page.getByRole('button', { name: 'Close history' }).click();
    await page.reload();
    await page.getByText('nsh-live-PTY-verified', { exact: true }).waitFor({ timeout: 20_000 });
    const sessionClose = page.getByRole('button', { name: /^Close (?!workspace$|history$)/ });
    const metrics = benchmark ? { readyMs, spawnMs, switchMs: null, inputMs: [], burstMs: null, burstFrames: null } : undefined;
    if (metrics) {
      const firstTab = sessionClose.first().locator('xpath=preceding-sibling::*[1]');
      await add.click();
      await sessionClose.nth(1).waitFor();
      await composer.waitFor();
      await page.waitForFunction(() => !document.querySelector('[placeholder="Terminal input"]')?.disabled);
      await typeCommand(shell.output('second-session-', 'ready'));
      await page.getByText('second-session-ready', { exact: true }).waitFor();
      const switching = performance.now();
      await firstTab.click();
      await page.getByText('nsh-live-PTY-verified', { exact: true }).waitFor();
      metrics.switchMs = performance.now() - switching;
      await sessionClose.nth(1).click();
      await sessionClose.nth(1).waitFor({ state: 'detached' });
      for (let sample = 0; sample < 12; sample += 1) {
        const sent = performance.now();
        await typeCommand(shell.output('terminal-sample-', `${sample}`));
        await page.getByText(`terminal-sample-${sample}`, { exact: true }).waitFor();
        metrics.inputMs.push(performance.now() - sent);
      }
      const priorEvents = events.length;
      const sent = performance.now();
      await typeCommand(shell.burst);
      await page.getByText('burst-complete', { exact: true }).waitFor();
      metrics.burstMs = performance.now() - sent;
      metrics.burstFrames = events.slice(priorEvents).filter(frame =>
        frame.method === 'pty.screen' || frame.params?.topic === 'pty.screen').length;
    }
    const priorCalls = calls.length;
    await sessionClose.click();
    const deadline = Date.now() + 10_000;
    while (!calls.slice(priorCalls).some(call => call.method === 'pty.close' && call.reply?.result !== undefined) && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert(calls.slice(priorCalls).some(call => call.method === 'pty.close' && call.reply?.result !== undefined));
    await sessionClose.waitFor({ state: 'detached' });
    if (workspace) {
      const openWorkspace = page.getByRole('button', { name: /^(Open workspace|打开工作区)$/ });
      const closeWorkspace = page.getByRole('button', { name: /^(Close workspace|关闭工作区)$/ });
      const artifacts = page.getByText(/^(Artifacts|制品)$/).last();
      const files = page.getByText(/^(No recent conversation files\.|没有最近的对话文件。)$/);
      if (width === 390) {
        await openWorkspace.waitFor();
        await openWorkspace.click();
      }
      await closeWorkspace.waitFor();
      await artifacts.click();
      await files.waitFor();
      await closeWorkspace.click();
      await openWorkspace.waitFor();
      await openWorkspace.click();
      await files.waitFor();
    }
    for (const method of ['pty.list', 'pty.spawn', 'pty.attach', 'pty.input', 'pty.resize', 'pty.history', 'pty.close']) {
      assert(calls.some(call => call.method === method && call.reply?.result !== undefined), `Missing successful ${method}`);
    }
    let memberDenied = null;
    if (member) {
      const foreign = await browser.newContext({ viewport: { width, height: 800 }, locale: 'en-US' });
      await pair(foreign, member);
      const memberPage = await foreign.newPage();
      await memberPage.goto(bookmark ? `${origin}/terminal` : destination);
      const admission = await memberPage.evaluate(async checkSettings => {
        const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/v1/ws`, 'aleph.protocol.v1');
        socket.binaryType = 'arraybuffer';
        const opened = new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
        const rpc = (id, method, params) => new Promise(resolve => {
          const receive = ({ data }) => {
            const reply = JSON.parse(new TextDecoder().decode(data.slice(4)));
            if (reply.id === id) { socket.removeEventListener('message', receive); resolve(reply); }
          };
          socket.addEventListener('message', receive);
          const body = new TextEncoder().encode(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
          const packet = new Uint8Array(body.length + 4);
          new DataView(packet.buffer).setUint32(0, body.length);
          packet.set(body, 4);
          socket.send(packet);
        });
        try {
          await opened;
          const hello = await rpc(1, 'system.hello', {
            protocol: { major: 1, minor: 0 },
            client: { name: 'terminal-qa', version: '0.1.0', platform: 'web', ui_runtime: 'nsh' },
            features: ['live_events'],
          });
          if (!hello.result) throw new Error(`Member hello refused: ${JSON.stringify(hello.error)}`);
          const snapshot = await rpc(2, 'panel.capabilities.snapshot', {});
          const list = await rpc(3, 'pty.list', {});
          const settings = checkSettings && await rpc(4, 'config.get', { section: 'policies.terminal' });
          const write = checkSettings && await rpc(5, 'config.patch', {
            path: 'policies.terminal', patch: { font_size_px: 96 }, idempotency_key: 'terminal-qa-member-settings',
          });
          return { connected: Boolean(hello.result), definitions: snapshot.result?.declarations,
            denied: Boolean(list.error), code: list.error?.code, settingsDenial: settings?.error?.code,
            settingsWriteDenial: write?.error?.code };
        } finally { socket.close(); }
      }, fontSize != null);
      assert(admission.connected);
      assert(Array.isArray(admission.definitions));
      assert(!admission.definitions.some(row => row.descriptor.key.tab_id === 'terminal'));
      assert(admission.denied, `member pty.list returned ${admission.code}`);
      if (fontSize != null) {
        assert(admission.settingsDenial != null && admission.settingsDenial !== -32601,
          'A mounted terminal settings read must be denied for Members');
        assert(admission.settingsWriteDenial != null && admission.settingsWriteDenial !== -32601,
          'A mounted terminal settings write must be denied for Members');
      }
      assert.equal(await memberPage.getByPlaceholder('Terminal input').count(), 0);
      await foreign.close();
      memberDenied = true;
    }
    let revoked = null;
    let settingsReplayed = false;
    if (admin) {
      await add.click();
      await composer.waitFor();
      await page.waitForFunction(() => !document.querySelector('[placeholder="Terminal input"]')?.disabled);
      await typeCommand(shell.output('revoke-', 'live-terminal'));
      const liveOutput = page.getByText('revoke-live-terminal', { exact: true });
      await liveOutput.waitFor({ timeout: 12_000 });
      if (fontSize != null) {
        const newSize = fontSize === 96 ? 95 : fontSize + 1;
        await page.getByRole('button', { name: /^(Settings|设置)$/ }).click();
        await page.getByText(/^(Policies|策略)$/).last().click();
        const font = page.getByRole('textbox', { name: /^(Terminal font size \(px\)|终端字号（像素）)$/ });
        await expect(font).toHaveValue(String(fontSize));
        await font.fill(String(newSize));
        await page.getByRole('button', { name: /^(Save terminal settings|保存终端设置)$/ }).click();
        await expect.poll(() => calls.some(call => call.method === 'config.patch'
          && call.params?.path === 'policies.terminal' && call.params?.patch?.font_size_px === newSize
          && call.reply?.result !== undefined)).toBeTruthy();
        await expect(page.getByText(/^(Terminal settings saved\.|终端设置已保存。)/)).toBeVisible();
        await page.getByRole('button', { name: /^(Open Terminal|打开终端)$/ }).click();
        await expect(liveOutput).toHaveCSS('font-size', `${newSize}px`);
        settingsReplayed = true;
      }
      await revokePanelDevice(origin, admin);
      await composer.waitFor({ state: 'hidden', timeout: 15_000 });
      await liveOutput.waitFor({ state: 'hidden', timeout: 15_000 });
      revoked = true;
    }
    assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(faults, []);
    const sizes = calls.filter(call => call.method === 'pty.resize' && call.reply?.result !== undefined)
      .map(({ params: { rows, cols } }) => ({ rows, cols }));
    console.log(JSON.stringify({ commands: calls.filter(call => call.method?.startsWith('pty.')).map(call => call.method), terminalOutput: true, alternateScreen: true, composedText: true, memberDenied, revoked, history: true, reattached: true, workspaceReplayed: Boolean(workspace), settingsReplayed, fontSize, legacyAssets: 0, wasmSha256, sizes, metrics }));
  } catch (error) {
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1800));
    console.error('Calls:', calls.map(call => [call.method, call.reply?.error?.code, call.reply?.error?.message]));
    const snapshot = calls.find(call => call.method === 'panel.capabilities.snapshot')?.reply?.result;
    console.error('Capabilities:', snapshot?.declarations?.map(({ descriptor }) => descriptor.key));
    console.error('Terminal DOM input:', inputEvidence);
    console.error('Terminal events:', events.map(frame => [frame.method, frame.params?.topic, frame.error?.message]).slice(0, 20));
    console.error('Attach response shape:', Object.keys(calls.find(call => call.method === 'pty.attach')?.reply?.result ?? {}));
    console.error('Browser errors:', faults, consoleErrors);
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
