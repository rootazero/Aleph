// Replays the shared Settings pages in packaged Chrome against an isolated Core.
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const path = require('node:path');
const { chromium } = require('playwright');

const text = (page, name) => page.getByText(name, { exact: true }).first();
const button = (page, name) => page.getByRole('button', { name, exact: true }).first();
const labeled = (page, name) => page.getByLabel(name, { exact: true }).first();
const wait = (target) => target.waitFor({ timeout: 15000 });
const click = (target) => target.click({ timeout: 15000 });
const route = (page, section = '') => page.evaluate((target) => {
  location.hash = target;
}, `#/settings${section ? `/${section}` : ''}`);

async function pair(page, base, ticket) {
  await page.goto(base);
  await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
  await click(button(page, 'Pair with ticket'));
  await wait(text(page, 'Gateway: healthy'));
}

function recordCalls(page, report) {
  const methods = [];
  const replyModeRpc = report.replyModeRpc = [];
  const stream = [];
  function frame(payload) {
    if (!Buffer.isBuffer(payload) || payload.length < 5 || payload.readUInt32BE() !== payload.length - 4) return null;
    return JSON.parse(payload.subarray(4).toString());
  }
  page.on('websocket', (socket) => {
    const requests = new Map();
    let snapshotId = null;
    socket.on('framesent', ({ payload }) => {
      const message = frame(payload);
      if (message?.method) methods.push(message.method);
      if (message?.method === 'panel.capabilities.snapshot') snapshotId = message.id;
      if (message?.method === 'behavior_config.update' || message?.method === 'behavior_config.get') {
        const entry = { method: message.method, requested: message.params?.output_mode };
        replyModeRpc.push(entry);
        requests.set(message.id, entry);
      }
    });
    socket.on('framereceived', ({ payload }) => {
      const message = frame(payload);
      const topic = message?.params?.topic ?? message?.event ?? message?.method;
      if (typeof topic === 'string' && topic.startsWith('stream.')) stream.push({ topic, ms: performance.now() });
      if (snapshotId !== null && message?.id === snapshotId) {
        report.capabilities = {
          revision: message.result?.revision, declarations: message.result?.declarations?.length,
        };
        snapshotId = null;
      }
      const entry = requests.get(message?.id);
      if (!entry) return;
      requests.delete(message.id);
      entry.response = message.error ? { error: message.error.code } : message.result;
    });
  });
  const drain = () => methods.splice(0);
  drain.stream = () => stream.splice(0);
  return drain;
}

async function dragSpeed(page, value) {
  const slider = page.getByRole('slider', { name: 'Typing speed' });
  await wait(slider);
  const knob = await slider.boundingBox();
  assert(knob);
  const x = knob.x + knob.width / 2;
  const y = knob.y + knob.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  try {
    await page.mouse.move(value === 50 ? 5 : page.viewportSize().width - 10, y, { steps: 12 });
    await wait(text(page, `${value} characters/s`));
  } finally {
    await page.mouse.up();
  }
}

