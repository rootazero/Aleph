import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { chromium } from 'playwright';
import { createPanelGatewayFixture, terminalPatch } from './fixtures/panel-gateway.mjs';

const panel = resolve(fileURLToPath(new URL('..', import.meta.url)));
const staged = resolve(panel, process.env.PANEL_OUTPUT_ROOT ?? '');
if (!process.env.PANEL_OUTPUT_ROOT) throw Error('PANEL_OUTPUT_ROOT must name the newly built isolated output');
const build = JSON.parse(await readFile(resolve(staged, 'build.json'), 'utf8'));
const terminalAssets = [
  `/tabs/terminal/${build.build_id}/terminal.js`,
  `/tabs/terminal/${build.build_id}/terminal_bg.wasm`,
];
const summarizeRpc = (requests) => requests.map((request) => ({
  method: request.method,
  parameter_keys: request.params && typeof request.params === 'object' ? Object.keys(request.params).sort() : [],
}));
const browser = await chromium.launch({ headless: true });

function holdExplicitSpawn() {
  const NativeWebSocket = globalThis.WebSocket;
  let armed = false;
  let held = null;
  globalThis.WebSocket = class extends NativeWebSocket {
    send(data) {
      if (armed && new URL(this.url).pathname === '/ws' && typeof data === 'string' &&
          JSON.parse(data).method === 'pty.spawn') {
        armed = false;
        held = () => super.send(data);
        return;
      }
      super.send(data);
    }
  };
  globalThis.__terminalFixture = {
    arm() { armed = true; },
    held() { return held !== null; },
    release() {
      if (!held) return false;
      const send = held;
      held = null;
      send();
      return true;
    },
  };
}

async function waitFor(predicate) {
  const deadline = Date.now() + 5_000;
  while (!predicate()) {
    assert.ok(Date.now() < deadline, 'timed out waiting for Gateway RPC');
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

function assertTerminalCoverageOnce(requests, phase) {
  for (const topic of ['pty.screen', 'pty.exit']) {
    const subscribes = requests.filter((request) => request.method === 'events.subscribe' && request.params?.topics?.includes(topic));
    assert.equal(subscribes.length, 1, `${phase}: exactly one confirmed upstream subscription for ${topic}`);
    assert.equal(requests.some((request) => request.method === 'events.unsubscribe' && request.params?.topics?.includes(topic)), false, `${phase}: stale disposal must not release current ${topic} coverage`);
  }
}

async function checkPositiveRoutes(origin) {
  const routes = ['/', '/panel/', '/terminal', '/panel/terminal'];
  for (const route of routes) {
    const response = await fetch(`${origin}${route}`);
    assert.equal(response.status, 200, `staged HTML route must be positive: ${route}`);
    const html = await response.text();
    assert.doesNotMatch(html, /<base\b/i, `route must not introduce a base element: ${route}`);
    const host = html.match(/<script\b[^>]*type="module"[^>]*>\s*import init from "([^"]+)"/)?.[1];
    const css = html.match(/<link\b[^>]*rel="stylesheet"[^>]*href="([^"]*tailwind\.css)"/)?.[1];
    const loader = html.match(/<script id="panel-loader-bridge">([\s\S]*?)<\/script>/)?.[1];
    assert.equal(host, '/aleph_panel.js', `route must retain the root host module: ${route}`);
    assert.equal(css, '/tailwind.css', `route must retain the root stylesheet: ${route}`);
    assert.ok(loader, `route must retain the loader bridge: ${route}`);
    const location = new URL(route, origin);
    assert.equal(new URL(host, location).href, `${origin}/aleph_panel.js`);
    assert.equal(new URL(css, location).href, `${origin}/tailwind.css`);
    assert.equal(runInNewContext(`${loader}\npanelLoaderUrl`, { URL, location }), `${origin}/panel_loader.js`, `loader must resolve at root from ${route}`);
  }
  return routes;
}

