const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('@playwright/test');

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
