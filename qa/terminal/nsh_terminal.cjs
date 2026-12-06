const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { chromium } = require('@playwright/test');
const WebSocket = require('ws');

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
  const { origin, width, bookmark, spki, operator, member, admin, expectedWasm } = JSON.parse(readFileSync(0, 'utf8'));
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
    await add.click();
    await composer.waitFor();
    await page.waitForFunction(() => !document.querySelector('[placeholder="Terminal input"]')?.disabled);
    await composer.click();
    await page.keyboard.insertText("printf '%s%s\\n' nsh-live- 'PTY-verified'");
    await composer.press('Enter');
    inputEvidence = await composer.evaluate(element => ({ focused: document.activeElement === element, value: element.value, events: globalThis.terminalInputEvents }));
    await page.getByText('nsh-live-PTY-verified', { exact: true }).waitFor({ timeout: 20_000 });
    const typeCommand = async command => {
      await composer.click();
      await page.keyboard.insertText(command);
      await composer.press('Enter');
    };
    const history = page.getByRole('button', { name: 'History', exact: true });
    await typeCommand("printf '\\033[?1049hALT-%s\\n' SCREEN; sleep 3; printf '\\033[?1049l'");
    await page.getByText('ALT-SCREEN', { exact: true }).waitFor({ timeout: 12_000 });
    assert(await history.isDisabled(), 'history must be fenced on the alternate screen');
    await page.getByText('ALT-SCREEN', { exact: true }).waitFor({ state: 'hidden', timeout: 12_000 });
    const cdp = await context.newCDPSession(page);
    await composer.click();
    await page.keyboard.insertText("printf 'IME-%s\\n' '");
    await cdp.send('Input.imeSetComposition', { text: 'ni', selectionStart: 2, selectionEnd: 2 });
    await cdp.send('Input.insertText', { text: '你' });
    await page.keyboard.insertText("'");
    await composer.press('Enter');
    await page.getByText('IME-你', { exact: true }).waitFor({ timeout: 15_000 });
    const committed = calls.filter(call => call.method === 'pty.input').map(call => Buffer.from(call.params.data, 'base64').toString());
    assert.equal(committed.filter(part => part === '你').length, 1);
    assert(!committed.includes('ni'));
    await history.click();
    await page.getByText('Terminal history', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Close history' }).click();
    await page.reload();
    await page.getByText('nsh-live-PTY-verified', { exact: true }).waitFor({ timeout: 20_000 });
    await page.getByRole('button', { name: /^Close / }).click();
    const deadline = Date.now() + 10_000;
    while (!calls.some(call => call.method === 'pty.close' && call.reply) && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 50));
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
      const admission = await memberPage.evaluate(async () => {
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
          return { connected: Boolean(hello.result), definitions: snapshot.result?.declarations,
            denied: Boolean(list.error), code: list.error?.code };
        } finally { socket.close(); }
      });
      assert(admission.connected);
      assert(Array.isArray(admission.definitions));
      assert(!admission.definitions.some(row => row.descriptor.key.tab_id === 'terminal'));
      assert(admission.denied, `member pty.list returned ${admission.code}`);
      assert.equal(await memberPage.getByPlaceholder('Terminal input').count(), 0);
      await foreign.close();
      memberDenied = true;
    }
    let revoked = null;
    if (admin) {
      await add.click();
      await composer.waitFor();
      await page.waitForFunction(() => !document.querySelector('[placeholder="Terminal input"]')?.disabled);
      await typeCommand("printf '%s%s\\n' revoke- 'live-terminal'");
      const liveOutput = page.getByText('revoke-live-terminal', { exact: true });
      await liveOutput.waitFor({ timeout: 12_000 });
      await revokePanelDevice(origin, admin);
      await composer.waitFor({ state: 'hidden', timeout: 15_000 });
      await liveOutput.waitFor({ state: 'hidden', timeout: 15_000 });
      revoked = true;
    }
    assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(faults, []);
    console.log(JSON.stringify({ commands: calls.filter(call => call.method?.startsWith('pty.')).map(call => call.method), terminalOutput: true, alternateScreen: true, composedText: true, memberDenied, revoked, history: true, reattached: true, legacyAssets: 0, wasmSha256 }));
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
