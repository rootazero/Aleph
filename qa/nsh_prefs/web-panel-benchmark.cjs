const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { chromium } = require('playwright');

// Measure the same observable Panel endpoints on both packaged revisions.

const fixture = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const pin = createHash('sha256').update(new X509Certificate(fixture.certificate).publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
const timeout = 15000;
const panel = new URL('/v1/panel/', fixture.origin).href;
const viewport = { width: 1100, height: 760 };
const contextOptions = { viewport, locale: 'en-US' };
const query = '校准';
const emit = (event) => console.log(JSON.stringify(event));
const tab = (page, label) => page.getByRole('button', { name: `Open ${label}`, exact: true }).first();
const healthy = (page) => page.getByText('Gateway: healthy', { exact: true }).first();
const filter = (page) => page.getByPlaceholder('Search conversations', { exact: true });
const match = (page) => page.getByRole('button', { name: 'Open chat 校准中文', exact: true });
const rows = (page) => page.getByRole('button', { name: /^Open chat / });

async function record(operation, sample, warmup, run) {
  const start = performance.now();
  try {
    const result = await run();
    emit({ operation, sample, warmup, milliseconds: performance.now() - start, result });
  } catch (error) {
    emit({ operation, sample, warmup, milliseconds: performance.now() - start, error: error.message });
  }
}

async function observeChat(page) {
  await filter(page).waitFor({ timeout });
  await rows(page).nth(2).waitFor({ timeout });
}

async function run() {
  const browser = await chromium.launch({
    executablePath: fixture.chrome || undefined,
    args: [`--ignore-certificate-errors-spki-list=${pin}`],
  });
  try {
    const context = await browser.newContext(contextOptions);
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    page.on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
    const pending = new Map();
    const rpcCounts = {};
    page.on('websocket', (socket) => {
      function message(payload) {
        if (!Buffer.isBuffer(payload) || payload.length < 4) return null;
        try { return JSON.parse(payload.subarray(4).toString()); } catch { return null; }
      }
      socket.on('framesent', ({ payload }) => {
        const frame = message(payload);
        if (frame?.id !== undefined && frame.method) pending.set(frame.id, frame.method);
      });
      socket.on('framereceived', ({ payload }) => {
        const frame = message(payload);
        const method = pending.get(frame?.id);
        if (!method) return;
        pending.delete(frame.id);
        const metric = `${method}:${frame.error?.code ?? 'ok'}`;
        rpcCounts[metric] = (rpcCounts[metric] ?? 0) + 1;
      });
    });
    await page.goto(panel, { timeout });
    await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.ticket, { timeout });
    await page.getByRole('button', { name: 'Pair with ticket', exact: true }).click({ timeout });
    await healthy(page).waitFor({ timeout });
    const storageState = await context.storageState();
    assert.equal(storageState.origins.length, 1);
    emit({ fixture: fixture.digest, count: fixture.count, chrome: browser.version(), viewport, host: 'Chrome Web', timeout });
    for (let sample = 1; sample <= 35; sample++) {
      const warmup = sample <= 5;
      await tab(page, 'Overview').click({ timeout });
      await healthy(page).waitFor({ timeout });
      await record('tab-to-chat', sample, warmup, async () => {
        await tab(page, 'Chat').click({ timeout });
        await observeChat(page);
      });
      try {
        await observeChat(page);
      } catch (error) {
        emit({ failedSample: sample, pending: [...pending.values()], rpcCounts, errors: errors.slice(-10),
          sessionLoading: await page.getByText('Loading sessions…', { exact: true }).count(),
          visibleRows: await rows(page).count() });
        throw error;
      }
      if (await filter(page).inputValue() !== '') await filter(page).fill('', { timeout });
      await rows(page).nth(2).waitFor({ timeout });
      await record('input-to-results', sample, warmup, async () => {
        await filter(page).fill(query, { timeout });
        await match(page).first().waitFor({ timeout });
        const visible = await rows(page).count();
        const matches = await match(page).count();
        assert.ok(matches > 0 && visible === matches);
        return { visible };
      });
    }
    await context.close();
    for (let sample = 1; sample <= 30; sample++) {
      let cold;
      try {
        await record('new-context-to-overview', sample, false, async () => {
          cold = await browser.newContext({ ...contextOptions, storageState });
          const freshPage = await cold.newPage();
          await freshPage.goto(panel, { timeout, waitUntil: 'domcontentloaded' });
          await healthy(freshPage).waitFor({ timeout });
          await tab(freshPage, 'Chat').waitFor({ timeout });
        });
      } finally {
        await cold?.close();
      }
    }
  } finally {
    await browser.close();
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
