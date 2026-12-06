const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { chromium } = require('playwright');

const [previous, current, out] = process.argv.slice(2).map(value => path.resolve(value));
if (!previous || !current || !out) {
  console.error('usage: node qa/nsh_prefs/channels_save_compare.cjs BASELINE_PACKAGE CANDIDATE_PACKAGE EVIDENCE');
  process.exit(2);
}
const mime = { '.html': 'text/html', '.js': 'application/javascript', '.css': 'text/css', '.wasm': 'application/wasm', '.webmanifest': 'application/manifest+json', '.svg': 'image/svg+xml' };

function encode(message) {
  const body = Buffer.from(JSON.stringify(message));
  const header = Buffer.alloc(4);
  header.writeUInt32BE(body.length);
  return Buffer.concat([header, body]);
}

async function serve(directory) {
  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url, 'http://127.0.0.1');
      if (!url.pathname.startsWith('/v1/panel/')) { res.writeHead(404).end(); return; }
      const file = url.pathname.slice('/v1/panel/'.length) || 'index.html';
      const data = await fs.readFile(path.join(directory, file));
      res.writeHead(200, { 'Content-Type': mime[path.extname(file)] ?? 'application/octet-stream' }).end(data);
    } catch { res.writeHead(404).end(); }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return { server, base: `http://127.0.0.1:${server.address().port}/v1/panel/` };
}

async function panel(browser, directory, candidate, locale = 'en-US') {
  const { server, base } = await serve(directory);
  const page = await browser.newPage({ viewport: { width: 1260, height: 840 }, locale });
  const ids = ['telegram', 'qa-sibling'];
  const calls = [];
  let username = 'qa_bot';
  let writeTarget;
  await page.routeWebSocket(/\/v1\/ws(?:\?.*)?$/, ws => ws.onMessage(data => {
    const req = JSON.parse(Buffer.from(data).subarray(4));
    calls.push(req.method);
    const response = { jsonrpc: '2.0', id: req.id };
    const methods = {
      'system.hello': () => ({ limits: { max_message_bytes: 1048576, max_inflight_requests: 32 }, subject: 'channel-qa', features: [] }),
      health: () => ({ status: 'healthy' }),
      'sessions.list': () => ({ sessions: [] }),
      'agents.list': () => ({ agents: [{ id: 'main', name: 'Main Agent' }], default_id: 'main' }),
      'agents.bindings': () => ({ bindings: {} }),
      'teams.list': () => ({ teams: [] }),
      'panel.capabilities.snapshot': () => ({ revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } }),
      'capabilities.settings.list': () => ({ items: [] }),
      'channels.list': () => ({ channels: ids.map(id => ({ id, name: `Fixture ${id}`, channel_type: 'telegram', status: 'stopped' })) }),
      'config.get': () => ({ telegram: { bot_username: username, has_bot_token: true, dm_allowed: true }, 'qa-sibling': { bot_username: 'sibling_bot' } }),
      'config.patch': ({ path, channel_id, patch }) => {
        writeTarget = { path, channel_id };
        username = patch.bot_username;
        return { success: true };
      },
      'channel.pairing.list': () => ({ requests: [] }),
      'channel.pairing.approved': () => ({ senders: [] }),
    };
    const answer = methods[req.method];
    if (!answer) response.error = { code: -32601, message: 'Fixture method unavailable' };
    else response.result = answer(req.params ?? {});
    if (req.id !== undefined) ws.send(encode(response));
  }));
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('response', response => { if (response.status() >= 400) errors.push(`${response.status()} ${response.url()}`); });
  await page.goto(`${base}#/settings/channels/telegram`);
  if (!candidate) await page.getByText('telegram · stopped', { exact: true }).click();
  const chinese = locale.startsWith('zh');
  const field = chinese ? page.getByPlaceholder('机器人用户名', { exact: true }) : page.getByPlaceholder('my_aleph_bot', { exact: true });
  try {
    await field.waitFor({ timeout: 12000 });
  } catch (error) {
    console.error({ errors, calls, body: (await page.locator('body').innerText()).slice(0, 1300) });
    server.close();
    throw error;
  }
  await assert.doesNotReject(() => field.inputValue());
  const label = (name) => page.getByText(name, { exact: true }).first();
  let sampleIndex = 0;
  const sample = async (samples) => {
    const next = `qa_${++sampleIndex}`;
    await field.fill(next);
    calls.length = 0;
    const start = performance.now();
    await label('Save channel settings').click();
    const expected = candidate ? 2 : 5;
    const until = performance.now() + 5000;
    const scoped = () => calls.filter(method => /^(?:config\.|channels\.list|channel\.pairing\.)/.test(method));
    while (scoped().length < expected && performance.now() < until) await new Promise(resolve => setTimeout(resolve, 1));
    assert.deepEqual(scoped(), candidate
      ? ['config.patch', 'config.get']
      : ['config.patch', 'channels.list', 'config.get', 'channel.pairing.list', 'channel.pairing.approved']);
    assert.deepEqual(writeTarget, candidate
      ? { path: 'channels', channel_id: 'telegram' }
      : { path: 'channels.telegram', channel_id: undefined });
    assert.equal(username, next);
    await label('Channel change read back from Core.').waitFor({ timeout: 5000 });
    samples.push({ ms: performance.now() - start, calls: scoped() });
  };
  return { page, server, sample, label };
}

