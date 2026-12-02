const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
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
  const exchange = page.waitForResponse(isExchange);
  const url = new URL('/?panel=legacy#/chat', fixture.origin);
  url.searchParams.set('bt', ticket);
  try {
    await page.goto(url.href);
  } catch (error) {
    if (!String(error).includes('net::ERR_ABORTED')) throw error;
  }
  const response = await exchange;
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
  const calls = [];
  const paths = [];
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const { id, method, params } = JSON.parse(payload.subarray(4));
      if (!method?.startsWith('browser_config.') && method !== 'runtimes.list') return;
      const call = { method, params };
      pending.set(id, call);
      calls.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) { call.reply = reply; pending.delete(reply.id); }
    });
  });
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/settings/browser`);
  const button = name => page.getByRole('button', { name, exact: true });
  const timeout = page.getByRole('textbox', { name: 'Navigation timeout', exact: true });
  await button('Load browser settings').click();
  await expect(timeout).toBeVisible();
  await expect.poll(() => calls.some(call => call.method === 'runtimes.list' && call.reply?.result)).toBe(true);
  const before = calls.find(call => call.method === 'browser_config.get').reply.result;
  await timeout.fill('0');
  await button('Save browser settings').click();
  await expect(page.getByText('Enter positive timeouts in whole seconds.', { exact: true })).toBeVisible();
  assert(!calls.some(call => call.method === 'browser_config.update'));
  await timeout.fill('43');
  await button('Save browser settings').click();
  await expect(page.getByText(/Browser settings saved\./)).toBeVisible();
  const update = calls.find(call => call.method === 'browser_config.update');
  assert.equal(update?.reply?.result?.reload_impact?.kind, 'restart');
  assert.equal(update.params.nav_timeout_secs, 43);
  for (const name of ['block_private', 'block_secrets_in_url', 'block_secrets_in_input', 'redact_secrets_in_content']) {
    assert.equal(update.params[name], before[name]);
  }
  await page.reload();
  await button('Load browser settings').click();
  await expect(timeout).toHaveValue('43');
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { route, navigationTimeout: 43, runtimeRead: true, reloadImpact: 'restart', policyPreserved: true, legacyAssets: 0 };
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
  await expect(row).toBeVisible();
  await expect(input('Workspace name')).toHaveValue('NSH workspace');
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
  await expect(row).toHaveCount(0);
  assert.equal(calls.find(call => call.method === 'workspace.archive').reply.result.ok, true);
  await page.reload();
  await button('Show archived workspaces').click();
  await row.click();
  await expect(input('Workspace description')).toHaveValue('Updated description');
  await expect(input('Workspace icon')).toHaveValue('W');
  await button('Restore workspace').click();
  await expect.poll(() => calls.find(call => call.method === 'workspace.unarchive')?.reply?.result?.workspace?.is_archived).toBe(false);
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
  page.on('request', request => paths.push(new URL(request.url()).pathname));
  await page.goto(`${fixture.origin}${route}`);
  await page.waitForURL(canonical);
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  const id = 'nsh-mcp-fixture';
  const row = button(`Open MCP server ${id}`);
  await button('New MCP server').click();
  await field('Server name').fill(id);
  await field('Command').fill('/usr/bin/true');
  await field('Arguments').fill('--initial');
  await button('Start automatically').click();
  await button('Add environment variable').click();
  await field('Environment key 1').fill('FIXTURE_TOKEN');
  await field('Environment value 1').fill('synthetic-fixture-value');
  await button('Save MCP server').click();
  await expect(row).toBeVisible();
  await row.click();
  await expect(field('Arguments')).toHaveValue('--initial');
  await expect(field('Environment key 1')).toHaveValue('FIXTURE_TOKEN');
  await expect(field('Environment value 1')).toHaveValue('');
  await field('Arguments').fill('--updated');
  await button('Save MCP server').click();
  await expect(button('New MCP server')).toBeEnabled();
  await page.reload();
  await row.click();
  await expect(field('Arguments')).toHaveValue('--updated');
  await expect(field('Environment key 1')).toHaveValue('FIXTURE_TOKEN');
  await expect(field('Environment value 1')).toHaveValue('');
  await button('Remove MCP server').click();
  await button('Cancel removal').click();
  await expect(row).toBeVisible();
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
    const denialCodes = [];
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
        if (listId !== undefined && listId === reply.id && reply.error) denialCodes.push(reply.error.code);
      });
    });
    await member.page.goto(`${fixture.origin}${route}`);
    await member.page.waitForURL(canonical);
    await expect.poll(() => denialCodes.length).toBe(1);
    await expect(member.page.getByRole('button', { name: 'New MCP server' })).toBeDisabled();
  } finally {
    await memberContext.close();
  }
  return { route, created: true, updated: true, removed: true, memberDenied: true, legacyAssets: 0 };
}

async function verifyNetworkSettings(page) {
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
  const name = 'nsh-network-node';
  if (fixture.width === 390) {
    await expect(button('Load nodes')).toHaveCount(0);
    await page.reload();
    await expect(connection).toBeVisible();
    assert.deepEqual(calls, []);
  } else {
    await button('Load nodes').click();
    await expect(page.getByText('No cluster nodes', { exact: true })).toBeVisible();
    const nodeName = page.getByRole('textbox', { name: 'Node name', exact: true });
    await nodeName.fill(name);
    await button('Enroll node').click();
    const offline = page.getByText(`${name} · offline`, { exact: true });
    await expect(offline).toBeVisible();
    const enroll = calls.find(call => call.method === 'cluster.enroll');
    assert(enroll?.reply?.result?.node_id);
    await page.reload();
    await button('Load nodes').click();
    await expect(offline).toBeVisible();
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
    await button('Load nodes').click();
    await expect(page.getByText('No cluster nodes', { exact: true })).toBeVisible();
    assert(calls.length >= 6 && calls.every(call => call.reply?.result));
  }
  assert(paths.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
  assert(!paths.some(path => /aleph_panel|leptos|trunk/i.test(path)));
  return { route, connection: true, nodeLifecycle: fixture.width === 1100, legacyAssets: 0 };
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
    const options = { viewport: { width: fixture.width, height: 850 } };
    const paired = await browser.newContext(options);
    const first = await openBookmark(paired, fixture.operator);
    assert.equal(first.status, 204);
    await first.page.getByPlaceholder('Message Aleph').waitFor();
    const active = await cookie(paired);
    assert.deepEqual(
      [active?.secure, active?.httpOnly, active?.sameSite, active?.path],
      [true, true, 'Strict', '/'],
    );
    await first.page.reload();
    await first.page.getByPlaceholder('Message Aleph').waitFor();
    if (fixture.dashboardBookmarks) {
      const dashboard = await verifyDashboardBookmarks(first.page);
      fs.writeFileSync(path.join(fixture.out, 'report.json'), JSON.stringify({
        width: fixture.width, transport: fixture.transport, dashboard,
      }, null, 2));
      return;
    }
    if (fixture.primaryBookmark || fixture.phoneAlerts || fixture.generalSettings || fixture.networkSettings || fixture.browserSettings || fixture.workspaceSettings || fixture.mcpSettings) {
      try {
        let report;
        if (fixture.primaryBookmark) report = { bookmark: await verifyPrimaryBookmark(first.page, fixture.primaryBookmark) };
        else if (fixture.generalSettings) report = { general: await verifyGeneralSettings(first.page) };
        else if (fixture.networkSettings) report = { network: await verifyNetworkSettings(first.page) };
        else if (fixture.browserSettings) report = { browser: await verifyBrowserSettings(first.page) };
        else if (fixture.workspaceSettings) report = { workspaces: await verifyWorkspaceSettings(first.page, browser, options) };
        else if (fixture.mcpSettings) report = { mcp: await verifyMcpSettings(first.page, browser, options) };
        else report = { alerts: await verifyPhoneAlerts(first.page) };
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
