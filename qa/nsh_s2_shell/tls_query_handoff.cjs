const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { chromium, expect } = require('@playwright/test');

const fixture = JSON.parse(fs.readFileSync(0, 'utf8'));
const isExchange = (response) => new URL(response.url()).pathname === '/v1/session'
  && response.request().method() === 'POST';
const cookie = async (context) => (await context.cookies()).find(({ name }) => name === '__Host-aleph-v1');

async function openBookmark(context, ticket) {
  const page = await context.newPage();
  const assets = [];
  const referrers = [];
  page.on('request', (request) => {
    assets.push(new URL(request.url()).pathname);
    referrers.push(request.headers().referer ?? '');
  });
  const url = new URL('/?panel=legacy#/chat', fixture.origin);
  url.searchParams.set('bt', ticket);
  const [response] = await Promise.all([
    page.waitForResponse(isExchange),
    page.goto(url.href).catch((error) => {
      if (!String(error).includes('net::ERR_ABORTED')) throw error;
    }),
  ]);
  assert.equal(response.request().headers().referer ?? '', '');
  await page.waitForURL(`${fixture.origin}/v1/panel/#/chat`);
  return { page, status: response.status(), assets, referrers };
}

async function verifyDashboardBookmarks(page) {
  const results = [];
  for (const [suffix, label, method] of [
    ['overview', 'Gateway: healthy', 'health'],
    ['subagents', 'No subagents in visible sessions.', 'subagent.tree'],
  ]) {
    const route = `/dashboard/${suffix}`;
    const destination = `${fixture.origin}/v1/panel/#${route}`;
    const methods = new Set();
    const legacyRequests = [];
    const onRequest = (request) => {
      const pathname = new URL(request.url()).pathname;
      if (/aleph_panel|leptos|trunk/i.test(pathname)) legacyRequests.push(pathname);
    };
    const onSocket = (socket) => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      socket.on('framesent', ({ payload }) => {
        if (Buffer.isBuffer(payload)) methods.add(JSON.parse(payload.subarray(4)).method);
      });
    };
    page.on('request', onRequest);
    page.on('websocket', onSocket);
    try {
      await page.bringToFront();
      await page.goto(`${fixture.origin}${route}`);
      assert.equal(page.url(), destination);
      await page.getByText(label, { exact: true }).waitFor();
      assert(methods.has(method));
      methods.clear();
      await page.reload();
      await page.getByText(label, { exact: true }).waitFor();
      assert(methods.has(method));
      assert.deepEqual(legacyRequests, []);
      results.push({ route, method, visibleAfterReload: true });
    } catch (error) {
      const body = await page.locator('body').innerText();
      throw new Error(`${route} ${page.url()} sent ${[...methods].join(', ')}. Visible text: ${body}`, { cause: error });
    } finally {
      page.off('request', onRequest);
      page.off('websocket', onSocket);
    }
  }
  return results;
}

const BOOKMARK_READS = new Map([
  ['#/agents', 'agents.list'],
  ['#/chat/history', 'sessions.list'],
  ['#/dashboard/cron', 'cron.list'],
  ['#/dashboard/logs', 'daemon.logs'],
  ['#/dashboard/overview', 'health'],
  ['#/dashboard/subagents', 'subagent.tree'],
  ['#/extensions', 'extensions.installed'],
  ['#/projects', 'projects.list'],
  ['#/settings/acp', 'config.get:acp'],
  ['#/settings/behavior', 'behavior_config.get'],
  ['#/settings/browser', 'browser_config.get'],
  ['#/settings/channels', 'channels.list'],
  ['#/settings/channels/discord', 'config.get:channels'],
  ['#/settings/channels/voice_call', 'config.get:channels'],
  ['#/settings/embedding-providers', 'embedding_providers.list'],
  ['#/settings/execution', 'execution_config.get'],
  ['#/settings/general', 'general_config.get'],
  ['#/settings/generation-providers', 'generation_providers.list'],
  ['#/settings/mcp', 'mcp_config.list'],
  ['#/settings/memory', 'memory_config.summary'],
  ['#/settings/plugins', 'plugins.list'],
  ['#/settings/policies', 'config.get_tool_permissions'],
  ['#/settings/providers', 'providers.list'],
  ['#/settings/reranking-providers', 'rerank_config.get'],
  ['#/settings/search', 'search_config.get'],
  ['#/settings/security', 'security_config.get'],
  ['#/settings/workspaces', 'workspace.list'],
  ['#/teams', 'teams.list'],
  ['#/terminal', 'pty.list'],
]);

const BOOKMARK_READ_ACTIONS = new Map([
  ['#/settings/behavior', 'Configure reply delivery'],
  ['#/settings/execution', 'Configure execution limits'],
  ['#/settings/memory', 'Open Gateway memory settings'],
]);

async function verifyBookmarkInventory(context) {
  const bookmarks = JSON.parse(fs.readFileSync(path.join(__dirname, 'bookmark_inventory.json')));
  const receipts = [];
  for (const [route, hash] of Object.entries(bookmarks)) {
    const page = await context.newPage();
    const assets = [];
    const errors = [];
    const observedReads = new Set();
    const expectedRead = BOOKMARK_READS.get(hash);
    let successfulSnapshots = 0;
    page.on('pageerror', error => errors.push(String(error)));
    page.on('request', request => {
      const url = new URL(request.url());
      if (/aleph_panel|leptos|panel_loader\.js|trunk/i.test(url.pathname)) assets.push(url.pathname);
    });
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      const reads = new Map();
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const call = JSON.parse(payload.subarray(4));
        const method = call.method === 'config.get' ? `config.get:${call.params?.section}` : call.method;
        if (method === 'panel.capabilities.snapshot' || method === expectedRead) reads.set(call.id, method);
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const reply = JSON.parse(payload.subarray(4));
        const method = reads.get(reply.id);
        reads.delete(reply.id);
        if (!method || Object.hasOwn(reply, 'error') || !Object.hasOwn(reply, 'result')) return;
        if (method === 'panel.capabilities.snapshot') successfulSnapshots++;
        else observedReads.add(socket);
      });
    });
    try {
      const engine = page.waitForResponse(response => response.ok() &&
        /^\/v1\/panel\/nsh\..+\.wasm$/.test(new URL(response.url()).pathname), { timeout: 12000 });
      // Handling the independent timeout here preserves the navigation failure that triggered it.
      engine.catch(() => {});
      const response = await page.goto(`${fixture.origin}${route}`);
      assert.equal(response.status(), 200);
      await page.waitForURL(`${fixture.origin}/v1/panel/${hash}`, { timeout: 10000 });
      const wasm = await engine;
      assert.match(wasm.headers()['content-type'], /^application\/wasm/);
      const readAction = BOOKMARK_READ_ACTIONS.get(hash);
      const openRead = () => readAction
        ? page.getByRole('button', { name: readAction, exact: true }).click({ timeout: 12000 })
        : Promise.resolve();
      await expect.poll(() => successfulSnapshots, { timeout: 12000 }).toBe(1);
      await openRead();
      if (expectedRead) await expect.poll(() => observedReads.size, { timeout: 12000 }).toBe(1);
      await page.reload();
      await expect.poll(() => successfulSnapshots, { timeout: 12000 }).toBe(2);
      await openRead();
      if (expectedRead) await expect.poll(() => observedReads.size, { timeout: 12000 }).toBe(2);
      assert.deepEqual(assets, []);
      assert.deepEqual(errors, []);
      receipts.push({ route, hash, successfulSnapshots, expectedRead, successfulReadConnections: observedReads.size, legacyAssets: 0 });
    } catch (error) {
      receipts.push({ route, hash, actual: page.url(), successfulSnapshots, expectedRead, successfulReadConnections: observedReads.size, assets, errors, failure: String(error) });
    } finally {
      await page.close();
    }
  }
  fs.writeFileSync(path.join(fixture.out, 'inventory.json'), JSON.stringify(receipts, null, 2));
  assert.deepEqual(receipts.filter(receipt => receipt.failure).map(({ route, failure }) => ({ route, failure })), []);
  return { bookmarks: receipts.length, legacyAssets: 0 };
}

