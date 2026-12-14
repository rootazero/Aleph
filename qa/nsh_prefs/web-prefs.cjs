// Drives the two-column TSX Panel in Chrome over Web v1 against the isolated
// Gateway started by run.py: appearance edits and their restore, shortcut
// rebinding, conflicts, filter focus, and Settings while offline.
// Line protocol with run.py: printing STOP_GATEWAY makes it stop the Gateway
// and answer one line ("stopped") on stdin.
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const path = require('node:path');
const readline = require('node:readline');

const PREFS_KEY = 'aleph.panel.prefs.v1';

// NSH's Web Storage namespaces its keys in localStorage; match the suffix.
async function storedPrefs(page) {
  const raw = await page.evaluate((key) => {
    for (let index = 0; index < localStorage.length; index += 1) {
      const name = localStorage.key(index);
      if (name.endsWith(key)) return localStorage.getItem(name);
    }
    return null;
  }, PREFS_KEY);
  return raw === null ? null : JSON.parse(raw);
}

const rootFontSize = (page) => page.evaluate(() => document.documentElement.style.fontSize);

// Settings is reachable from the sidebar; its own page repeats the label on
// its heading row, so take the sidebar entry (first in the document).
const openSettings = (page) => page.getByLabel('Settings', { exact: true }).first().click();
const settingsPage = (page, label) => page.getByLabel(`Settings page: ${label}`, { exact: true });
const settingsFilter = (page) => page.getByPlaceholder('Search settings', { exact: true });
const settingsOverview = (page) => page.getByRole('button', { name: 'Back to Settings', exact: true }).click();

const choice = (page, id) => page.getByTestId(id);
const checked = (page, id) => choice(page, id).and(page.locator('[aria-checked="true"]'));
const connected = (page) => page.getByLabel('Connection: Connected', { exact: true })
  .or(page.getByText('Connected', { exact: true })).first().waitFor({ timeout: 30000 });
const route = (page, target) => page.evaluate(hash => { location.hash = hash; }, `#/${target}`);

async function waitSaved(page, scheme) {
  await page.waitForFunction(([key, target]) => {
    const name = Object.keys(localStorage).find(candidate => candidate.endsWith(key));
    return name && JSON.parse(localStorage[name]).appearance.scheme === target;
  }, [PREFS_KEY, scheme], { timeout: 5000 });
}

async function benchmark(page, fixture, report) {
  report.records = [];
  await route(page, 'settings/appearance');
  await choice(page, 'Translucency solid').click();
  await choice(page, 'Scheme dark').click();
  await waitSaved(page, 'dark');
  for (let i = 0; i < fixture.warmups + fixture.samples; i++) {
    for (const operation of ['preference_read', 'theme_switch', 'paint', 'durable_save']) {
      const row = { sample: i, warmup: i < fixture.warmups, operation };
      let started = performance.now();
      try {
        if (operation === 'preference_read') {
          row.scheme = (await storedPrefs(page)).appearance.scheme;
        } else {
          row.scheme = (await storedPrefs(page)).appearance.scheme === 'light' ? 'dark' : 'light';
          const button = choice(page, `Scheme ${row.scheme}`);
          started = performance.now();
          await button.click({ timeout: 5000 });
          if (operation === 'durable_save') {
            await waitSaved(page, row.scheme);
          } else {
            await checked(page, `Scheme ${row.scheme}`).waitFor({ timeout: 5000 });
            if (operation === 'paint') {
              await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
            }
          }
        }
      } catch (error) {
        row.error = error.message;
      }
      row.milliseconds = performance.now() - started;
      if (!row.error && (operation === 'theme_switch' || operation === 'paint')) {
        try { await waitSaved(page, row.scheme); }
        catch (error) { row.error = `settle ${row.scheme}: ${error.message}`; }
      }
      report.records.push(row);
    }
  }
}

function recordMethods(page) {
  const methods = [];
  page.on('websocket', socket => socket.on('framesent', ({ payload }) => {
    if (!Buffer.isBuffer(payload) || payload.length < 5 || payload.readUInt32BE() !== payload.length - 4) return;
    const { method } = JSON.parse(payload.subarray(4).toString());
    if (typeof method === 'string') methods.push(method);
  }));
  return methods;
}