async function runHost(publicBase) {
  const gateway = await createPanelGatewayFixture(staged);
  const positiveRoutes = await checkPositiveRoutes(gateway.origin);
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  await page.route((url) => url.origin !== gateway.origin, (route) => route.abort('blockedbyclient'));
  const pageErrors = [];
  const browserLogs = [];
  const failedRequests = [];
  page.addInitScript(() => {
    const Canvas = globalThis.CanvasRenderingContext2D;
    if (!Canvas) return;
    const fillText = Canvas.prototype.fillText;
    globalThis.__fillTexts = [];
    Canvas.prototype.fillText = function (text, ...args) {
      globalThis.__fillTexts.push(String(text));
      return fillText.call(this, text, ...args);
    };
  });
  page.on('pageerror', (error) => pageErrors.push(error.name || 'Error'));
  page.on('console', (message) => browserLogs.push(message.type()));
  page.on('requestfailed', (request) => {
    const url = new URL(request.url());
    if (url.origin === gateway.origin) failedRequests.push({
      origin: url.origin, path: url.pathname, error: request.failure()?.errorText ?? 'unknown',
    });
  });

  try {
    const startupAssetStart = gateway.state.httpPaths.length;
    const startupResponse = await page.goto(`${gateway.origin}${publicBase}`, { waitUntil: 'networkidle' });
    assert.equal(startupResponse?.status(), 200, 'production host root route must return the staged HTML');
    assert.equal(gateway.state.httpPaths.slice(startupAssetStart).some((path) => path.includes('/tabs/terminal/')), false, 'Chat startup must not request Terminal assets');

    const terminalRpcStart = gateway.state.rpc.length;
    const response = await page.goto(`${gateway.origin}${publicBase}terminal`, { waitUntil: 'networkidle' });
    assert.equal(response?.status(), 200, 'production host route must return the staged HTML');
    await page.waitForSelector('[data-panel-shell="terminal"]', { timeout: 20_000 });
    await page.waitForSelector('[data-panel-sidebar-root]', { timeout: 20_000 });
    await page.waitForSelector('[data-panel-content-root]', { timeout: 20_000 });
    await page.getByRole('button', { name: /终端试验|terminal/i }).first().click();
    await page.waitForSelector('[data-terminal-view]', { timeout: 20_000 });
    await page.waitForSelector('canvas', { timeout: 20_000 });

    assert.deepEqual(failedRequests, [], `production host had failed requests (${publicBase})`);
    assert.deepEqual(pageErrors, [], `production host reported ${pageErrors.length} page errors (${publicBase})`);
    const activeSockets = gateway.state.sockets.filter((socket) => socket.readyState === 1);
    assert.equal(activeSockets.length, 1, 'production host must own one active Gateway WebSocket');
    const activeSocket = activeSockets[0];
    const topics = gateway.state.subscriptions.get(activeSocket);
    assert.ok(topics?.has('pty.screen'), 'production host must subscribe to pty.screen');
    assert.ok(topics?.has('pty.exit'), 'production host must subscribe to pty.exit');
    const attach = gateway.state.rpc.find((request) => request.method === 'pty.attach');
    assert.equal(attach?.params?.session_id, 'production-fixture-session');
    const resize = gateway.state.rpc.find((request) => request.method === 'pty.resize');
    assert.equal(resize?.params?.session_id, 'production-fixture-session');
    assert.ok(Number.isInteger(resize?.params?.rows) && resize.params.rows > 0);
    assert.ok(Number.isInteger(resize?.params?.cols) && resize.params.cols > 0);
    assert.ok(gateway.state.httpPaths.includes('/aleph_panel.js'), 'host WASM must load from staged candidate');
    assert.ok(gateway.state.httpPaths.some((path) => path.endsWith('/panel_loader.js')), 'production host must load panel_loader.js');
    for (const asset of terminalAssets) assert.ok(gateway.state.httpPaths.includes(asset), `host must request current-build asset ${asset}`);
    assert.ok(gateway.state.rpc.some((request) => request.method === 'connect'), 'production host must complete Gateway handshake');
    assert.ok(gateway.state.rpc.some((request) => request.method === 'events.subscribe'), 'production host must use Gateway topic subscriptions');
    assert.ok(gateway.state.rpc.some((request) => request.method === 'pty.list'), 'terminal module must use production SDK RPC');
    assert.ok(gateway.state.rpc.some((request) => request.method === 'pty.attach'), 'terminal module must attach a listed session');
    assert.equal(await page.locator('[data-terminal-sidebar]').count(), 1);
    assert.equal(await page.locator('[data-terminal-view]').count(), 1);

    await page.waitForFunction(() => globalThis.__fillTexts?.includes('Production host screen ✓'), undefined, { timeout: 5_000 });
    assert.ok(await page.evaluate(() => globalThis.__fillTexts.includes('Production host screen ✓')), 'initial attach snapshot must reach native canvas before any live frame');

    const history = page.locator('[data-terminal-history]');
    const historyButton = page.getByRole('button', { name: /^(History|历史输出)$/ });
    const backToLive = history.getByRole('button', { name: /^(Back to live|返回实时输出)$/ });
    assert.equal(gateway.state.rpc.slice(terminalRpcStart).filter(({ method }) => method === 'pty.history').length, 0);
    await historyButton.click();
    await history.getByText('Gateway history row ✓', { exact: true }).waitFor();
    await backToLive.click();
    await history.waitFor({ state: 'detached' });
    gateway.state.historyAvailable = false;
    await historyButton.click();
    await history.getByText(/^(This Gateway does not support terminal history\.|当前 Gateway 不支持历史输出。)$/).waitFor();
    await backToLive.click();
    await history.waitFor({ state: 'detached' });
    const historyReads = gateway.state.rpc.slice(terminalRpcStart).filter(({ method }) => method === 'pty.history');
    assert.deepEqual(historyReads.map(({ params }) => [params.session_id, params.before ?? null, params.limit]), [
      ['production-fixture-session', null, 32],
      ['production-fixture-session', null, 32],
    ]);
    const before = await page.locator('canvas').evaluate((canvas) => canvas.toDataURL());
    gateway.emit('pty.screen', {
      session_id: 'production-fixture-session',
      seq: 1,
      rows: 24,
      cols: 80,
      patch: terminalPatch('Gateway event ✓'),
    });
    await page.waitForFunction((previous) => document.querySelector('canvas')?.toDataURL() !== previous, before);
    await page.waitForFunction(() => globalThis.__fillTexts?.includes('Gateway event ✓'), undefined, { timeout: 5_000 });
    assert.ok(gateway.state.rpc.some((request) => request.method === 'pty.resize'), 'terminal module must report canvas geometry');
    const baselineResize = gateway.state.rpc.filter((request) => request.method === 'pty.resize').at(-1)?.params;
    const resizeCount = gateway.state.rpc.filter((request) => request.method === 'pty.resize').length;
    await page.locator('canvas').evaluate((canvas) => {
      canvas.style.setProperty('width', '300px', 'important');
      canvas.style.setProperty('height', '240px', 'important');
    });
    await waitFor(() => gateway.state.rpc.filter((request) => request.method === 'pty.resize').length > resizeCount);
    const afterResize = gateway.state.rpc.filter((request) => request.method === 'pty.resize').at(-1)?.params;
    assert.notDeepEqual(afterResize, baselineResize, 'post-baseline resize must report new geometry');

    const beforeInput = gateway.state.rpc.length;
    await page.locator('canvas').focus();
    await page.keyboard.press('Control+C');
    await waitFor(() => gateway.state.rpc.slice(beforeInput).some((request) => request.method === 'pty.input'));
    const input = gateway.state.rpc.slice(beforeInput).find((request) => request.method === 'pty.input');
    assert.equal(input?.params?.session_id, 'production-fixture-session');
    assert.equal(input?.params?.base64, true);
    assert.equal(input?.params?.data, 'Aw==');

    gateway.emit('pty.exit', { session_id: 'production-fixture-session' });
    await waitFor(() => gateway.state.rpc.some((request) => request.method === 'pty.attach' && request.params?.session_id === 'production-sibling-session'));
    assert.equal(gateway.state.rpc.some((request) => request.method === 'pty.close'), false, 'fallback must not close a non-test-owned PTY');

    assertTerminalCoverageOnce(gateway.state.rpc.slice(terminalRpcStart), 'initial mount');
    const reconnectRpcStart = gateway.state.rpc.length;
    const attachCountBeforeReconnect = gateway.state.rpc.filter((request) => request.method === 'pty.attach').length;
    gateway.closeSocket(gateway.state.sockets.indexOf(activeSocket));
    await waitFor(() => gateway.state.sockets.length >= 2 && gateway.state.sockets[0].readyState !== 1 && gateway.state.sockets.slice(1).some((socket) => socket.readyState === 1) && gateway.state.rpc.filter((request) => request.method === 'pty.attach').length > attachCountBeforeReconnect);
    const replacement = gateway.state.sockets.slice(1).find((socket) => socket.readyState === 1);
    assert.ok(replacement, 'reconnect must establish a replacement Gateway socket');
    assert.ok(gateway.state.subscriptions.get(replacement)?.has('pty.screen'), 'replacement socket must resubscribe to pty.screen');
    await new Promise((resolve) => setTimeout(resolve, 100));
    const beforeReconnect = await page.locator('canvas').evaluate((canvas) => canvas.toDataURL());
    gateway.emit('pty.screen', {
      session_id: 'production-sibling-session',
      seq: 1,
      rows: 24,
      cols: 80,
      patch: terminalPatch('Reconnect marker ✓'),
    });
    await page.waitForFunction((previous) => document.querySelector('canvas')?.toDataURL() !== previous, beforeReconnect);
    await page.waitForFunction(() => globalThis.__fillTexts?.includes('Reconnect marker ✓'), undefined, { timeout: 5_000 });
    assertTerminalCoverageOnce(gateway.state.rpc.slice(reconnectRpcStart), 'replacement epoch');

    assert.deepEqual(failedRequests, [], `production host had failed requests (${publicBase})`);
    assert.ok(gateway.state.httpResponses.every((response) => response.status < 400), `production host had HTTP failures (${publicBase})`);
    return {
      base: publicBase,
      route: `${publicBase}terminal`,
      routes: positiveRoutes,
      rpc_methods: [...new Set(gateway.state.rpc.map((request) => request.method))].sort(),
      http_assets: gateway.state.httpPaths.filter((path) => /panel_loader|aleph_panel|terminal\.(js|wasm)|terminal_bg\.wasm/.test(path)),
    };
  } catch (error) {
    console.error(JSON.stringify({
      publicBase,
      page_error_names: pageErrors,
      console_types: browserLogs,
      failed_requests: failedRequests,
      rpc: summarizeRpc(gateway.state.rpc),
      http_paths: gateway.state.httpPaths,
    }, null, 2));
    throw error;
  } finally {
    await page.close();
    await gateway.close();
  }
}