async function verifyPrimaryBookmark(page, route) {
  const definitions = {
    '/agents/': ["#/agents", () => page.getByRole('button', { name: 'Refresh agents', exact: true }), 'agents.list'],
    '/teams/': ["#/teams", () => page.getByText('No teams', { exact: true }), 'teams.list'],
    '/chat/': ["#/chat", () => page.getByPlaceholder('Message Aleph'), 'panel.capabilities.snapshot'],
    '/dashboard/': ["#/dashboard/overview", () => page.getByText('Gateway: healthy', { exact: true }), 'health'],
    '/projects/': ["#/projects", () => page.getByText('No visible projects.', { exact: true }), 'projects.list'],
    '/settings/': ["#/settings", () => page.getByText('Appearance', { exact: true }).first(), 'panel.capabilities.snapshot'],
  };
  const [hash, visible, method] = definitions[route];
  const results = [];
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Set();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const message = JSON.parse(payload.subarray(4));
      if (message.method === method) pending.add(message.id);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const message = JSON.parse(payload.subarray(4));
      if (pending.delete(message.id)) results.push(message.error ?? null);
    });
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(`${fixture.origin}/v1/panel/${hash}`);
  await visible().waitFor();
  await expect.poll(() => results.length).toBeGreaterThanOrEqual(1);
  const beforeReload = results.length;
  await page.reload();
  await visible().waitFor();
  await expect.poll(() => results.length).toBeGreaterThan(beforeReload);
  assert(results.every(result => result === null));
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { route, method, successfulReplies: results.length, visibleAfterReload: true, legacyAssets: 0 };
}

async function verifyBrowserSettings(page) {
  const route = '/settings/browser/';
  const baseline = fixture.browserBaseline;
  const calls = [];
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const { id, method, params } = JSON.parse(payload.subarray(4));
      if (!method?.startsWith('browser_config.') && !method?.startsWith('capabilities.settings.')
        && method !== 'runtimes.list') return;
      const call = { method, params, sentTime: performance.now() };
      pending.set(id, call);
      calls.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) {
        call.reply = reply;
        call.replyTime = performance.now();
        pending.delete(reply.id);
      }
    });
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const timeout = page.getByLabel('Navigation timeout', { exact: true });
  const updates = () => calls.filter(call => call.method === 'browser_config.update');
  const keys = new Set();
  const assertWrite = (update, patch) => {
    const { idempotency_key, ...params } = update.params;
    assert.match(idempotency_key, /^[0-9a-f-]{36}$/i);
    assert(!keys.has(idempotency_key), 'separate edits must use separate keys');
    keys.add(idempotency_key);
    assert.deepEqual(params, { patch });
  };
  const ready = async offset => {
    if (baseline) await button('Load browser settings').click();
    await expect(timeout).toBeVisible();
    await expect.poll(() => calls.slice(offset).some(call => call.method === 'runtimes.list' && call.reply?.result)).toBe(true);
    const reads = calls.slice(offset).filter(call => call.method === 'browser_config.get');
    assert.equal(reads.length, 1);
    assert(reads[0].reply?.result);
    return reads[0].reply.result;
  };
  const submit = async input => {
    if (baseline) await button('Save browser settings').click();
    else await input.press('Tab');
  };
  const save = async value => {
    const offset = updates().length;
    await timeout.fill(String(value));
    const start = performance.now();
    await submit(timeout);
    await expect.poll(() => updates()[offset]?.reply?.result?.success).toBe(true);
    const update = updates()[offset];
    const elapsed = update.replyTime - start;
    assert.equal(update.reply.result.provider.persisted, true);
    const reloadImpact = update.reply.result.reload_impact.kind;
    assert(['live', 'restart'].includes(reloadImpact), JSON.stringify(update.reply.result));
    assert.equal(updates().length, offset + 1);
    if (baseline) assert.equal(update.params.nav_timeout_secs, value);
    else assertWrite(update, { nav_timeout_secs: value });
    return { ms: elapsed, rpcMs: update.replyTime - update.sentTime,
      payloadBytes: Buffer.byteLength(JSON.stringify(update.params)), rpc: 1, reloadImpact };
  };

  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/settings/browser`);
  const before = await ready(0);
  assert.equal(updates().length, 0, 'loading never sends a write');
  await timeout.fill('0');
  await submit(timeout);
  assert.equal(updates().length, 0, 'an invalid timeout never sends a write');
  const timings = [];
  let lastMeasuredTimeout = before.nav_timeout_secs;
  for (let sample = 0; sample < (fixture.browserSamples ?? 0); sample++) {
    await page.evaluate(() => { location.hash = '/settings/general'; });
    await expect(timeout).toBeHidden();
    const offset = calls.length;
    const start = performance.now();
    await page.evaluate(() => { location.hash = '/settings/browser'; });
    await ready(offset);
    const load = { ms: performance.now() - start, rpc: calls.slice(offset).map(call => call.method) };
    lastMeasuredTimeout = sample % 2 === 0 ? 44 : 45;
    const write = await save(lastMeasuredTimeout);
    timings.push({ load, write });
  }
  let lastWrite;
  let actionTimeout = before.action_timeout_secs;
  const second = baseline ? null : await page.context().newPage();
  try {
    if (second) {
      await second.goto(`${fixture.origin}${route}`);
      await expect(second.getByRole('textbox', { name: 'Navigation timeout', exact: true }))
        .toHaveValue(String(lastMeasuredTimeout));
    }
    lastWrite = await save(43);
    if (second) {
      const action = second.getByRole('textbox', { name: 'Action timeout', exact: true });
      actionTimeout = before.action_timeout_secs === 17 ? 18 : 17;
      await action.fill(String(actionTimeout));
      await action.press('Tab');
      await expect(second.getByText(/^Saved\./)).toBeVisible();
    }
  } finally {
    await second?.close();
  }
  const offset = calls.length;
  await page.reload();
  const after = await ready(offset);
  await expect(timeout).toHaveValue('43');
  assert.deepEqual(after, { ...before, nav_timeout_secs: 43, action_timeout_secs: actionTimeout });
  assert.equal(updates().length, timings.length + 1, 'unexpected update outside the valid edits');
  let domainEdits = 0;
  let checkedControls = [];
  if (!baseline) {
    const expectPatch = async (patch, edit) => {
      const offset = updates().length;
      await edit();
      await expect.poll(() => updates()[offset]?.reply?.result?.provider.persisted).toBe(true);
      assert.equal(updates().length, offset + 1);
      assertWrite(updates()[offset], patch);
    };
    const allowed = page.getByRole('textbox', { name: 'Allowed domains', exact: true });
    const original = after.allowed_domains;
    for (const [text, expected] of [
      ['  alpha.example\n\n beta.example  ', ['alpha.example', 'beta.example']],
      [original.join('\n'), original],
    ]) {
      await expectPatch({ allowed_domains: expected }, async () => {
        await allowed.fill(text);
        await allowed.press('Tab');
      });
      await expect(allowed).toHaveValue(expected.join('\n'));
      domainEdits++;
    }
    if (fixture.browserSamples) {
      const controls = [
        ['radio', 'Chrome DevTools (Visible)', 'default_driver', 'existing_session'],
        ['radio', 'Playwright CLI (Headless)', 'default_driver', 'managed'],
        ['radio', 'Aleph CDP (obscura)', 'default_driver', 'cdp'],
        ['radio', 'Isolated Instance', 'devtools_profile', 'managed'],
        ['switch', 'Run managed browsers headless', 'headless', !after.headless],
        ['switch', 'Block private network access', 'block_private', !after.block_private],
        ['switch', 'Block credentials in URLs', 'block_secrets_in_url', !after.block_secrets_in_url],
        ['switch', 'Block credentials in page input', 'block_secrets_in_input', !after.block_secrets_in_input],
        ['switch', 'Redact credentials in page content', 'redact_secrets_in_content', !after.redact_secrets_in_content],
      ];
      const expected = { ...after };
      for (const [role, name, field, value] of controls) {
        if (expected[field] === value) continue;
        const control = page.getByRole(role, { name, exact: true });
        await expectPatch({ [field]: value }, () => control.click());
        await expect(control).toHaveAttribute('aria-checked', String(role === 'radio' || value));
        expected[field] = value;
        checkedControls.push(field);
      }
      const action = page.getByRole('textbox', { name: 'Action timeout', exact: true });
      const blocked = page.getByRole('textbox', { name: 'Blocked domains', exact: true });
      for (const [control, field, text, value] of [
        [action, 'action_timeout_secs', String(actionTimeout === 17 ? 18 : 17), actionTimeout === 17 ? 18 : 17],
        [blocked, 'blocked_domains', ' danger.example \n\n', ['danger.example']],
      ]) {
        await expectPatch({ [field]: value }, async () => {
          await control.fill(text);
          await control.press('Tab');
        });
        expected[field] = value;
        checkedControls.push(field);
      }
      const offset = calls.length;
      await page.reload();
      const reloaded = await ready(offset);
      for (const field of checkedControls) assert.deepEqual(reloaded[field], expected[field], field);
      checkedControls = [...new Set(checkedControls)];
    }
  }
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  await page.screenshot({ path: path.join(fixture.out, 'browser-settings.png') });
  if (!baseline) {
    const capability = page.getByRole('checkbox', { name: 'Browser', exact: true });
    await expect(capability).toBeChecked();
    const beforeActivation = updates().length;
    await capability.click();
    const activation = () => calls.find(call => call.method === 'capabilities.settings.set');
    await expect.poll(() => activation()?.reply?.result?.item?.configured_enabled).toBe(false);
    assert.equal(activation().params.enabled, false);
    assert.equal(typeof activation().params.revision, 'string');
    assert.match(activation().params.idempotency_key, /^[0-9a-f-]{36}$/i);
    assert.equal(updates().length, beforeActivation);
    await button('Open Runtimes').click();
    await page.waitForURL(`${fixture.origin}/v1/panel/#/dashboard/runtimes`);
  }
  return { route, navigationTimeout: 43, actionTimeout, runtimeRead: true, reloadImpact: lastWrite.reloadImpact,
    policyPreserved: true, domainEdits, checkedControls, legacyAssets: 0, lastWrite, timings };
}