async function verify(page, report, methods, shot) {
  const label = name => page.getByLabel(name, { exact: true }).first();
  const text = name => page.getByText(name, { exact: true }).first();
  const prefs = async () => (await storedPrefs(page)).appearance;
  const waitFields = expected => page.waitForFunction(([key, fields]) => {
    const name = Object.keys(localStorage).find(candidate => candidate.endsWith(key));
    const appearance = name && JSON.parse(localStorage[name]).appearance;
    return appearance && Object.entries(fields).every(([field, value]) =>
      JSON.stringify(appearance[field] ?? null) === JSON.stringify(value));
  }, [PREFS_KEY, expected], { timeout: 10000 });
  const select = async id => {
    await choice(page, id).click();
    await checked(page, id).waitFor();
  };
  const size = async expected => {
    await page.waitForFunction(value => {
      const root = document.documentElement;
      if (typeof value === 'string') return root.style.fontSize === value;
      const body = parseFloat(getComputedStyle(root).fontSize) * 15 / 16;
      return Math.abs(body - value * 96 / 72) < 0.1;
    }, expected);
    return text('Sample card').evaluate(node => {
      const style = getComputedStyle(node);
      return { font: style.fontFamily, size: parseFloat(style.fontSize), height: node.getBoundingClientRect().height };
    });
  };
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const command = async value => {
    await composer.fill(value);
    await composer.press('Enter');
  };
  const screenshot = name => page.screenshot({ path: shot(name) });
  await route(page, 'settings/appearance');
  await text('Live preview').waitFor();
  report.defaultMetrics = await size('');
  await select('Corners round');
  await select('Translucency solid');
  await select('Light theme sunrise');
  await select('Dark theme orionNebula');
  await select('Scheme light');
  await select('Text size large');
  const axes = { light: 'sunrise', dark: 'orionNebula', roundness: 'round', translucency: 'solid' };
  await waitFields({ ...axes, scheme: 'light', fontScale: 'large' });
  report.presetMetrics = await size('20px');
  assert.ok(report.presetMetrics.height > report.defaultMetrics.height);
  await label('Sample input').fill('Appearance 样例');
  await label('Sample primary action').click();
  await text('Sample saved').waitFor();
  await settingsOverview(page);
  await settingsFilter(page).waitFor();
  await page.keyboard.press('ControlOrMeta+k');
  await settingsFilter(page).and(page.locator(':focus')).waitFor({ timeout: 5000 });
  await page.keyboard.press('Escape');
  await route(page, 'chat');
  await composer.waitFor();
  const start = methods.length;
  await command('/config font desktop size 23');
  await waitFields({ fontSize: 23 });
  await command('/config font desktop family "Missing 字体 QA"');
  await waitFields({ fontFamily: 'Missing 字体 QA' });
  await command('/theme dark');
  await waitFields({ ...axes, scheme: 'dark' });
  await command('/CONFIG fond tui size 15');
  await text('TUI requires a local Desktop connection').waitFor();
  assert.ok(!methods.slice(start).includes('config.patch'));
  await route(page, 'settings/appearance');
  await page.getByText(/Font unavailable|Font availability could not be verified/).first().waitFor();
  assert.equal(await label('Font family').inputValue(), 'Missing 字体 QA');
  assert.equal(await label('Font size (pt)').inputValue(), '23');
  report.customMetrics = await size(23);
  assert.ok(report.customMetrics.height > report.presetMetrics.height);
  await screenshot('en-1440');
  report.saved = await prefs();
  const beforeReload = methods.length;
  await page.reload();
  await connected(page);
  await checked(page, 'Scheme dark').waitFor();
  assert.deepEqual(await size(23), report.customMetrics);
  assert.equal(await label('Font family').inputValue(), 'Missing 字体 QA');
  report.restored = await prefs();
  assert.deepEqual(report.restored, report.saved);
  assert.ok(methods.length > beforeReload, 'Gateway Web v1 requests after reconnect');
  await route(page, 'settings/general');
  await page.getByRole('button', { name: 'Chinese', exact: true }).click();
  await text('语言已保存').waitFor();
  await page.setViewportSize({ width: 390, height: 780 });
  await route(page, 'settings/appearance');
  await text('实时预览').waitFor();
  await checked(page, 'Scheme dark').waitFor();
  await screenshot('zh-390');
  const visibleBounds = async item => item.evaluate(node => {
    const { left, top, right, bottom, width } = node.getBoundingClientRect();
    const visible = (x, y) => node.contains(document.elementFromPoint(x, y));
    return width > 0 && visible(left + width / 2, bottom - 3) && visible(right - 4, (top + bottom) / 2);
  });
  await label('字号（磅）').scrollIntoViewIfNeeded();
  await screenshot('zh-font-390');
  assert.ok((await label('界面字体').boundingBox()).width >= 120, 'usable font input on a narrow panel');
  await text('实时预览').scrollIntoViewIfNeeded();
  assert.ok(await visibleBounds(label('样例次按钮')), 'preview action is fully visible');
  assert.ok(await visibleBounds(text('样例标签')), 'preview tag is fully visible');
  await select('Scheme light');
  await waitFields({ ...axes, scheme: 'light' });
  await page.setViewportSize({ width: 1440, height: 760 });
  await route(page, 'settings/general');
  await page.getByRole('button', { name: '英语', exact: true }).click();
  await text('Language saved').waitFor();
  await route(page, 'settings/appearance');
  await route(page, 'chat');
  await command('/config font desktop reset');
  await waitFields({ ...axes, scheme: 'light', fontFamily: null, fontSize: null, fontScale: 'default' });
  await route(page, 'settings/appearance');
  const reset = await size('');
  assert.equal(reset.size, report.defaultMetrics.size);
  assert.equal(reset.height, report.defaultMetrics.height);
  await screenshot('font-reset');
  report.rpc_count = methods.length;
  report.chat_send_delta = methods.filter(method => method === 'chat.send').length;
  assert.equal(report.chat_send_delta, 0);
}