async function assertReadable(locator) {
  const { foreground, background } = await locator.evaluate(element => {
    const foreground = getComputedStyle(element).color;
    for (let surface = element; surface; surface = surface.parentElement) {
      const background = getComputedStyle(surface).backgroundColor;
      if (background !== 'rgba(0, 0, 0, 0)' && background !== 'transparent') return { foreground, background };
    }
    return { foreground, background: getComputedStyle(document.body).backgroundColor };
  });
  function luminance(color) {
    const channels = color.match(/\d+(?:\.\d+)?/g).slice(0, 3).map(value => Number(value) / 255);
    const [red, green, blue] = channels.map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  }
  const [dark, light] = [luminance(foreground), luminance(background)].sort((a, b) => a - b);
  const contrast = (light + 0.05) / (dark + 0.05);
  assert.ok(contrast >= 4.5, `text contrast is ${contrast.toFixed(2)}:1 (${foreground} on ${background})`);
  return contrast;
}

async function main() {
  const fingerprint = async directory => createHash('sha256').update(await fs.readFile(path.join(directory, 'index.html'))).digest('hex');
  const [baselineIndex, candidateIndex] = await Promise.all([fingerprint(previous), fingerprint(current)]);
  assert.notEqual(baselineIndex, candidateIndex, 'compare two different published Web builds');
  await fs.mkdir(out, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHANNELS_CHROMIUM });
  let baseline, candidate, localized;
  try {
    baseline = await panel(browser, previous, false);
    candidate = await panel(browser, current, true);
    const measurements = { baseline: [], candidate: [] };
    for (let i = 0; i < 4; i++) {
      const sample = [];
      await baseline.sample(sample);
      await candidate.sample(sample);
    }
    for (let i = 0; i < 20; i++) {
      if (i % 2 === 0) {
        await baseline.sample(measurements.baseline);
        await candidate.sample(measurements.candidate);
      } else {
        await candidate.sample(measurements.candidate);
        await baseline.sample(measurements.baseline);
      }
    }
    await fs.writeFile(path.join(out, 'measurements.json'), JSON.stringify({ chromium: browser.version(), baselineIndex, candidateIndex, ...measurements }, null, 2));
    const page = candidate.page;
    await candidate.label('Credential stored. Leave blank to keep it.').waitFor();
    await page.screenshot({ path: path.join(out, 'channels-instance-wide.png') });
    await page.setViewportSize({ width: 390, height: 780 });
    await candidate.label('Instances').scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(out, 'channels-instance-compact.png') });
    await page.setViewportSize({ width: 1260, height: 840 });
    await page.evaluate(() => { location.hash = '#/settings/channels'; });
    await page.locator('[role="button"][aria-label="Discord"]').waitFor();
    await page.screenshot({ path: path.join(out, 'channels-overview-wide.png') });

    await page.evaluate(() => { location.hash = '#/settings/appearance'; });
    await page.getByLabel('Mode dark', { exact: true }).click({ timeout: 6000 });
    await page.getByLabel('Text size large', { exact: true }).click();
    await page.waitForFunction(() => document.documentElement.style.fontSize === '20px');
    await page.evaluate(() => { location.hash = '#/settings/channels/telegram'; });
    await candidate.label('Credential stored. Leave blank to keep it.').waitFor();
    assert.equal(await page.evaluate(() => document.documentElement.style.fontSize), '20px');
    const contrast = {
      setupGuide: await assertReadable(candidate.label('Open setup guide')),
      createInstance: await assertReadable(candidate.label('Add instance')),
      username: await assertReadable(page.getByPlaceholder('my_aleph_bot', { exact: true })),
    };
    await fs.writeFile(path.join(out, 'dark-contrast.json'), JSON.stringify(contrast, null, 2));
    await page.screenshot({ path: path.join(out, 'channels-instance-dark-large.png') });

    localized = await panel(browser, current, true, 'zh-CN');
    await localized.label('凭据已保存。留空可保留现有凭据。').waitFor({ timeout: 5000 });
    await localized.page.screenshot({ path: path.join(out, 'channels-instance-zh.png') });
  } finally {
    await browser.close();
    baseline?.server.close();
    candidate?.server.close();
    localized?.server.close();
  }
}

main().catch(error => { console.error(error); process.exit(1); });
