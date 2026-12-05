// Measures Settings navigation in the packaged Web Panel against an isolated Gateway.
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { chromium } = require('playwright');

const text = (page, label) => page.getByText(label, { exact: true }).first();
const either = (page, english, chinese) => text(page, english).or(text(page, chinese)).first();
const wait = (locator) => locator.waitFor({ timeout: 15000 });
const originPath = '/v1/panel/';

function recordCalls(page) {
  let calls = [];
  page.on('websocket', (socket) => {
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload) || payload.length < 5 || payload.readUInt32BE() !== payload.length - 4) return;
      const { method } = JSON.parse(payload.subarray(4).toString());
      if (typeof method === 'string') calls.push(method);
    });
  });
  return () => {
    const snapshot = calls;
    calls = [];
    return snapshot;
  };
}

async function route(page, fragment) {
  await page.evaluate((target) => { location.hash = target; }, fragment);
}

async function sample(action, ready, readCalls, state = 'visible') {
  readCalls();
  const started = performance.now();
  await action();
  await ready.waitFor({ state, timeout: 15000 });
  const milliseconds = performance.now() - started;
  await new Promise((resolve) => setTimeout(resolve, 250));
  return { milliseconds, methods: readCalls() };
}

async function pair(page, base, ticket) {
  await page.goto(base);
  await wait(text(page, 'Pair this browser with Aleph'));
  await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
  await text(page, 'Pair with ticket').click();
  await wait(text(page, 'Gateway: healthy'));
}