async function verifyBrowserMember(browser, options) {
  const context = await browser.newContext(options);
  try {
    const { page, status } = await openBookmark(context, fixture.legacy);
    assert.equal(status, 204);
    await page.getByPlaceholder('Message Aleph').waitFor();
    const denied = await page.evaluate(() => new Promise((resolve, reject) => {
      const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/v1/ws`, 'aleph.protocol.v1');
      socket.binaryType = 'arraybuffer';
      const replies = [];
      const timer = setTimeout(() => finish(new Error('Browser authorization check timed out')), 5000);
      function finish(error) {
        clearTimeout(timer);
        socket.close();
        if (error) reject(error);
        else resolve(replies);
      }
      function send(id, method, params) {
        const payload = new TextEncoder().encode(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
        const frame = new Uint8Array(payload.length + 4);
        new DataView(frame.buffer).setUint32(0, payload.length);
        frame.set(payload, 4);
        socket.send(frame);
      }
      socket.onerror = () => finish(new Error('Browser authorization socket failed'));
      socket.onopen = () => send(1, 'system.hello', {
        protocol: { major: 1, minor: 0 },
        client: { name: 'aleph-panel', version: '0.1.0', platform: 'web', ui_runtime: 'nsh' },
        features: [],
      });
      socket.onmessage = ({ data }) => {
        const response = JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
        if (response.id === 1) {
          if (response.error) return finish(new Error('Browser authorization handshake failed'));
          send(2, 'browser_config.get', {});
          send(3, 'browser_config.update', { patch: { nav_timeout_secs: 46 }, idempotency_key: crypto.randomUUID() });
        } else if (response.id === 2 || response.id === 3) {
          replies.push(response);
          if (replies.length === 2) finish();
        }
      };
    }));
    for (const response of denied) {
      assert.equal(response.error?.code, -32000);
      assert.match(response.error.message, /requires operator privileges/);
    }
    return { readDenied: true, updateDenied: true };
  } finally {
    await context.close();
  }
}

async function verifyWorkspaceSettings(page, browser, options) {
  const route = '/settings/workspaces/';
  const track = current => {
    const requests = [];
    const calls = [];
    current.on('request', request => requests.push(new URL(request.url()).pathname));
    current.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      const pending = new Map();
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const { id, method, params } = JSON.parse(payload.subarray(4));
        if (!method?.startsWith('workspace.')) return;
        const call = { method, params };
        pending.set(id, call);
        calls.push(call);
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const reply = JSON.parse(payload.subarray(4));
        const call = pending.get(reply.id);
        if (call) {
          call.reply = reply;
          pending.delete(reply.id);
        }
      });
    });
    return { requests, calls };
  };
  const { requests, calls } = track(page);
  const open = async current => {
    await current.goto(`${fixture.origin}${route}`);
    await current.waitForURL(`${fixture.origin}/v1/panel/#/settings/workspaces`);
  };
  await open(page);
  const button = name => page.getByRole('button', { name, exact: true });
  const input = name => page.getByRole('textbox', { name, exact: true });
  const id = 'nsh-workspace-fixture';
  const row = button(`Open workspace ${id}`);
  await button('New workspace').click();
  await input('Workspace ID').fill(id);
  await input('Workspace name').fill('NSH workspace');
  await input('Workspace description').fill('Original description');
  await input('Workspace icon').fill('W');
  await button('Save workspace').click();
  await expect(input('Workspace name')).toHaveValue('NSH workspace');
  await expect.poll(() => calls.find(call => call.method === 'workspace.create')?.reply?.result?.workspace?.id).toBe(id);
  if (fixture.width === 390) await expect(row).toHaveCount(0);
  else await expect(row).toBeVisible();
  await input('Workspace description').fill('Updated description');
  await button('Save workspace').click();
  await expect.poll(() => calls.find(call => call.method === 'workspace.update')?.reply?.result?.workspace?.description).toBe('Updated description');
  const patch = calls.find(call => call.method === 'workspace.update').params;
  assert.equal(patch.id, id);
  assert.equal(patch.name, undefined);
  assert.equal(patch.icon, undefined);
  await button('Archive workspace').click();
  await button('Cancel archive').click();
  assert(!calls.some(call => call.method === 'workspace.archive'));
  await button('Archive workspace').click();
  await button('Confirm archive').click();
  await expect(button('Restore workspace')).toBeVisible();
  await expect(row).toHaveCount(0);
  assert.equal(calls.find(call => call.method === 'workspace.archive').reply.result.ok, true);
  await page.reload();
  await button('Show archived workspaces').click();
  await row.click();
  await expect(input('Workspace description')).toHaveValue('Updated description');
  await expect(input('Workspace icon')).toHaveValue('W');
  await button('Restore workspace').click();
  await expect.poll(() => calls.find(call => call.method === 'workspace.unarchive')?.reply?.result?.workspace?.is_archived).toBe(false);
  if (fixture.width === 390) await button('Back to workspaces').click();
  await button('Hide archived workspaces').click();
  await expect(row).toBeVisible();
  assert(requests.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!requests.some(path => /aleph_panel|leptos|trunk/i.test(path)));

  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, fixture.legacy);
    assert.equal(member.status, 204);
    const observed = track(member.page);
    await open(member.page);
    await expect.poll(() => observed.calls.find(call => call.method === 'workspace.list')?.reply?.error?.code).toBeTruthy();
    await expect(member.page.getByRole('button', { name: 'New workspace' })).toBeDisabled();
    await expect(member.page.getByRole('button', { name: `Open workspace ${id}` })).toHaveCount(0);
    assert(!observed.requests.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  } finally {
    await memberContext.close();
  }
  return { route, id, created: true, updated: true, archived: true, restored: true, memberDenied: true, legacyAssets: 0 };
}

async function verifyMcpSettings(page, browser, options) {
  const route = '/settings/mcp/';
  const canonical = `${fixture.origin}/v1/panel/#/settings/mcp`;
  const paths = [];
  const calls = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const { method } = JSON.parse(payload.subarray(4));
      if (method?.startsWith('mcp_config.') || method === 'capabilities.settings.list') calls.push(method);
    });
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(canonical);
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true }).and(page.locator('input, textarea'));
  const id = 'nsh-mcp-fixture';
  const row = button(`Open MCP server ${id}`);
  await button('New MCP server').click();
  await expect(page.getByRole('dialog', { name: 'Create MCP server' })).toBeVisible();
  const serverName = field('Server name');
  await serverName.pressSequentially(id);
  await expect(serverName).toHaveValue(id);
  await expect(serverName).toBeFocused();
  await expect(page.getByRole('dialog', { name: 'Create MCP server' })).toHaveCount(1);
  await field('Command').fill('fixture');
  await field('Arguments').fill('--initial');
  await page.getByRole('checkbox', { name: 'Discover automatically', exact: true }).click();
  await button('Add environment variable').click();
  await field('Environment key 1').fill('FIXTURE_TOKEN');
  await field('Environment value 1').fill('synthetic-fixture-value');
  await button('Save MCP server').click();
  await expect(page.getByRole('dialog', { name: 'Create MCP server' })).toHaveCount(0);
  const usage = page.getByText(/^3 calls(?: ·|$)/);
  await expect(row).toBeVisible();
  await expect(usage).toBeVisible();
  await row.click();
  await expect(page.getByRole('dialog', { name: `Edit ${id}` })).toBeVisible();
  await expect(field('Arguments')).toHaveValue('--initial');
  await expect(field('Environment key 1')).toHaveValue('FIXTURE_TOKEN');
  await expect(field('Environment value 1')).toHaveValue('');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: `Edit ${id}` })).toHaveCount(0);
  await row.click();
  await field('Arguments').fill('--updated');
  await button('Save MCP server').click();
  await expect(button('New MCP server')).toBeEnabled();
  await page.reload();
  await expect(usage).toBeVisible();
  await row.click();
  await expect(field('Arguments')).toHaveValue('--updated');
  await expect(field('Environment key 1')).toHaveValue('FIXTURE_TOKEN');
  await expect(field('Environment value 1')).toHaveValue('');
  await button('Remove MCP server').click();
  await expect(page.getByRole('alertdialog', { name: `Remove ${id}?` })).toBeVisible();
  await button('Cancel removal').click();
  await expect(page.getByRole('dialog', { name: `Edit ${id}` })).toBeVisible();
  assert(!calls.includes('mcp_config.delete'));
  await button('Remove MCP server').click();
  await button('Confirm removal').click();
  await expect(row).toHaveCount(0);
  await page.reload();
  await expect(page.getByText('No MCP servers.', { exact: true })).toBeVisible();
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, fixture.legacy);
    assert.equal(member.status, 204);
    const denials = [];
    member.page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      let listId;
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const request = JSON.parse(payload.subarray(4));
        if (request.method === 'mcp_config.list') listId = request.id;
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const reply = JSON.parse(payload.subarray(4));
        if (listId !== undefined && listId === reply.id && reply.error) denials.push(reply.error);
      });
    });
    await member.page.goto(`${fixture.origin}${route}`);
    await member.page.waitForURL(canonical);
    await expect.poll(() => denials.map(({ code, message }) => [code, message])).toEqual([
      [-32000, 'Not authorized: this method requires operator privileges'],
    ]);
    await expect(member.page.getByRole('button', { name: /^(New MCP server|新增 MCP 服务)$/ })).toBeDisabled();
  } finally {
    await memberContext.close();
  }
  const rpcCounts = Object.fromEntries([...new Set(calls)].map(method => [method, calls.filter(call => call === method).length]));
  for (const action of ['create', 'update', 'delete']) assert.equal(rpcCounts[`mcp_config.${action}`], 1);
  return { route, created: true, updated: true, usageRetained: true, removed: true, memberDenied: true, legacyAssets: 0, rpcCounts };
}