async function replaySpeed(page, value, drain, instant = false) {
  await route(page, 'behavior');
  if (instant) {
    await click(button(page, 'Configure reply delivery'));
    await click(button(page, 'Complete reply'));
    await wait(text(page, 'Current mode: Complete reply'));
  }
  if (value === 100) {
    const slider = page.getByRole('slider', { name: 'Typing speed' });
    await slider.press('Home');
    for (let step = 0; step < 5; step++) await slider.press('ArrowRight');
    await wait(text(page, '100 characters/s'));
  } else {
    await dragSpeed(page, value);
  }
  await click(labeled(page, 'Open Chat'));
  const newConversation = labeled(page, 'Start new conversation');
  await wait(newConversation.or(text(page, 'No messages yet')).first());
  if (await newConversation.isVisible()) await click(newConversation);
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const last = page.getByText(/Motion row 48 —/).first();
  await last.waitFor({ state: 'hidden' });
  await composer.fill('Replay the chat motion fixture');
  drain.stream();
  await page.evaluate(() => {
    const frames = [];
    window.settingsMotion = frames;
    const deadline = performance.now() + 50000;
    const sample = (now) => {
      const list = document.querySelector('[data-testid="chat-transcript"]');
      const highest = Math.max(0, ...Array.from(list?.textContent.matchAll(/Motion row (\d\d)/g) ?? [], (m) => Number(m[1])));
      const edge = Boolean(list?.querySelector('[data-testid="chat-reveal-edge"]'));
      const previous = frames.at(-1);
      if (highest !== previous?.highest || edge !== previous?.edge) frames.push({ now, highest, edge });
      if (highest < 48 && now < deadline) requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  });
  const started = performance.now();
  await composer.press('Enter');
  await last.waitFor({ timeout: 45000 });
  const totalMs = performance.now() - started;
  const frames = await page.evaluate(() => window.settingsMotion);
  const events = drain.stream().map(({ topic, ms }) => ({ topic, ms: ms - started }));
  return { totalMs, frames, events };
}

async function checkConversationFilter(page, drain, checks) {
  await page.evaluate(() => { location.hash = '#/chat'; });
  const filter = page.getByPlaceholder('Search conversations', { exact: true });
  const rows = page.getByRole('button', { name: /^Open chat / });
  await wait(rows.nth(2));
  await filter.focus();
  drain();
  const cdp = await page.context().newCDPSession(page);
  try {
    for (const [preedit, committed, title] of [
      ['xiaozhun', '校准', '校准中文'],
      ['Calibration English', 'Calibration English', 'Calibration English'],
    ]) {
      const visibleRows = (await rows.allTextContents()).sort();
      await cdp.send('Input.imeSetComposition', { text: preedit, selectionStart: preedit.length, selectionEnd: preedit.length });
      assert.equal(await filter.inputValue(), preedit);
      assert.deepEqual((await rows.allTextContents()).sort(), visibleRows);
      await cdp.send('Input.insertText', { text: committed });
      const matches = page.getByRole('button', { name: `Open chat ${title}`, exact: true });
      await wait(matches.first());
      assert.equal(await matches.count(), 2);
      assert.equal(await rows.count(), 2);
      await page.keyboard.press('Escape');
      await matches.first().waitFor({ state: 'detached', timeout: 15000 });
      assert.equal(await filter.evaluate(el => el === document.activeElement && el.value === ''), true);
      await wait(rows.nth(2));
    }
  } finally {
    await cdp.detach();
  }
  assert(!drain().includes('sessions.list'), 'filtering uses the loaded session list');
  checks.push('conversation filter keeps results during IME preedit and applies committed text');
}

async function checkMemoryExport(page, drain, checks) {
  await page.evaluate(() => { location.hash = '#/dashboard/overview'; });
  const action = button(page, 'Export memory facts');
  await wait(action);
  drain();
  const [download] = await Promise.all([page.waitForEvent('download', { timeout: 15000 }), click(action)]);
  assert.equal(download.suggestedFilename(), 'aleph-memory.json');
  const document = JSON.parse(await fs.readFile(await download.path(), 'utf8'));
  assert.equal(document.export_type, 'memory_facts');
  assert.equal(document.facts.length, document.total_facts);
  assert(document.total_facts <= 1000);
  assert(Number.isSafeInteger(document.available_facts) && document.available_facts >= document.total_facts);
  assert.equal(document.truncated, document.available_facts > document.total_facts);
  assert.deepEqual(drain().filter(method => method === 'memory.listFacts'), ['memory.listFacts']);
  checks.push('Dashboard downloads the Core-authorized memory snapshot with explicit truncation metadata');
}

async function effects(page, out, drain, report) {
  const receipts = report.effects;
  const screenshot = (name) => page.screenshot({ path: path.join(out, `web-${name}.png`) });
  await route(page, 'general');
  await click(button(page, 'Chinese'));
  await wait(text(page, '语言已保存'));
  await screenshot('zh-wide-general');
  await page.setViewportSize({ width: 390, height: 780 });
  await wait(button(page, '返回设置'));
  await screenshot('zh-compact-general');
  const more = labeled(page, '更多');
  await click(more);
  const moreSettings = labeled(page, '更多：设置');
  await wait(moreSettings);
  assert.equal(new URL(page.url()).hash, '#/settings/general');
  assert.equal(await moreSettings.getAttribute('aria-selected'), 'true');
  await screenshot('zh-compact-more');
  await page.keyboard.press('Escape');
  await moreSettings.waitFor({ state: 'hidden' });
  await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === '更多');
  await page.keyboard.press('Enter');
  await wait(moreSettings);
  await click(moreSettings);
  await moreSettings.waitFor({ state: 'hidden' });
  assert.equal(await page.locator('main').count(), 1);
  receipts.push('localized compact More, selected Settings row, Escape focus return and the shared main frame');
  for (const [section, title] of [['appearance', '外观'], ['behavior', '行为'], ['shortcuts', '快捷键']]) {
    await route(page, section);
    await wait(text(page, title));
    await wait(button(page, '返回设置'));
    await screenshot(`zh-compact-${section}`);
  }
  await route(page, 'general');
  await click(button(page, '英语'));
  await wait(text(page, 'Language saved'));
  await screenshot('en-compact-general');
  await page.setViewportSize({ width: 1100, height: 760 });
  await click(button(page, 'Reload configuration'));
  const reload = page.getByText(/^(Configuration reloaded|Subsystems that failed to reload policies\.terminal(?:, memory\.dreaming\.graph_recompute)?)$/).first();
  await wait(reload);
  receipts.push(`Gateway language write/readback, compact navigation, and reload result: ${await reload.textContent()}`);

  await route(page, 'appearance');
  const updatedAppearance = ['Mode dark', 'Material liquid', 'Accent ocean', 'Text size large', 'Corners round', 'Density cozy'];
  for (const choice of updatedAppearance) {
    await click(labeled(page, choice));
    assert.equal(await labeled(page, choice).getAttribute('aria-selected'), 'true');
  }
  await labeled(page, 'Sample input').fill('Settings preview');
  await click(labeled(page, 'Sample primary action'));
  await wait(text(page, 'Sample saved'));
  await screenshot('en-dark-appearance');
  await click(labeled(page, 'Mode glass'));
  await click(labeled(page, 'Material default'));
  await screenshot('en-glass-appearance');
  await click(labeled(page, 'Mode light'));
  await screenshot('en-light-appearance');
  await click(labeled(page, 'Reset appearance'));
  for (const choice of ['Mode system', 'Material default', 'Accent mauve', 'Text size default', 'Corners default', 'Density compact']) {
    assert.equal(await labeled(page, choice).getAttribute('aria-selected'), 'true');
  }
  receipts.push('all six appearance axes, preview, and six-axis reset');

  await route(page, 'behavior');
  await click(button(page, 'Configure reply delivery'));
  await click(button(page, 'Complete reply'));
  await wait(text(page, 'Current mode: Complete reply'));
  await wait(text(page, 'Reply delivery saved.'));
  await click(button(page, 'Progressive'));
  await wait(text(page, 'Current mode: Progressive'));
  await wait(text(page, 'Reply delivery saved.'));
  drain();
  await dragSpeed(page, 400);
  assert(!drain().includes('behavior_config.update'));
  await page.reload();
  await wait(text(page, '400 characters/s'));
  await dragSpeed(page, 50);
  receipts.push('Gateway reply mode readback, live speed feedback during drag, and persisted speed after reload');

  await route(page, 'shortcuts');
  await click(labeled(page, 'Record shortcut for Focus filter'));
  await wait(text(page, 'Press the keys to record'));
  await page.keyboard.press('Control+Shift+Y');
  await click(labeled(page, 'Save shortcut for Focus filter'));
  await route(page);
  const settingsFilter = page.getByPlaceholder('Search settings', { exact: true });
  await wait(settingsFilter);
  await page.keyboard.press('Control+Shift+Y');
  await page.keyboard.type('appearance');
  assert.equal(await settingsFilter.inputValue(), 'appearance');
  await page.keyboard.press('Escape');
  await route(page, 'shortcuts');
  await click(labeled(page, 'Reset shortcut for Focus filter'));
  receipts.push('record, invoke and reset a Panel-only shortcut');

  report.progressiveReply = {};
  for (const value of [50, 100, 400]) report.progressiveReply[value] = await replaySpeed(page, value, drain);
  report.instantReply = await replaySpeed(page, 50, drain, true);
  assert(report.progressiveReply[50].totalMs > report.progressiveReply[100].totalMs
    && report.progressiveReply[100].totalMs > report.progressiveReply[400].totalMs
    && report.instantReply.totalMs < report.progressiveReply[50].totalMs / 2,
  'the same reply responds to each device speed and bypasses the reveal in instant mode');
  receipts.push('three progressive speeds and Core complete delivery on the same streamed response');
}