async function verifyEffects(browser, page, base, fixture, receipts) {
  const click = (label) => text(page, label).click();
  const fill = (label, value) => page.getByLabel(label, { exact: true }).fill(value);
  const show = async (section, label) => {
    await route(page, `#/settings/${section}`);
    await wait(text(page, label));
  };
  await route(page, '#/settings/general');
  await page.getByRole('button', { name: /^(English|英语)$/ }).click();
  await wait(text(page, 'Language saved'));
  await page.screenshot({ path: path.join(fixture.out, 'web-general-en.png') });
  await page.setViewportSize({ width: 390, height: 780 });
  await wait(text(page, 'Back to Settings'));
  await page.screenshot({ path: path.join(fixture.out, 'web-general-en-compact.png') });
  await page.setViewportSize({ width: 1100, height: 760 });
  await page.reload();
  await wait(page.getByRole('button', { name: 'English', exact: true }));
  await wait(text(page, 'English ✓'));
  receipts.push('operator language save and read-back after reload');
  await click('Chinese');
  await wait(text(page, '语言已保存'));
  await page.screenshot({ path: path.join(fixture.out, 'web-general-zh.png') });
  await page.setViewportSize({ width: 390, height: 780 });
  await wait(text(page, '返回设置'));
  await page.screenshot({ path: path.join(fixture.out, 'web-general-zh-compact.png') });
  await page.setViewportSize({ width: 1100, height: 760 });
  await click('英语');
  await wait(text(page, 'Language saved'));

  const token = 'settings-loopback-fixture';
  const seen = new Set();
  const endpoint = http.createServer((request, response) => {
    const body = [];
    request.on('data', (chunk) => body.push(chunk));
    request.on('end', () => {
      if (request.headers.authorization !== `Bearer ${token}`) {
        response.writeHead(401).end();
        return;
      }
      seen.add(request.url);
      response.setHeader('Content-Type', 'application/json');
      if (request.url === '/v1/chat/completions') {
        const { stream } = JSON.parse(Buffer.concat(body).toString());
        if (stream) {
          response.setHeader('Content-Type', 'text/event-stream');
          const chunk = { id: 'chat-fixture', object: 'chat.completion.chunk', created: 1, model: 'fixture-model' };
          response.write(`data: ${JSON.stringify({ ...chunk, choices: [{ index: 0, delta: { content: 'pong' } }] })}\n\n`);
          response.end(`data: ${JSON.stringify({ ...chunk, choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\ndata: [DONE]\n\n`);
        } else {
          response.end(JSON.stringify({ id: 'chat-fixture', object: 'chat.completion', created: 1,
            model: 'fixture-model', choices: [{ index: 0, message: { role: 'assistant', content: 'pong' }, finish_reason: 'stop' }],
            usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } }));
        }
      } else if (request.url === '/v1/embeddings') {
        response.end(JSON.stringify({ object: 'list', model: 'fixture-model', data: [{ index: 0, embedding: [1, 0, 0] }] }));
      } else {
        response.writeHead(404).end();
      }
    });
  });
  await new Promise((resolve, reject) => endpoint.once('error', reject).listen(0, '127.0.0.1', resolve));
  try {
    const address = `http://127.0.0.1:${endpoint.address().port}`;
    await show('providers', 'Add model provider');
    await click('Add model provider');
    await fill('Provider name', 'settings-model');
    await fill('Provider models', 'fixture-model');
    await fill('Provider base URL', address);
    await fill('Provider API key', token);
    await click('Save model provider');
    await wait(text(page, 'Model provider saved.'));
    await click('Edit model provider');
    await fill('Provider models', 'fixture-model, fallback-model');
    await click('Save model provider');
    await wait(text(page, 'fixture-model, fallback-model'));
    await click('Test model provider connection');
    await wait(text(page, 'Connection test succeeded.'));
    assert(seen.has('/v1/chat/completions'));
    await click('Delete model provider');
    await click('Confirm provider deletion');
    await wait(text(page, 'Model provider deleted.'));
    receipts.push('model provider create, update, masked credential probe and deletion');

    await show('embedding-providers', 'Add embedding provider');
    await click('Add embedding provider');
    await fill('Embedding provider id', 'settings-embedding');
    await fill('Embedding provider name', 'Settings embedding fixture');
    await fill('Embedding provider preset', 'ollama');
    await fill('Embedding API base URL', `${address}/v1`);
    await fill('Embedding models', 'fixture-model');
    await fill('Embedding dimensions', '3');
    await fill('Embedding API key', token);
    await click('Save embedding provider');
    await wait(text(page, 'Embedding provider saved.'));
    await click('Test Settings embedding fixture embedding connection');
    await wait(text(page, 'Enabled · Verified'));
    assert(seen.has('/v1/embeddings'));
    await click('Delete Settings embedding fixture embedding provider');
    await wait(text(page, 'Embedding provider deleted.'));
    receipts.push('embedding provider create, masked credential probe and deletion');
  } finally {
    await fs.writeFile(path.join(fixture.out, 'loopback-methods.json'), JSON.stringify([...seen]));
    endpoint.closeAllConnections();
    await new Promise((resolve) => endpoint.close(resolve));
  }

  const showPolicies = async (locale) => {
    await show('policies', 'Refresh standing grants');
    await wait(text(page, 'Settings QA standing grant'));
    await page.screenshot({ path: path.join(fixture.out, `web-policies-${locale}.png`) });
    await page.setViewportSize({ width: 390, height: 780 });
    await wait(text(page, 'Settings QA standing grant'));
    await page.screenshot({ path: path.join(fixture.out, `web-policies-${locale}-compact.png`) });
    await page.setViewportSize({ width: 1100, height: 760 });
  };
  await showPolicies('en');
  await show('general', 'Chinese');
  await click('Chinese');
  await wait(text(page, '语言已保存'));
  await showPolicies('zh');
  await show('general', '英语');
  await click('英语');
  await wait(text(page, 'Language saved'));

  const reconnectPage = await page.context().newPage();
  try {
    await reconnectPage.addInitScript(() => {
      const BrowserWebSocket = window.WebSocket;
      window.WebSocket = class extends BrowserWebSocket {
        constructor(url, protocols) {
          super(url, protocols);
          if (new URL(url).pathname === '/v1/ws') window.closeSettingsTestSocket = () => this.close();
        }
      };
    });
    await reconnectPage.goto(`${base}#/settings/policies`);
    await wait(text(reconnectPage, 'Settings QA standing grant'));
    await reconnectPage.evaluate(() => window.closeSettingsTestSocket());
    await route(reconnectPage, '#/chat');
    await wait(text(reconnectPage, 'Disconnected from Aleph'));
    await reconnectPage.getByRole('button', { name: 'Reconnect', exact: true }).click();
    await route(reconnectPage, '#/settings/policies');
    await wait(text(reconnectPage, 'Settings QA standing grant'));
    receipts.push('paired Web reconnect restores the scoped standing grant list');
  } finally {
    await reconnectPage.screenshot({ path: path.join(fixture.out, 'web-policies-reconnect.png') }).catch(() => {});
    await reconnectPage.close();
  }

  await show('policies', 'Refresh standing grants');
  await wait(text(page, 'Settings QA standing grant'));
  const member = await browser.newContext();
  try {
    const memberPage = await member.newPage();
    await pair(memberPage, base, fixture.memberTicket);
    await route(memberPage, '#/settings/policies');
    await wait(text(memberPage, 'No standing grants.'));
    assert.equal(await text(memberPage, 'Settings QA standing grant').count(), 0);
    receipts.push('only the paired operator sees the installation-wide standing grant');
  } finally {
    await member.close();
  }
  await page.getByRole('button', { name: 'Revoke grant for Settings QA standing grant', exact: true }).click();
  await page.getByRole('button', { name: 'Confirm grant revocation', exact: true }).click();
  await wait(text(page, 'Standing grant revoked.'));
  await wait(text(page, 'No standing grants.'));
  receipts.push('operator revocation confirmed against the Core list');
}