async function verifyAcpSettings(page, browser, options) {
  const route = '/settings/acp/';
  const canonical = fixture.origin + '/v1/panel/#/settings/acp';
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  await page.goto(fixture.origin + route);
  await page.waitForURL(canonical);
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  const id = 'nsh-acp-fixture';
  const row = button('Open ACP harness ' + id);
  await button('New ACP harness').click();
  await field('Harness ID').fill(id);
  await field('Display name').fill('ACP fixture');
  await field('Executable').fill('/usr/bin/true');
  await button('Save ACP harness').click();
  await row.click();
  await expect(field('Display name')).toHaveValue('ACP fixture');
  await button('Test saved harness').click();
  await expect(page.getByText(/Harness 'nsh-acp-fixture' is available/)).toBeVisible();
  await field('Timeout in seconds').fill('43');
  await button('Save ACP harness').click();
  await expect(button('New ACP harness')).toBeEnabled();
  await page.reload();
  await row.click();
  await expect(field('Timeout in seconds')).toHaveValue('43');
  await button('Remove ACP harness').click();
  await button('Cancel removal').click();
  await expect(row).toBeVisible();
  await button('Remove ACP harness').click();
  await button('Confirm removal').click();
  await expect(row).toHaveCount(0);
  await page.reload();
  await expect(button('New ACP harness')).toBeEnabled();
  await expect(row).toHaveCount(0);
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, fixture.legacy);
    assert.equal(member.status, 204);
    const denialCodes = [];
    member.page.on('websocket', socket => {
      const requests = new Set();
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const request = JSON.parse(payload.subarray(4));
        if (request.method === 'config.get' && request.params?.section === 'acp') requests.add(request.id);
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const reply = JSON.parse(payload.subarray(4));
        if (requests.delete(reply.id) && reply.error) denialCodes.push(reply.error.code);
      });
    });
    await member.page.goto(fixture.origin + route);
    await member.page.waitForURL(canonical);
    await expect.poll(() => denialCodes.length).toBe(1);
    await expect(member.page.getByRole('button', { name: 'New ACP harness' })).toHaveCount(0);
  } finally {
    await memberContext.close();
  }
  return { route, created: true, probe: true, updated: true, removed: true, memberDenied: true, legacyAssets: 0 };
}

