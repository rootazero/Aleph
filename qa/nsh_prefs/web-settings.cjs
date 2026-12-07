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
  try {
    await ready.waitFor({ state, timeout: 15000 });
  } catch (error) {
    throw new Error(`${error.message}\nGateway methods sent: ${readCalls().join(', ')}`);
  }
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
  const fill = (label, value) => page.getByLabel(label, { exact: true }).and(page.locator('input, textarea')).fill(value);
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
      seen.add(`${request.method} ${request.url}`);
      if (request.url !== '/v1/rerank' && request.headers.authorization !== `Bearer ${token}`) {
        seen.add(`unauthenticated ${request.url}`);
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
      } else if (request.url === '/v1/models') {
        response.end(JSON.stringify({ object: 'list', data: [{ id: 'fixture-model', object: 'model' }] }));
      } else if (request.url === '/v1/rerank') {
        response.end(JSON.stringify({ results: [{ index: 0, relevance_score: 0.9 }] }));
      } else {
        response.writeHead(404).end();
      }
    });
  });
  await new Promise((resolve, reject) => endpoint.once('error', reject).listen(0, '127.0.0.1', resolve));
  try {
    const address = `http://127.0.0.1:${endpoint.address().port}`;
    await show('providers', 'Add Custom Provider');
    await click('Add Custom Provider');
    await fill('Provider name', 'settings-model');
    await page.getByRole('button', { name: 'Choose provider protocol', exact: true }).click();
    await wait(page.getByRole('button', { name: 'Use OpenAI Responses protocol' }));
    await page.screenshot({ path: path.join(fixture.out, 'web-model-providers-protocol.png') });
    await page.getByRole('button', { name: 'Use OpenAI Compatible protocol' }).click();
    await fill('Provider models', 'fixture-model');
    await fill('Provider base URL', address);
    await fill('Provider API key', token);
    const saveModel = () => page.getByRole('button', { name: 'Save model provider', exact: true }).click();
    await saveModel();
    await wait(text(page, 'Model provider saved.'));
    await fill('Provider models', 'fallback-model');
    await click('Add model');
    await saveModel();
    await wait(text(page, 'Model provider saved.'));
    await route(page, '#/settings');
    await show('providers', 'settings-model');
    await page.getByRole('button', { name: /^settings-model(?: · (?:Default|Verified))*$/ }).click();
    await wait(page.getByRole('button', { name: 'Remove fallback-model', exact: true }));
    await click('Test Connection');
    try {
      await wait(text(page, 'Connection successful'));
    } catch (error) {
      const messages = await page.locator('[aria-live]').allTextContents();
      throw new Error(`${error.message}\nProvider test messages: ${messages.join(' ')}`);
    }
    assert(seen.has('/v1/chat/completions'));
    await click('Delete');
    await click('Confirm provider deletion');
    await wait(text(page, 'Model provider deleted.'));
    receipts.push('model provider create, update, masked credential probe and deletion');

    await show('embedding-providers', 'Ollama');
    await click('Ollama');
    await fill('Embedding provider id', 'settings-embedding');
    await fill('Embedding provider name', 'Settings embedding fixture');
    await fill('Embedding API base URL', `${address}/v1`);
    await fill('Embedding provider models', 'fixture-model');
    await fill('Embedding dimensions', '3');
    await fill('Embedding API key', token);
    await click('Save embedding provider');
    await wait(text(page, 'Embedding provider saved.'));
    await click('Test embedding provider connection');
    await wait(text(page, 'Verified'));
    assert(seen.has('/v1/embeddings'));
    await click('Delete Settings embedding fixture embedding provider');
    await click('Confirm embedding provider deletion');
    await wait(text(page, 'Embedding provider deleted.'));
    receipts.push('embedding provider create, masked credential probe and deletion');

    await show('generation-providers', 'Add custom generation provider');
    await click('Add custom generation provider');
    await fill('Generation provider name', 'settings-generation');
    await fill('Generation provider type', 'openai');
    await fill('Generation API base URL', address);
    await fill('Generation models', 'fixture-model');
    await fill('Generation API key', token);
    await click('Save generation provider');
    await wait(text(page, 'Generation provider saved.'));
    await click('Test generation connection');
    await wait(text(page, 'Generation connection test succeeded.'));
    await wait(text(page, 'Verified'));
    assert(seen.has('/v1/models'));
    await click('Set default generation provider');
    await wait(text(page, 'Default generation provider saved.'));
    await click('Remove generation provider');
    await click('Confirm generation provider removal');
    await wait(page.getByText(/Cannot delete provider 'settings-generation'.*set as default/));
    receipts.push('generation provider create, masked credential probe, typed default and protected deletion');

    await show('reranking-providers', 'Test reranking connection');
    await click('Add Custom Provider');
    await fill('Provider name', 'Settings QA reranker');
    await fill('Reranking endpoint', address);
    await fill('Reranking models', 'fixture-model');
    await click('Test reranking connection');
    await wait(text(page, 'Reranking connection test succeeded. Save and retest to verify the stored configuration.'));
    await wait(page.getByText(/^Results: \d+ · Top score: /));
    await click('Add Provider');
    await wait(text(page, 'Reranking settings saved.'));
    await click('Test reranking connection');
    await wait(text(page, 'Reranking connection verified.'));
    assert(seen.has('/v1/rerank'));
    receipts.push('reranking draft probe, save and verification against a local vLLM-compatible endpoint');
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
  if (!fixture.modelEffects) await showPolicies('en');
  await route(page, '#/settings/appearance');
  await page.getByLabel('Mode dark', { exact: true }).click();
  await show('general', 'Chinese');
  await click('Chinese');
  await wait(text(page, '语言已保存'));
  if (!fixture.modelEffects) await showPolicies('zh');
  for (const [section, heading] of [
    ['providers', 'AI 提供商'], ['generation-providers', '生成提供商'],
    ['reranking-providers', '重排序提供商'], ['embedding-providers', '嵌入提供商'],
  ]) {
    await show(section, heading);
    await page.screenshot({ path: path.join(fixture.out, `web-model-${section}-zh.png`) });
  }
  await page.setViewportSize({ width: 390, height: 780 });
  await show('reranking-providers', '重排序提供商');
  await page.getByRole('button', { name: /^(Settings QA reranker|vLLM)( · 当前启用)?( · 已验证)?$/ }).last().click();
  await wait(page.getByRole('textbox', { name: '重排序超时', exact: true }));
  await page.screenshot({ path: path.join(fixture.out, 'web-model-reranking-zh-dark-compact.png') });
  await page.setViewportSize({ width: 1100, height: 760 });
  receipts.push('Chinese dark model settings on all four bookmarked routes and a compact reranking detail');
  if (fixture.modelEffects) return;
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
    await wait(text(reconnectPage, 'Connected'));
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

async function verifyResponsiveAppearance(page, out) {
  const receipts = [];
  const themes = [['light', 'Light', '浅色'], ['dark', 'Dark', '深色'], ['glass', 'Glass', '玻璃']];
  for (const width of [1440, 1024, 768, 390]) {
    await page.setViewportSize({ width, height: 780 });
    for (const language of ['en', 'zh']) {
      await route(page, '#/settings/general');
      const choice = language === 'en' ? /^(English|英语)$/ : /^(Chinese|简体中文)$/;
      const selected = text(page, language === 'en' ? 'English ✓' : '简体中文 ✓');
      const languageButton = page.getByRole('button', { name: choice });
      await wait(languageButton);
      if (!await selected.isVisible()) await languageButton.click();
      await wait(selected);
      await route(page, '#/settings/appearance');
      const largest = text(page, language === 'en' ? 'Largest ✓' : '特大 ✓');
      const sizeButton = page.getByLabel(/^(Text size largest|文字大小 特大)$/);
      await wait(sizeButton);
      if (!await largest.isVisible()) await sizeButton.click();
      await wait(largest);
      await page.waitForFunction(() => Math.abs(parseFloat(document.documentElement.style.fontSize) - 22.4) < 0.01);
      const fontSize = await page.evaluate(() => parseFloat(document.documentElement.style.fontSize));
      for (const [mode, english, chinese] of themes) {
        const label = language === 'en' ? `Mode ${mode}` : `模式 ${chinese}`;
        const active = text(page, `${language === 'en' ? english : chinese} ✓`);
        if (!await active.isVisible()) await page.getByLabel(label, { exact: true }).click();
        await wait(active);
        receipts.push({ width, language, mode, fontSize });
        await page.screenshot({ path: path.join(out, `web-appearance-${width}-${language}-${mode}.png`) });
      }
    }
  }
  return receipts;
}

async function measureModels(page, fixture, readCalls, report) {
  report.saves = [];
  const reset = async () => {
    await route(page, '#/settings');
    await wait(either(page, 'Settings overview', '设置概览'));
  };
  for (const [section, , , marker, load] of fixture.modelRoutes) {
    const labels = new RegExp(`^(Edit generation provider )?${marker}( · (Active|Default|Verified))*$`);
    const entry = page.getByRole('button', { name: labels });
    const ready = section === 'reranking-providers' ? page.getByRole('textbox', { name: marker, exact: true })
      : page.getByText(labels).first();
    const open = async () => {
      await route(page, `#/settings/${section}`);
      if (fixture.modelBaseline && load) await text(page, load).click();
    };
    for (let index = 0; index < fixture.samples; index++) {
      await reset();
      report.routes.push({ section, ...await sample(open, ready, readCalls) });
      assert.equal(new URL(page.url()).hash, `#/settings/${section}`);
    }
    await page.screenshot({ path: path.join(fixture.out, `web-model-${section}.png`) });

    const workload = fixture.modelSaves[section];
    const fieldLabel = (fixture.modelBaseline && workload.baselineField) || workload.field;
    const field = page.getByRole('textbox', { name: fieldLabel, exact: true });
    const edit = async () => {
      await open();
      await wait(ready);
      if (section === 'providers' || section === 'generation-providers' ||
          (section === 'embedding-providers' && !fixture.modelBaseline)) await entry.click();
      if (workload.edit) await text(page, workload.edit).click();
      if (workload.optionalEdit) {
        const trigger = text(page, workload.optionalEdit);
        await wait(field.or(trigger));
        if (await trigger.isVisible()) await trigger.click();
      }
      await wait(field);
    };
    await reset();
    await edit();
    await page.screenshot({ path: path.join(fixture.out, `web-model-${section}-detail.png`) });
    for (let index = 0; index < fixture.samples; index++) {
      const value = workload.value ? `${workload.value}web-${index}` : String(3200 + index);
      await field.fill(value);
      report.saves.push({ section, ...await sample(
        () => page.getByRole('button', { name: workload.save, exact: true }).click(), text(page, workload.receipt), readCalls,
      ) });
      await reset();
      await edit();
      assert.equal(await field.inputValue(), value);
    }
  }
  await page.setViewportSize({ width: 390, height: 780 });
  await reset();
  await route(page, '#/settings/embedding-providers');
  if (fixture.modelBaseline) await text(page, 'Open embedding providers').click();
  await wait(page.getByText(/^Settings QA embedder( · Active)?$/).first());
  await page.screenshot({ path: path.join(fixture.out, 'web-model-embedding-compact.png') });
  console.log(`PASS Web ${report.routes.length} populated routes and ${report.saves.length} saves confirmed by reload`);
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
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1100, height: 760 } });
    page = await context.newPage();
    const readCalls = recordCalls(page);
    await pair(page, base, fixture.ticket);
    if (fixture.models) {
      await measureModels(page, fixture, readCalls, report);
      return;
    }
    if (fixture.modelEffects || fixture.memberTicket) {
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
    const verifyRoutes = async (onRoute) => {
      const routes = [];
      for (const [section, title, chinese] of fixture.pages) {
        const hash = `#/settings/${section}`;
        const [heading, chineseHeading] = fixture.pageHeadings[section] ?? [title, chinese];
        const result = await sample(() => route(page, hash), either(page, heading, chineseHeading), readCalls);
        assert.equal(new URL(page.url()).hash, hash);
        routes.push({ section, ...result });
        await onRoute?.(section);
      }
      return routes;
    };
    report.routes = await verifyRoutes(async (section) => {
      if (['general', 'policies'].includes(section)) {
        await page.screenshot({ path: path.join(fixture.out, `web-${section}.png`) });
      }
    });
    report.languageSaves = await measureLanguageSaves(page, readCalls);
    await page.setViewportSize({ width: 390, height: 780 });
    await route(page, '#/settings');
    await wait(overview(page));
    await page.screenshot({ path: path.join(fixture.out, 'web-settings-compact.png') });
    report.compactRoutes = await verifyRoutes();
    if (!fixture.baseline) {
      report.responsiveRoutes = {};
      for (const width of [1440, 1024, 768]) {
        await page.setViewportSize({ width, height: 780 });
        await route(page, '#/settings');
        await wait(overview(page));
        await page.screenshot({ path: path.join(fixture.out, `web-settings-${width}.png`) });
        report.responsiveRoutes[width] = await verifyRoutes();
      }
      report.responsiveAppearance = await verifyResponsiveAppearance(page, fixture.out);
    }
    console.log(`PASS Web ${report.warm.length} warm cycles, ${report.routes.length} desktop routes, and ${report.compactRoutes.length} compact routes`);
  } finally {
    if (page) await page.screenshot({ path: path.join(fixture.out, 'web-last.png') }).catch(() => {});
    await browser.close();
    await fs.writeFile(path.join(fixture.out, 'web-routes.json'), JSON.stringify(report, null, 2));
  }

  for (let index = 0; index < 5; index++) {
    const cold = await launch();
    try {
      const context = await cold.newContext({ locale: 'en-US', viewport: { width: 1100, height: 760 }, storageState: stored });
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