async function run(fixturePath) {
  const { chromium } = require('playwright');
  const fixture = JSON.parse(await fs.readFile(fixturePath, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const publicKey = new X509Certificate(fixture.certificate).publicKey;
  const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`],
  });
  const report = { console: [], steps: [], chromium: browser.version(), transport: 'Gateway Web v1' };
  const shot = (name) => path.join(fixture.out, `web-${name}.png`);
  const step = (name, detail = {}) => {
    report.steps.push({ name, ...detail });
    console.log(`step ${name}`);
  };
  try {
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: fixture.mode ? 1440 : 1100, height: 760 } });
    const page = await context.newPage();
    const methods = fixture.mode === 'verify' ? recordMethods(page) : null;
    page.on('console', (message) => {
      if (message.type() === 'error' || message.type() === 'warning') {
        report.console.push(`${message.type()}: ${message.text()}`);
      }
    });

    // 1. Pair; the two-column shell shows the menu and Settings.
    await page.goto(`${fixture.origin}/v1/panel/`);
    await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.ticket);
    await page.getByRole('button', { name: 'Pair with ticket', exact: true }).click();
    await connected(page);
    if (fixture.mode === 'baseline' || fixture.mode === 'bench') return await benchmark(page, fixture, report);
    if (fixture.mode === 'verify') return await verify(page, report, methods, shot);
    assert.equal(await storedPrefs(page), null, 'a fresh browser has no stored preferences');
    assert.equal(await rootFontSize(page), '', 'default text size leaves the root font size alone');
    await page.screenshot({ path: shot('paired') });
    step('paired_two_column');

    // 2. Appearance: every axis changed from Settings, then applied.
    await openSettings(page);
    await page.getByLabel('Settings overview', { exact: true }).waitFor({ timeout: 15000 });
    await page.screenshot({ path: shot('settings-overview') });
    await settingsPage(page, 'Appearance').click();
    for (const label of ['Scheme dark', 'Light theme sunrise', 'Dark theme orionNebula', 'Translucency solid', 'Corners round', 'Text size large', 'Density cozy']) {
      await choice(page, label).click();
    }
    await checked(page, 'Text size large').waitFor({ timeout: 5000 });
    const edited = await storedPrefs(page);
    const { scheme: activeScheme, light, dark, translucency, roundness, fontScale, density } = edited.appearance;
    assert.deepEqual(
      { scheme: activeScheme, light, dark, translucency, roundness, fontScale, density },
      { scheme: 'dark', light: 'sunrise', dark: 'orionNebula', translucency: 'solid', roundness: 'round', fontScale: 'large', density: 'cozy' },
    );
    // FontScale::Large is 1.25 × the 16px root.
    assert.equal(await rootFontSize(page), '20px');
    await page.screenshot({ path: shot('appearance-edited') });
    step('appearance_edited', { appearance: edited.appearance, rootFontSize: '20px' });

    // 3. Reload the Settings route and wait for the restored choice.
    await page.reload();
    await checked(page, 'Text size large').waitFor({ timeout: 30000 });
    assert.deepEqual((await storedPrefs(page)).appearance, edited.appearance);
    assert.equal(await rootFontSize(page), '20px');
    await page.screenshot({ path: shot('appearance-restored') });
    step('appearance_restored_after_reload');

    // 4. mod+k focuses the Settings filter and the matching page is still clickable.
    await settingsOverview(page);
    await settingsFilter(page).waitFor({ timeout: 5000 });
    await page.keyboard.press('ControlOrMeta+k');
    await page.keyboard.type('general');
    assert.equal(await settingsFilter(page).inputValue(), 'general');
    await page.screenshot({ path: shot('settings-filtered') });
    await settingsPage(page, 'General').click();
    await page.getByRole('button', { name: 'Back to Settings', exact: true }).waitFor({ timeout: 5000 });
    step('settings_filter_opens_matching_page');

    // 5. Rebind the focus shortcut to mod+j.
    await settingsOverview(page);
    await settingsPage(page, 'Shortcuts').click();
    const focusShortcut = page.getByLabel('Shortcut for Focus filter', { exact: true });
    await focusShortcut.fill('mod+j');
    await focusShortcut.press('Enter');
    await page.waitForFunction(key => {
      const name = Object.keys(localStorage).find(candidate => candidate.endsWith(key));
      return name && JSON.parse(localStorage[name]).keybindings?.['shell.palette']?.key === 'mod+j';
    }, PREFS_KEY);
    await settingsOverview(page);
    await settingsFilter(page).waitFor({ timeout: 5000 });
    await page.keyboard.press('ControlOrMeta+k');
    await page.keyboard.type('x');
    assert.equal(await settingsFilter(page).inputValue(), '');
    await page.keyboard.press('ControlOrMeta+j');
    await page.keyboard.type('shortcuts');
    assert.equal(await settingsFilter(page).inputValue(), 'shortcuts');
    await page.keyboard.press('Escape');
    assert.equal(await settingsFilter(page).inputValue(), '');
    step('rebound_filter_focus_to_mod_j');

    // 6. A second command on the same key: the earlier one keeps it, the
    //    later row names the owner and its key does not take effect.
    await settingsPage(page, 'Shortcuts').click();
    const settingsShortcut = page.getByLabel('Shortcut for Settings', { exact: true });
    await settingsShortcut.fill('mod+j');
    await settingsShortcut.press('Enter');
    await page.getByText('Conflicts with Focus filter').waitFor({ timeout: 5000 });
    await page.getByText('Conflicts with Focus filter').scrollIntoViewIfNeeded();
    await page.screenshot({ path: shot('shortcut-conflict') });
    step('conflict_named_on_later_row');

    // 7. Text that is not a keystroke is refused and nothing is stored.
    const scheme = page.getByLabel('Shortcut for Toggle light and dark', { exact: true });
    await scheme.fill('mod+');
    await scheme.press('Enter');
    await page.getByText('Invalid shortcut').waitFor({ timeout: 5000 });
    assert.equal((await storedPrefs(page)).keybindings['shell.scheme'], undefined);
    step('invalid_shortcut_refused');

    // 8. Reset the override and use mod+k again.
    await page.getByLabel('Reset shortcut for Focus filter', { exact: true }).click();
    await page.waitForFunction(key => {
      const name = Object.keys(localStorage).find(candidate => candidate.endsWith(key));
      return name && !JSON.parse(localStorage[name]).keybindings?.['shell.palette'];
    }, PREFS_KEY);
    assert.deepEqual((await storedPrefs(page)).keybindings ?? {}, {});
    await settingsOverview(page);
    await settingsFilter(page).waitFor({ timeout: 5000 });
    await page.keyboard.press('ControlOrMeta+k');
    await page.keyboard.type('general');
    assert.equal(await settingsFilter(page).inputValue(), 'general');
    await page.keyboard.press('Escape');
    step('reset_restores_defaults');

    // 9. Gateway gone: Settings still opens and still edits appearance.
    const lines = readline.createInterface({ input: process.stdin })[Symbol.asyncIterator]();
    console.log('STOP_GATEWAY');
    const answer = await lines.next();
    assert.equal(answer.value, 'stopped');
    await page.getByText(/^(Disconnected|Disconnected from Aleph|Gateway disconnected)$/).first().waitFor({ timeout: 60000 });
    await settingsPage(page, 'Appearance').click();
    await choice(page, 'Scheme light').click();
    await waitSaved(page, 'light');
    assert.equal((await storedPrefs(page)).appearance.scheme, 'light');
    await page.screenshot({ path: shot('offline-settings') });
    step('settings_work_offline');
  } catch (error) {
    report.error = error.message;
    throw error;
  } finally {
    await fs.writeFile(path.join(fixture.out, 'web-report.json'), `${JSON.stringify(report, null, 2)}\n`);
    await browser.close();
  }
}

module.exports = { recordMethods, benchmark };

if (require.main === module) run(process.argv[2]).then(
  () => process.exit(0),
  (error) => {
    console.error(error);
    process.exit(1);
  },
);