async function verifyNetworkSettings(page, browser, options) {
  const route = '/settings/network/';
  const calls = [];
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const { id, method, params } = JSON.parse(payload.subarray(4));
      if (method !== 'environments.list' && !method?.startsWith('cluster.')) return;
      const call = { method, params };
      pending.set(id, call);
      calls.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) {
        call.reply = reply;
        pending.delete(reply.id);
      }
    });
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/settings/network`);
  const connection = page.getByText('Gateway connection: connected', { exact: true });
  await expect(connection).toBeVisible();
  await expect(page.getByText(new URL(fixture.origin).host, { exact: true })).toBeVisible();
  const button = name => page.getByRole('button', { name, exact: true });
  const name = "nsh GPU '研发'";
  await expect(page.getByText('No cluster nodes', { exact: true })).toBeVisible();
  const nodeName = page.getByRole('textbox', { name: 'Node name', exact: true });
  const center = page.getByRole('textbox', { name: 'Cluster center address', exact: true });
  await nodeName.fill(name);
  await button('Enroll node').click();
  const offline = page.getByText(`${name} · offline`, { exact: true });
  await expect(offline).toBeVisible();
  await expect(page.getByText('Never connected', { exact: true })).toBeVisible();
  const enroll = calls.find(call => call.method === 'cluster.enroll');
  assert(enroll?.reply?.result?.node_id);
  await expect(center).toHaveValue('');
  await expect(button('Copy join command')).toBeDisabled();
  const workerCenter = 'wss://worker.example.test/cluster';
  await center.fill(workerCenter);
  const copyCommand = button('Copy join command');
  await expect(copyCommand).toBeEnabled();
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: fixture.origin });
  async function clipboardCommand() {
    await copyCommand.click();
    await expect(page.getByText('Copied.', { exact: true })).toBeVisible();
    return page.evaluate(() => navigator.clipboard.readText());
  }
  const posix = await clipboardCommand();
  assert.equal(posix, `aleph-server node --center='${workerCenter}' --name='nsh GPU '\\''研发'\\'''`);
  const args = ['node', `--center=${workerCenter}`, `--name=${name}`];
  const shell = spawnSync('/bin/sh', ['-c', `set -- ${posix.slice('aleph-server '.length)}\nprintf '%s\\n' "$@"`], { encoding: 'utf8' });
  assert.equal(shell.status, 0, shell.stderr);
  assert.deepEqual(shell.stdout.trimEnd().split('\n'), args);
  await button('Command format powershell').click();
  assert.equal(await clipboardCommand(), `aleph-server node --center='${workerCenter}' --name='nsh GPU ''研发'''`);
  await page.reload();
  await expect(offline).toBeVisible();
  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, fixture.legacy);
    assert.equal(member.status, 204);
    const denial = [];
    member.page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      let rosterId;
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const { id, method } = JSON.parse(payload.subarray(4));
        if (method === 'environments.list') rosterId = id;
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const reply = JSON.parse(payload.subarray(4));
        if (rosterId !== undefined && reply.id === rosterId) denial.push(reply);
      });
    });
    await member.page.goto(`${fixture.origin}${route}`);
    await expect.poll(() => denial[0]?.error?.code).toBeTruthy();
    await expect(member.page.getByText(`${name} · offline`, { exact: true })).toHaveCount(0);
    await expect(member.page.getByRole('button', { name: 'Enroll node', exact: true })).toHaveCount(0);
  } finally {
    await memberContext.close();
  }
  await button(`Deregister ${name}`).click();
  await button('Cancel').click();
  assert(!calls.some(call => call.method === 'cluster.deregister'));
  await button(`Deregister ${name}`).click();
  await button('Confirm deregistration').click();
  await expect(page.getByText('No cluster nodes', { exact: true })).toBeVisible();
  const removal = calls.find(call => call.method === 'cluster.deregister');
  assert.equal(removal?.params.node, enroll.reply.result.node_id);
  assert.equal(removal?.reply?.result?.node_id, enroll.reply.result.node_id);
  assert.equal(removal.reply.result.device_removed, true);
  await page.reload();
  await expect(page.getByText('No cluster nodes', { exact: true })).toBeVisible();
  assert(calls.length >= 6 && calls.every(call => call.reply?.result));
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { route, connection: true, nodeLifecycle: true, memberDenied: true, width: fixture.width, legacyAssets: 0 };
}

async function verifyGeneralSettings(page) {
  const replies = [];
  const methods = new Set(['general_config.get', 'general_config.update', 'config.reload']);
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const calls = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const request = JSON.parse(payload.subarray(4));
      if (methods.has(request.method)) calls.set(request.id, request.method);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const response = JSON.parse(payload.subarray(4));
      if (calls.has(response.id)) replies.push({ method: calls.get(response.id), response });
    });
  });
  const results = method => replies.filter(reply => reply.method === method && reply.response.result !== undefined);
  await page.goto(`${fixture.origin}/settings/general/`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/settings/general`);
  const button = name => page.getByRole('button', { name, exact: true });
  await expect(button('English')).toBeDisabled();
  await button('Chinese').click();
  await page.getByText('语言已保存', { exact: true }).waitFor();
  await expect(button('简体中文')).toBeDisabled();
  await button('重载配置').click();
  await expect.poll(() => results('config.reload').length).toBe(1);
  const reload = results('config.reload')[0].response.result;
  if (reload.ok) {
    await expect(page.getByText('配置已重载', { exact: true })).toBeVisible();
  } else {
    await expect(page.getByText(`重载失败的子系统 ${reload.failed.map(row => row.subsystem).join(', ')}`, { exact: true })).toBeVisible();
  }
  await page.reload();
  await expect(button('简体中文')).toBeDisabled();
  assert.equal(results('general_config.update').length, 1);
  assert.equal(results('general_config.get').at(-1).response.result.language, 'zh');
  assert(replies.every(({ response }) => !response.error));
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { savedLocale: 'zh', reload, visibleAfterRefresh: true, legacyAssets: 0 };
}

