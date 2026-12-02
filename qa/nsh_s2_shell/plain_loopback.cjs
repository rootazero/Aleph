const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { chromium } = require('@playwright/test');

async function main() {
  const fixture = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome' });
  try {
    const context = await browser.newContext({ viewport: { width: 1100, height: 800 } });
    const page = await context.newPage();
    page.on('pageerror', error => console.error('Panel error:', error.message));
    page.on('requestfailed', request => console.error('Request failed:', new URL(request.url()).pathname, request.failure()?.errorText));
    const expectedSocket = `${fixture.origin.replace(/^http:/, 'ws:')}/v1/ws`;
    let socketUrl;
    const helloSubjects = [];
    page.on('websocket', socket => {
      if (socket.url() !== expectedSocket) return;
      socketUrl = socket.url();
      socket.on('framereceived', ({ payload }) => {
        const message = JSON.parse(payload.subarray(4).toString('utf8'));
        if (message.id === 1 && typeof message.result?.subject === 'string') {
          helloSubjects.push(message.result.subject);
        }
      });
    });
    const wasmPromise = page.waitForResponse(response => {
      const url = new URL(response.url());
      return url.origin === fixture.origin && /^\/v1\/panel\/nsh\.[\w-]+\.wasm$/.test(url.pathname);
    });
    const target = `${fixture.origin}/v1/panel/#/chat`;
    const index = await page.goto(`${fixture.origin}/#/chat`);
    assert.equal(index.status(), 200);
    const redirect = await index.request().redirectedFrom().response();
    assert.equal(redirect.status(), 307);
    assert.equal(redirect.headers().location, '/v1/panel/');
    assert.equal(page.url(), target);
    const wasm = await wasmPromise;
    assert.equal(wasm.status(), 200);
    assert.match(wasm.headers()['content-type'], /^application\/wasm\b/);
    const wasmBytes = await context.request.get(wasm.url());
    assert.equal(wasmBytes.status(), 200);
    assert.equal(createHash('sha256').update(await wasmBytes.body()).digest('hex'), fixture.wasmSha);
    try {
      await page.getByPlaceholder('Message Aleph').waitFor();
    } catch (error) {
      console.error('Panel state:', await page.locator('body').innerText(), 'hello responses:', helloSubjects.length);
      throw error;
    }
    await page.reload();
    await page.getByPlaceholder('Message Aleph').waitFor();
    assert.equal(page.url(), target);
    assert.equal(socketUrl, expectedSocket);
    assert.equal(helloSubjects.length, 2);
    assert.equal(helloSubjects[0], helloSubjects[1]);

    const requests = [];
    page.on('request', request => requests.push(request));
    const handoff = await page.goto(`${fixture.origin}/?panel=legacy&bt=fixture-secret#/chat`,
      { waitUntil: 'commit' });
    assert.equal(handoff.status(), 200);
    assert.equal(handoff.headers()['referrer-policy'], 'no-referrer');
    await page.waitForURL(target);
    await page.getByPlaceholder('Message Aleph').waitFor();
    assert(requests.some(request => new URL(request.url()).pathname === '/v1/panel-entry.js'));
    assert(requests.slice(1).every(request => !request.url().includes('fixture-secret')));
    assert(requests.every(request => !request.headers().referer?.includes('fixture-secret')));
    assert(requests.every(request => !request.url().includes('aleph_panel_bg.wasm')));
    assert(requests.every(request => new URL(request.url()).pathname !== '/v1/session'));

    assert.deepEqual(await context.cookies(fixture.origin), []);
    const exchangeStatus = await page.evaluate(async () => {
      const response = await fetch('/v1/session', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ device_token: 'fixture' }),
      });
      return response.status;
    });
    assert.equal(exchangeStatus, 403);
    if (fixture.appearance) {
      await page.getByTestId('chat-pixel-companion').waitFor({ state: 'visible' });
      const imported = await browser.newContext();
      try {
        await imported.addInitScript(() => localStorage.setItem('aleph-pixel-companion', 'off'));
        const preferred = await imported.newPage();
        await preferred.goto(target);
        await preferred.getByPlaceholder('Message Aleph').waitFor();
        assert.equal(await preferred.getByTestId('chat-pixel-companion').count(), 0);
        await preferred.goto(fixture.origin + '/v1/panel/#/settings/appearance');
        await preferred.getByText('Pixel companion', { exact: true }).waitFor();
        await preferred.getByRole('button', { name: 'Pixel companion on', exact: true }).click();
        await preferred.getByText('Show ✓', { exact: true }).waitFor();
        await preferred.goto(target);
        await preferred.getByTestId('chat-pixel-companion').waitFor({ state: 'visible' });
        await preferred.reload();
        await preferred.getByTestId('chat-pixel-companion').waitFor({ state: 'visible' });
      } finally {
        await imported.close();
      }
    }
    console.log(JSON.stringify({
      redirectStatus: redirect.status(), wasmSha: fixture.wasmSha, chatVisibleAfterReload: true,
      stableSubjectAcrossReload: true, legacyAliasReachesChat: true,
      pairedCookieIssued: false, exchangeStatus, appearanceVerified: fixture.appearance,
    }, null, 2));
  } finally {
    await browser.close();
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