async function verifyPolicySecurityEffects(page, fixture, drain, receipts) {
  const savePolicies = button(page, 'Save tool permissions');
  await route(page, 'policies');
  await wait(savePolicies);
  assert.equal(await savePolicies.isDisabled(), true);
  const defaultText = await page.getByText(/^Default tool permission:/).textContent();
  const defaultPermission = defaultText?.split(':').at(-1)?.trim();
  assert(defaultPermission && ['allow', 'ask', 'deny'].includes(defaultPermission));
  const toolButtons = await page.getByRole('button').allTextContents();
  const toolName = toolButtons.map(label => label.trim().match(/^(\S+) (allow|ask|deny)$/)?.[1])
    .find(name => name && !['Default', 'Tier', 'Mode'].includes(name));
  assert(toolName, 'the live Core exposes at least one tool permission');
  const alternative = defaultPermission === 'allow' ? 'ask' : 'allow';
  await click(text(page, `${toolName} ${alternative}`));
  await click(text(page, `${toolName} ${defaultPermission}`));
  assert.equal(await savePolicies.isDisabled(), true);
  await click(text(page, `${toolName} ${alternative}`));
  assert.equal(await savePolicies.isEnabled(), true);
  await click(button(page, 'Reset tool permission draft'));
  assert.equal(await savePolicies.isDisabled(), true);
  const group = page.getByRole('button', { name: / group permission$/ }).first();
  await click(group);
  await click(savePolicies);
  await wait(text(page, 'Policies saved.'));
  assert.equal(await savePolicies.isDisabled(), true);
  await click(group);
  await click(savePolicies);
  await wait(text(page, 'Policies saved.'));
  receipts.push(`operator ${toolName} inherit normalization, Reset and two live Core group actions with read-back`);

  const saveSecurity = button(page, 'Save security settings');
  const redirects = page.locator("xpath=//*[normalize-space(text())='Maximum redirects']/following::input[1]");
  const pii = page.locator("xpath=//*[normalize-space(text())='Custom PII rules']/following::*[self::input or self::textarea][1]");
  await route(page, 'security');
  await wait(saveSecurity);
  assert.equal(await saveSecurity.isDisabled(), true);
  const originalRedirects = await redirects.inputValue();
  await redirects.fill('4');
  await click(button(page, 'Reset security draft'));
  assert.equal(await redirects.inputValue(), originalRedirects);
  await redirects.fill(originalRedirects === '4' ? '3' : '4');
  await click(saveSecurity);
  await wait(page.getByText(/^Security settings saved/).first());
  assert.equal(await saveSecurity.isDisabled(), true);

  drain();
  const beforeInvalid = await fs.readFile(fixture.configPath, 'utf8');
  await pii.fill(JSON.stringify([{ name: 'qa-invalid', pattern: '(' }]));
  await click(saveSecurity);
  await wait(page.getByText(/Invalid regex pattern\(s\)/i).last());
  assert.equal(drain().includes('security_config.update'), true);
  assert.equal(await fs.readFile(fixture.configPath, 'utf8'), beforeInvalid);
  const rule = [{ name: 'qa-ticket', pattern: 'TICKET-[0-9]+', placeholder: '[TICKET]', severity: 'medium', action: 'warn' }];
  await pii.fill(JSON.stringify(rule, null, 2));
  await click(saveSecurity);
  await wait(text(page, 'Security settings saved. Restart the Gateway to apply all changes.'));
  assert.match(await pii.inputValue(), /TICKET-\[0-9\]\+/);
  assert.match(await fs.readFile(fixture.configPath, 'utf8'), /TICKET-\[0-9\]\+/);
  assert.equal(await saveSecurity.isDisabled(), true);
  await page.screenshot({ path: path.join(fixture.out, 'web-policy-security-effects.png') });
  receipts.push('security Reset, one-snapshot save with PII restart notice, Core-regex rejection without a partial write and Core TOML/read-back verification');
}