async function verifySearchSettings(page) {
  const legacyAssets = [];
  page.on('request', request => {
    if (/aleph_panel(?:_bg)?\.(js|wasm)/.test(new URL(request.url()).pathname)) legacyAssets.push(request.url());
  });
  await page.goto(new URL('/settings/search/', page.url()).href);
  await page.waitForURL(url => url.pathname === '/v1/panel/' && url.hash === '#/settings/search');
  const button = name => page.getByRole('button', { name, exact: true });
  await expect(page.getByText('Search providers', { exact: true })).toBeVisible();
  await expect(page.getByText('URL Fetch providers', { exact: true })).toBeVisible();
  const timeout = page.getByRole('textbox', { name: 'Search timeout (seconds)' });
  await expect(timeout).not.toHaveValue('');
  await timeout.fill('23');
  await button('Save search configuration').click();
  await expect(page.getByText(/Search configuration saved/)).toBeVisible();
  await button('Add Crawl4AI').click();
  await page.getByRole('textbox', { name: 'Fetch base URL' }).fill('http://127.0.0.1:65534');
  await button('Save Fetch provider').click();
  await expect(page.getByText('Fetch provider saved.', { exact: true })).toBeVisible();
  await page.reload();
  await expect(timeout).toHaveValue('23');
  await button('Edit Fetch provider crawl4ai').click();
  await expect(page.getByRole('textbox', { name: 'Fetch base URL' })).toHaveValue('http://127.0.0.1:65534');
  assert.deepEqual(legacyAssets, []);
  return { searchTimeout: 23, fetchProvider: 'crawl4ai', visibleAfterRefresh: true, legacyAssets: 0 };
}

async function verifyRerankingSettings(page, endpoint) {
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  await page.goto(new URL('/settings/reranking-providers/', page.url()).href);
  await page.waitForURL(url => url.pathname === '/v1/panel/' && url.hash === '#/settings/reranking-providers');
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByRole('textbox', { name, exact: true });
  await button('Custom').click();
  await field('Reranking endpoint').fill(endpoint);
  await field('Reranking models').fill('fixture-ranker');
  await field('Reranking timeout').fill('1234');
  await button('Test reranking connection').click();
  await expect(page.getByText('Reranking connection test succeeded. Save and retest to verify the stored configuration.', { exact: true })).toBeVisible();
  await button('Save reranking settings').click();
  await expect(page.getByText('Reranking settings saved.', { exact: true })).toBeVisible();
  await button('Test reranking connection').click();
  await expect(page.getByText('Reranking connection verified.', { exact: true })).toBeVisible();
  await page.reload();
  await expect(page.getByText('Verified', { exact: true })).toBeVisible();
  await expect(field('Reranking endpoint')).toHaveValue(endpoint);
  await expect(field('Reranking models')).toHaveValue('fixture-ranker');
  await expect(field('Reranking timeout')).toHaveValue('1234');
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { provider: 'vllm', timeout: 1234, verified: true, visibleAfterRefresh: true, legacyAssets: 0 };
}

async function verifyGenerationSettings(page, endpoint) {
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  await page.goto(new URL('/settings/generation-providers/', page.url()).href);
  await page.waitForURL(url => url.pathname === '/v1/panel/' && url.hash === '#/settings/generation-providers');
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByRole('textbox', { name, exact: true });
  const key = page.getByLabel('Generation API key', { exact: true }).and(page.locator('input'));
  const backToDirectory = async () => {
    const back = button('Back to generation providers');
    if (await back.isVisible()) await back.click();
  };
  await button('Generated media settings').click();
  await field('Generation background threshold').fill('73');
  await button('Save generated media settings').click();
  await expect(page.getByText('Generated media settings saved.', { exact: true })).toBeVisible();
  await backToDirectory();
  await button('Add custom generation provider').click();
  await field('Generation provider name').fill('retirement-generation');
  await field('Generation provider type').fill('openai');
  await field('Generation API base URL').fill(endpoint);
  await field('Generation models').fill('fixture-image');
  await page.getByRole('checkbox', { name: 'Automatic generation timeout', exact: true }).click();
  await field('Generation timeout').fill('15');
  await key.fill('fixture-generation-key');
  await button('Save generation provider').click();
  await expect(page.getByText('Generation provider saved.', { exact: true })).toBeVisible();
  await page.reload();
  await button('Generated media settings').click();
  await expect(field('Generation background threshold')).toHaveValue('73');
  await backToDirectory();
  await button('retirement-generation').click();
  await expect(field('Generation models')).toHaveValue('fixture-image');
  await expect(key).toHaveValue('');
  await button('Test generation connection').click();
  await expect(page.getByText('Verified', { exact: true })).toBeVisible();
  await button('Remove generation provider').click();
  await button('Cancel removal').click();
  await expect(field('Generation provider name')).toHaveValue('retirement-generation');
  await button('Remove generation provider').click();
  await button('Confirm generation provider removal').click();
  await expect(page.getByText('Generation provider removed.', { exact: true })).toBeVisible();
  await page.reload();
  await expect(button('Add custom generation provider')).toBeEnabled();
  await expect(button('retirement-generation')).toHaveCount(0);
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { backgroundThreshold: 73, credentialsVerified: true, persistedThenRemoved: true, legacyAssets: 0 };
}

async function verifyPolicies(page, browser, options) {
  const route = '/settings/policies/';
  const canonical = `${fixture.origin}/v1/panel/#/settings/policies`;
  const legacy = [];
  page.on('request', request => {
    const pathname = new URL(request.url()).pathname;
    if (/aleph_panel|leptos|trunk/i.test(pathname)) legacy.push(pathname);
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(canonical);
  const button = name => page.getByRole('button', { name, exact: true });
  await button('Tier full').click();
  await expect(button('Confirm Full tier')).toBeVisible();
  await button('Cancel tier change').click();
  await expect(button('Confirm Full tier')).toHaveCount(0);
  await button('Mode chat').click();
  await expect(page.getByText('Usage mode: chat', { exact: true })).toBeVisible();
  await button('Default ask').click();
  await button('Save tool permissions').click();
  await expect(page.getByText('Policies saved.', { exact: true })).toBeVisible();
  await page.reload();
  await expect(page.getByText('Default tool permission: ask', { exact: true })).toBeVisible();
  await expect(page.getByText('Usage mode: chat', { exact: true })).toBeVisible();
  assert.deepEqual(legacy, []);
  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, fixture.legacy);
    assert.equal(member.status, 204);
    await member.page.goto(`${fixture.origin}${route}`);
    await member.page.waitForURL(canonical);
    await expect(member.page.getByText('Only administrators can change policies.', { exact: true })).toBeVisible();
    await expect(member.page.getByRole('button', { name: 'Save tool permissions' })).toHaveCount(0);
  } finally {
    await memberContext.close();
  }
  return { route, defaultPermission: 'ask', mode: 'chat', fullCancelled: true, memberReadOnly: true, legacyAssets: 0 };
}