async function measureLanguageSaves(page, readCalls) {
  await route(page, '#/settings/general');
  const english = page.getByRole('button', { name: /^(English|英语)$/ });
  const chinese = page.getByRole('button', { name: /^(Chinese|简体中文)$/ });
  await wait(english);
  if (!await text(page, 'English ✓').isVisible()) await english.click();
  await wait(text(page, 'English ✓'));
  const receipts = [];
  for (let index = 0; index < 10; index++) {
    receipts.push({ language: 'zh', ...await sample(() => chinese.click(), text(page, '简体中文 ✓'), readCalls) });
    receipts.push({ language: 'en', ...await sample(() => english.click(), text(page, 'English ✓'), readCalls) });
  }
  return receipts;
}

async function run(filename) {
  const fixture = JSON.parse(await fs.readFile(filename, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const key = new X509Certificate(fixture.certificate).publicKey.export({ type: 'spki', format: 'der' });
  const pin = createHash('sha256').update(key).digest('base64');
  const launch = () => chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${pin}`],
  });
  const base = fixture.origin + originPath;
  const overview = (page) => fixture.baseline
    ? either(page, 'General', '通用')
    : either(page, 'Settings overview', '设置概览');
  const report = { baseline: fixture.baseline, chromium: null, warm: [], cold: [], routes: [] };
  let stored;
  let page;
  const browser = await launch();
  try {
    report.chromium = browser.version();
    const context = await browser.newContext({ viewport: { width: 1100, height: 760 } });
    page = await context.newPage();
    const readCalls = recordCalls(page);
    await pair(page, base, fixture.ticket);
    if (fixture.memberTicket) {
      report.effects = [];
      await verifyEffects(browser, page, base, fixture, report.effects);
      console.log(`PASS Web ${report.effects.length} live effects`);
      return;
    }
    stored = await context.storageState();

    for (let index = 0; index < 20; index++) {
      report.warm.push({
        settings: await sample(() => route(page, '#/settings'), overview(page), readCalls),
        general: await sample(() => route(page, '#/settings/general'), page.getByRole('button', { name: /^(System language|系统语言)$/ }), readCalls),
        appearance: await sample(() => route(page, '#/settings/appearance'), page.getByLabel('Mode dark', { exact: true }), readCalls),
        returnSettings: await sample(() => route(page, '#/settings'), overview(page), readCalls),
        returnChat: await sample(() => route(page, '#/chat'), overview(page), readCalls, 'hidden'),
      });
    }
    await route(page, '#/settings');
    await wait(overview(page));
    await page.screenshot({ path: path.join(fixture.out, 'web-settings.png') });
    for (const [section, title, chinese] of fixture.pages) {
      const start = await sample(() => route(page, `#/settings/${section}`), either(page, title, chinese), readCalls);
      assert.match(new URL(page.url()).hash, new RegExp(`^#/settings/${section}$`));
      report.routes.push({ section, ...start });
      if (['general', 'policies'].includes(section)) {
        await page.screenshot({ path: path.join(fixture.out, `web-${section}.png`) });
      }
    }
    report.languageSaves = await measureLanguageSaves(page, readCalls);
    await page.setViewportSize({ width: 390, height: 780 });
    await route(page, '#/settings');
    await wait(overview(page));
    await page.screenshot({ path: path.join(fixture.out, 'web-settings-compact.png') });
    console.log(`PASS Web ${report.warm.length} warm cycles and ${report.routes.length} page routes`);
  } finally {
    if (page) await page.screenshot({ path: path.join(fixture.out, 'web-last.png') }).catch(() => {});
    await browser.close();
    await fs.writeFile(path.join(fixture.out, 'web-routes.json'), JSON.stringify(report, null, 2));
  }

  for (let index = 0; index < 5; index++) {
    const cold = await launch();
    try {
      const context = await cold.newContext({ viewport: { width: 1100, height: 760 }, storageState: stored });
      const page = await context.newPage();
      const readCalls = recordCalls(page);
      report.cold.push(await sample(() => page.goto(`${base}#/settings`), overview(page), readCalls));
    } finally {
      await cold.close();
      await fs.writeFile(path.join(fixture.out, 'web-routes.json'), JSON.stringify(report, null, 2));
    }
  }
  console.log(`PASS Web ${report.cold.length} cold launches`);
}

run(process.argv[2]).catch((error) => { console.error(error.message); process.exitCode = 1; });