async function checkMember(browser, base, ticket, receipts) {
  const member = await browser.newPage({ viewport: { width: 1100, height: 760 }, locale: 'en-US' });
  try {
    await pair(member, base, ticket);
    await route(member, 'behavior');
    await click(button(member, 'Configure reply delivery'));
    await wait(text(member, 'Reply delivery requires administrator permission.'));
    assert.equal(await button(member, 'Complete reply').count(), 0);
    await wait(text(member, '100 characters/s'));
    await dragSpeed(member, 400);
    receipts.push('paired member cannot edit Core reply delivery and can change device speed');
  } finally {
    await member.close();
  }
}

async function run(filename) {
  const fixture = JSON.parse(await fs.readFile(filename, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const spki = new X509Certificate(fixture.certificate).publicKey.export({ type: 'spki', format: 'der' });
  const pin = createHash('sha256').update(spki).digest('base64');
  const browser = await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${pin}`],
  });
  const viewport = { width: 1100, height: 760 };
  const report = { chrome: browser.version(), viewport, timings: {}, effects: [] };
  const page = await browser.newPage({ viewport, locale: 'en-US' });
  page.on('pageerror', (error) => console.error(`Panel error: ${error.message}`));
  const base = `${fixture.origin}/v1/panel/`;
  try {
    const drain = recordCalls(page, report);
    await pair(page, base, fixture.ticket);
    const probes = {
      general: button(page, 'English'),
      appearance: labeled(page, 'Mode dark'),
      behavior: button(page, 'Configure reply delivery'),
      shortcuts: labeled(page, fixture.baseline ? 'Shortcut for Command palette' : 'Shortcut for Focus filter'),
    };
    for (let index = 0; index < 7; index++) {
      for (const [section, probe] of Object.entries(probes)) {
        await route(page);
        await wait(text(page, 'Settings overview'));
        drain();
        const started = performance.now();
        await route(page, section);
        await wait(probe);
        (report.timings[section] ??= []).push({ milliseconds: performance.now() - started, methods: drain() });
        if (index === 0) await page.screenshot({ path: path.join(fixture.out, `web-en-wide-${section}.png`) });
      }
    }
    assert(Number.isInteger(report.capabilities?.declarations) && report.capabilities.declarations > 0,
      'paired Panel received Capability declarations from Core');
    if (!fixture.baseline) {
      report.effects.push('paired Panel discovers capabilities from the live Core');
      await checkMember(browser, base, fixture.memberTicket, report.effects);
      await checkConversationFilter(page, drain, report.effects);
      await checkMemoryExport(page, drain, report.effects);
      await page.emulateMedia({ reducedMotion: 'no-preference' });
      await effects(page, fixture.out, drain, report);
      await verifyPolicySecurityEffects(page, fixture, drain, report.effects);
    }
    console.log(`PASS Web 7 paired visits to each route, ${report.effects.length} live checks`);
  } catch (error) {
    console.error('Panel body at failure:\n' + (await page.locator('body').innerText()).slice(-4000));
    throw error;
  } finally {
    await page.screenshot({ path: path.join(fixture.out, 'web-last.png') }).catch(() => {});
    await browser.close();
    await fs.writeFile(path.join(fixture.out, 'web-report.json'), JSON.stringify(report, null, 2));
  }
}

run(process.argv[2]).catch((error) => { console.error(error.stack ?? error.message); process.exitCode = 1; });