async function verifyChannels(page, browser, options) {
  const route = '/settings/channels/webhook/';
  const canonical = `${fixture.origin}/v1/panel/#/settings/channels/webhook`;
  const failures = [];
  const legacyAssets = [];
  page.on('pageerror', error => failures.push(String(error)));
  page.on('request', request => {
    if (/aleph_panel(?:_bg)?\.(?:wasm|js)|panel_loader\.js/.test(request.url())) legacyAssets.push(request.url());
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(canonical);
  await expect(page.getByRole('heading', {name: 'Webhook', exact: true})).toBeVisible();
  await page.getByRole('button', { name: 'Add instance', exact: true }).click();
  await page.locator('input[aria-label="Channel ID"]').fill('nsh-webhook-fixture');
  await page.getByRole('button', { name: 'Create channel', exact: true }).click();
  const instance = page.getByRole('button', { name: /^nsh-webhook-fixture · / });
  await expect(instance).toBeVisible();
  const secret = page.locator('input[aria-label="Secret"]');
  await expect(secret).toHaveAttribute('type', 'password');
  await secret.fill('isolated-nsh-secret');
  const callback = page.locator('input[aria-label="Callback URL"]');
  await callback.fill('https://example.invalid/nsh-channel');
  await page.getByText('Save channel settings', {exact: true}).click();
  await expect(page.getByText('Channel change read back from Core.')).toBeVisible();
  await expect(secret).toHaveValue('');
  await page.reload();
  await expect(callback).toHaveValue('https://example.invalid/nsh-channel');
  await expect(secret).toHaveValue('');
  await expect(page.getByText('Credential stored. Leave blank to keep it.', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Pairing', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Delete channel', exact: true }).click();
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(instance).toBeVisible();
  await page.getByRole('button', { name: 'Delete channel', exact: true }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(instance).toHaveCount(0);
  assert.deepEqual(failures, []);
  assert.deepEqual(legacyAssets, []);
  return { route, created: true, updated: true, deleted: true, credentialReadback: true, pairingRoster: true, legacyAssets: legacyAssets.length };
}

async function verifyDiscord(page) {
  const route = '/settings/channels/discord/';
  const legacyAssets = [];
  page.on('request', request => {
    if (/aleph_panel(?:_bg)?\.(?:wasm|js)|panel_loader\.js/.test(request.url())) legacyAssets.push(request.url());
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/settings/channels/discord`);
  await page.getByRole('button', { name: 'Add instance', exact: true }).click();
  const id = 'nsh-discord-fixture';
  await page.locator('input[aria-label="Channel ID"]').fill(id);
  await page.getByRole('button', { name: 'Create channel', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Discord bot', exact: true })).toBeVisible();
  const token = page.locator('input[aria-label="Bot Token"]');
  await token.fill('short-fixture-token');
  await page.getByRole('button', { name: 'Validate Discord bot', exact: true }).click();
  await expect(page.getByText(/Token too short/)).toBeVisible();
  await page.getByRole('button', { name: 'Load Discord servers', exact: true }).click();
  await expect(page.getByText(/Channel 'nsh-discord-fixture' not found in registry|Discord channel 'nsh-discord-fixture' is not connected/)).toBeVisible();
  await page.getByRole('button', { name: 'Delete channel', exact: true }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(page.getByRole('button', { name: /^nsh-discord-fixture · / })).toHaveCount(0);
  assert.deepEqual(legacyAssets, []);
  return { route, invalidTokenRefused: true, unconfiguredChannelRefused: true, legacyAssets: 0 };
}

async function verifySecurity(page, browser, options) {
  const route = '/settings/security/';
  const canonical = `${fixture.origin}/v1/panel/#/settings/security`;
  const assets = [];
  const mintedTickets = [];
  page.on('request', request => assets.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Set();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const call = JSON.parse(payload.subarray(4));
      if (call.method === 'gateway.ticket.create') pending.add(call.id);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      if (pending.delete(reply.id) && typeof reply.result?.ticket === 'string') {
        mintedTickets.push(reply.result.ticket);
      }
    });
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(canonical);
  const button = name => page.getByRole('button', { name, exact: true });
  const redirects = page.getByRole('textbox', { name: 'Maximum redirects', exact: true });
  await redirects.fill('256');
  await button('Save security settings').click();
  await expect(page.getByText('Maximum redirects must be a whole number from 0 to 255.')).toBeVisible();
  await redirects.fill('6');
  await button('Save security settings').click();
  await expect(page.getByText(/^Security settings saved\./)).toBeVisible();
  await page.reload();
  await expect(redirects).toHaveValue('6');
  await button('Rotate Gateway token').click();
  await expect(button('Confirm credential change')).toBeVisible();
  await button('Cancel credential change').click();
  await expect(button('Confirm credential change')).toHaveCount(0);
  await page.getByRole('textbox', { name: 'Pairing user ID', exact: true }).fill('u-legacy-bookmark-fixture');
  await button('Create pairing ticket').click();
  await expect.poll(() => mintedTickets.length).toBe(1);
  const [ticket] = mintedTickets;
  assert(/^[\da-f-]{36}$/i.test(ticket.slice('aleph-bt-'.length)) && ticket.startsWith('aleph-bt-'),
    'Core returned an unexpected pairing ticket format');
  const code = page.getByText(ticket, { exact: true });
  await expect(code).toBeVisible();
  const memberContext = await browser.newContext(options);
  try {
    const member = await openBookmark(memberContext, ticket);
    assert.equal(member.status, 204);
    await member.page.goto(`${fixture.origin}${route}`);
    await member.page.waitForURL(canonical);
    await expect(member.page.getByRole('button', { name: 'Refresh security settings' })).toBeEnabled();
    await expect(member.page.getByRole('button', { name: 'Save security settings' })).toHaveCount(0);
    await expect(member.page.getByRole('button', { name: 'Create pairing ticket' })).toHaveCount(0);
  } finally {
    await memberContext.close();
  }
  await button('Hide pairing ticket').click();
  await expect(code).toHaveCount(0);
  assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!assets.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { route, redirects: 6, rotationCancelled: true, boundInviteRedeemed: true, memberReadOnly: true, legacyAssets: 0 };
}

async function verifyPhoneAlerts(page) {
  const legacy = [];
  const pending = [];
  let polls = 0;
  page.on('request', request => {
    const pathname = new URL(request.url()).pathname;
    if (/aleph_panel|leptos|trunk/i.test(pathname)) legacy.push(pathname);
  });
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const requests = new Set();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const request = JSON.parse(payload.subarray(4));
      if (request.method === 'telecom.approval.pending') {
        requests.add(request.id);
        polls += 1;
      }
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      if (requests.delete(reply.id)) pending.push(reply.result?.pending);
    });
  });
  const empty = page.getByText('No active system alerts.', { exact: true });
  const compact = fixture.width === 390;
  if (compact) {
    await page.goto(`${fixture.origin}/more`);
    await page.waitForURL(`${fixture.origin}/v1/panel/#/more`);
    await page.getByRole('button', { name: 'More: Alerts' }).click();
    await empty.waitFor();
    await page.goBack();
    await page.getByRole('button', { name: 'More: Alerts' }).waitFor();
    await page.goForward();
    await empty.waitFor();
  }
  await page.goto(`${fixture.origin}/more/alerts/`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/more/alerts`);
  await empty.waitFor();
  const priorResponses = pending.length;
  await page.reload();
  await empty.waitFor();
  await expect.poll(() => pending.length).toBeGreaterThan(priorResponses);
  await page.getByRole('button', { name: 'Close alerts' }).click();
  await empty.waitFor({ state: 'hidden' });
  const lastPoll = polls;
  await new Promise(resolve => setTimeout(resolve, 2300));
  assert(pending.every(rows => Array.isArray(rows) && rows.length === 0));
  assert.equal(polls, lastPoll, 'approval polling stopped when Alerts closed');
  assert.deepEqual(legacy, []);
  return { compactHistory: compact, emptyAlerts: true, pendingPolls: lastPoll, pollStopped: true, legacyAssets: 0 };
}

(async () => {
  const browser = await chromium.launch({
    channel: 'chrome', args: [`--ignore-certificate-errors-spki-list=${fixture.spki}`],
  });
  try {
    const gatewaySettings = fixture.networkSettings || fixture.workspaceSettings;
    const options = {
      viewport: { width: fixture.width, height: 850 },
      ...(gatewaySettings || fixture.rerankingUrl || fixture.generationUrl || fixture.channels || fixture.discord || fixture.browserSettings
        ? { locale: 'en-US' } : {}),
    };
    const paired = await browser.newContext(options);
    const first = await openBookmark(paired, fixture.operator);
    assert.equal(first.status, 204);
    if (!gatewaySettings) await first.page.getByPlaceholder('Message Aleph').waitFor();
    const active = await cookie(paired);
    assert.deepEqual(
      [active?.secure, active?.httpOnly, active?.sameSite, active?.path],
      [true, true, 'Strict', '/'],
    );
    if (!gatewaySettings) {
      await first.page.reload();
      await first.page.getByPlaceholder('Message Aleph').waitFor();
    }
    if (fixture.dashboardBookmarks) {
      const dashboard = await verifyDashboardBookmarks(first.page);
      fs.writeFileSync(path.join(fixture.out, 'report.json'), JSON.stringify({
        width: fixture.width, transport: fixture.transport, dashboard,
      }, null, 2));
      return;
    }
    if (fixture.primaryBookmark || fixture.phoneAlerts || fixture.generalSettings || fixture.networkSettings || fixture.browserSettings || fixture.workspaceSettings || fixture.mcpSettings || fixture.acpSettings || fixture.searchSettings || fixture.rerankingUrl || fixture.generationUrl || fixture.policies || fixture.security || fixture.channels || fixture.discord || fixture.bookmarkInventory) {
      try {
        let report;
        if (fixture.bookmarkInventory) report = { inventory: await verifyBookmarkInventory(paired) };
        else if (fixture.primaryBookmark) report = { bookmark: await verifyPrimaryBookmark(first.page, fixture.primaryBookmark) };
        else if (fixture.phoneAlerts) report = { alerts: await verifyPhoneAlerts(first.page) };
        else if (fixture.networkSettings) report = { network: await verifyNetworkSettings(first.page, browser, options) };
        else if (fixture.browserSettings) {
          report = { browser: await verifyBrowserSettings(first.page) };
          report.browser.memberAuthorization = await verifyBrowserMember(browser, options);
        }
        else if (fixture.workspaceSettings) report = { workspaces: await verifyWorkspaceSettings(first.page, browser, options) };
        else if (fixture.mcpSettings) report = { mcp: await verifyMcpSettings(first.page, browser, options) };
        else if (fixture.acpSettings) report = { acp: await verifyAcpSettings(first.page, browser, options) };
        else if (fixture.searchSettings) report = { search: await verifySearchSettings(first.page) };
        else if (fixture.rerankingUrl) report = { reranking: await verifyRerankingSettings(first.page, fixture.rerankingUrl) };
        else if (fixture.generationUrl) report = { generation: await verifyGenerationSettings(first.page, fixture.generationUrl) };
        else if (fixture.policies) report = { policies: await verifyPolicies(first.page, browser, options) };
        else if (fixture.security) report = { security: await verifySecurity(first.page, browser, options) };
        else if (fixture.channels) report = { channels: await verifyChannels(first.page, browser, options) };
        else if (fixture.discord) report = { discord: await verifyDiscord(first.page) };
        else report = { general: await verifyGeneralSettings(first.page) };
        fs.writeFileSync(path.join(fixture.out, 'report.json'), JSON.stringify({
          width: fixture.width, transport: fixture.transport, ...report,
        }, null, 2));
      } catch (error) {
        console.error(`Bookmark URL: ${first.page.url()}`);
        console.error(`Visible Panel: ${(await first.page.locator('body').innerText()).slice(0, 2000)}`);
        throw error;
      }
      return;
    }
    const conflict = await openBookmark(paired, fixture.legacy);
    assert.equal(conflict.status, 409);
    assert.equal((await cookie(paired)).value, active.value);
    await conflict.page.getByPlaceholder('Message Aleph').waitFor();
    const separate = await browser.newContext(options);
    const consumed = await openBookmark(separate, fixture.legacy);
    assert.equal(consumed.status, 204);
    assert.notEqual((await cookie(separate)).value, active.value);
    const cleared = await browser.newContext(options);
    const replay = await openBookmark(cleared, fixture.legacy);
    assert.equal(replay.status, 401);
    await replay.page.getByText('Pair this browser with Aleph', { exact: true }).waitFor();
    for (const result of [first, conflict, consumed, replay]) {
      assert(!result.assets.some((asset) => /aleph_panel|leptos|trunk/i.test(asset)));
      assert(!result.referrers.some((referrer) => referrer.includes('bt=')));
    }
    fs.writeFileSync(path.join(fixture.out, 'report.json'), JSON.stringify({
      width: fixture.width, transport: fixture.transport, migration: first.status,
      sameCookieOnConflict: conflict.status, conflictTicketReusable: consumed.status,
      replay: replay.status, leakyReferrers: 0, legacyAssetRequests: 0, chatVisibleAfterReload: true,
    }, null, 2));
  } finally {
    await browser.close();
  }
})().catch((error) => {
  console.error(String(error).replaceAll(fixture.operator, '[fixture ticket]').replaceAll(fixture.legacy, '[fixture ticket]'));
  process.exitCode = 1;
});