async function checkLateMutation(remount) {
  const project = remount === 'project' ? {
    id: 'fixture-project', name: 'Fixture project', owner_user_id: 'production-fixture-user',
    workspace_path: null, status: 'active', member_ids: ['production-fixture-user'],
    created_at: 1700000000, updated_at: 1700000000, last_used_at: 1700000000, manageable: true,
  } : undefined;
  const gateway = await createPanelGatewayFixture(staged, { empty: true, project });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, locale: 'en-US' });
  await page.route((url) => url.origin !== gateway.origin, (route) => route.abort('blockedbyclient'));
  try {
    await page.addInitScript(holdExplicitSpawn);
    assert.equal((await page.goto(`${gateway.origin}/terminal`))?.status(), 200);
    const view = page.locator('[data-terminal-view]');
    const newButton = view.getByRole('button', { name: 'New terminal', exact: true }).first();
    const pilot = page.getByRole('button', { name: 'Terminal pilot', exact: true });
    await pilot.click();
    await view.waitFor({ state: 'visible' });
    await waitFor(() => gateway.state.rpc.some(({ method }) => method === 'pty.list'));
    assert.deepEqual(gateway.state.sessions, [], 'fixture starts without a shell');
    await page.evaluate(() => globalThis.__terminalFixture.arm());
    await newButton.click();
    await page.waitForFunction(() => globalThis.__terminalFixture.held());

    const navigate = async (path) => {
      await page.locator('[data-panel-nav-toggle]').click();
      await page.locator(`[data-panel-nav="${path}"]`).click();
      await page.waitForURL(`${gateway.origin}${path}`);
    };
    if (remount === 'tab') {
      await page.getByRole('button', { name: 'Close tab', exact: true }).click();
    } else {
      await navigate(project ? '/projects' : '/chat');
    }
    await view.waitFor({ state: 'detached' });
    if (project) {
      const beforeProject = gateway.state.rpc.length;
      await page.locator(`[data-panel-project-name="${project.name}"]`).click();
      await waitFor(() => {
        const calls = gateway.state.rpc.slice(beforeProject);
        const selection = calls.findIndex(({ method }) => method === 'panel.project.select');
        return selection >= 0 && calls.slice(selection + 1).some(({ method }) => method === 'panel.capabilities.snapshot');
      });
    }
    const beforeRemount = gateway.state.rpc.length;
    if (remount !== 'tab') await navigate('/terminal');
    await pilot.click();
    await view.waitFor({ state: 'visible' });
    await waitFor(() => gateway.state.rpc.slice(beforeRemount).some(({ method }) => method === 'pty.list'));
    assert.deepEqual(gateway.state.sessions, [], 'replacement list precedes the old effect');
    await page.waitForFunction(() => document.querySelector('[data-terminal-view] canvas'));
    if (project) {
      await page.waitForFunction(() => !document.querySelector('[data-terminal-view] button[aria-label="New terminal"]')?.disabled);
      assert.ok(await newButton.isEnabled(), 'a new project must not inherit the old project lock');
      const beforeSettle = gateway.state.rpc.length;
      assert.ok(await page.evaluate(() => globalThis.__terminalFixture.release()));
      await waitFor(() => gateway.state.sessions.some(({ session_id }) => session_id === 'production-spawned-session'));
      // Give the real wasm continuation and its 25-ms recovery tick time to run.
      await page.waitForTimeout(250);
      assert.deepEqual(gateway.state.rpc.slice(beforeSettle).filter(({ method }) => method.startsWith('pty.'))
        .map(({ method }) => method), ['pty.spawn'], 'settlement in the old project must not reload the new project');
      assert.ok(await newButton.isEnabled());
      return remount;
    }
    assert.ok(await newButton.isDisabled(), `${remount}: replacement owner must keep the pending action locked`);
    await newButton.dispatchEvent('click');
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(gateway.state.rpc.filter(({ method }) => method === 'pty.spawn').length, 0,
      `${remount}: a synthetic second gesture may not dispatch a shell`);

    const beforeSettle = gateway.state.rpc.length;
    assert.ok(await page.evaluate(() => globalThis.__terminalFixture.release()));
    await waitFor(() => gateway.state.rpc.slice(beforeSettle).some(({ method, params }) =>
      method === 'pty.attach' && params.session_id === 'production-spawned-session'));
    const after = gateway.state.rpc.slice(beforeSettle);
    const spawnIndex = after.findIndex(({ method }) => method === 'pty.spawn');
    const listIndex = after.findIndex(({ method }, index) => index > spawnIndex && method === 'pty.list');
    const attachIndex = after.findIndex(({ method }) => method === 'pty.attach');
    assert.ok(spawnIndex >= 0 && listIndex > spawnIndex && attachIndex > listIndex,
      `${remount}: settlement triggers an authoritative list before attach, not adoption of its old payload`);
    assert.equal(gateway.state.rpc.filter(({ method }) => method === 'pty.spawn').length, 1);
    assert.equal(gateway.state.rpc.filter(({ method }) => method === 'pty.close').length, 0);
    return remount;
  } finally {
    await page.close();
    await gateway.close();
  }
}

try {
  const results = [await runHost('/')];
  const lateMutationRemounts = [];
  for (const remount of ['tab', 'route', 'project']) lateMutationRemounts.push(await checkLateMutation(remount));
  console.log(JSON.stringify({
    production_host_fixture: 'passed',
    late_mutation_remounts: lateMutationRemounts,
    bases: results.map((result) => result.base),
    routes: [...new Set(results.flatMap((result) => result.routes))],
    gateway: 'loopback websocket fixture',
    rpc_methods: [...new Set(results.flatMap((result) => result.rpc_methods))].sort(),
    http_assets: [...new Set(results.flatMap((result) => result.http_assets))],
  }, null, 2));
} finally {
  await browser.close();
}
