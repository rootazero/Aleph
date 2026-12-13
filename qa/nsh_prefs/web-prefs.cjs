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
const { chromium } = require('playwright');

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
const selected = (page, scheme) => page.getByText(scheme === 'light' ? 'Light ✓' : 'Dark ✓', { exact: true }).first();

async function waitSaved(page, scheme) {
  await page.waitForFunction(([key, target]) => {
    const name = Object.keys(localStorage).find(candidate => candidate.endsWith(key));
    return name && JSON.parse(localStorage[name]).appearance.scheme === target;
  }, [PREFS_KEY, scheme], { timeout: 5000 });
}

async function benchmark(page, fixture, report) {
  report.records = [];
  await page.evaluate(() => { location.hash = '#/settings/appearance'; });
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
            await selected(page, row.scheme).waitFor({ timeout: 5000 });
            if (operation === 'paint') {
              await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
            }
          }
        }
      } catch (error) {
        row.error = error.message;
      }
      row.milliseconds = performance.now() - started;
      report.records.push(row);
      if (!row.error && operation !== 'preference_read') await waitSaved(page, row.scheme);
    }
  }
}

async function run(fixturePath) {
  const fixture = JSON.parse(await fs.readFile(fixturePath, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const lines = readline.createInterface({ input: process.stdin })[Symbol.asyncIterator]();
  const publicKey = new X509Certificate(fixture.certificate).publicKey;
  const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`],
  });
  const report = { console: [], steps: [], chromium: browser.version() };
  const shot = (name) => path.join(fixture.out, `web-${name}.png`);
  const step = (name, detail = {}) => {
    report.steps.push({ name, ...detail });
    console.log(`step ${name}`);
  };
  try {
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1100, height: 760 } });
    const page = await context.newPage();
    page.on('console', (message) => {
      if (message.type() === 'error' || message.type() === 'warning') {
        report.console.push(`${message.type()}: ${message.text()}`);
      }
    });

    // 1. Pair; the two-column shell shows the menu and Settings.
    await page.goto(`${fixture.origin}/v1/panel/`);
    await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.ticket);
    await page.getByText('Pair with ticket').click();
    await page.getByText('Gateway: healthy').waitFor({ timeout: 30000 });
    if (fixture.mode === 'baseline' || fixture.mode === 'bench') return await benchmark(page, fixture, report);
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
    await page.getByText('Large ✓').waitFor({ timeout: 5000 });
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
    await page.getByText('Large ✓').waitFor({ timeout: 30000 });
    assert.deepEqual((await storedPrefs(page)).appearance, edited.appearance);
    assert.equal(await rootFontSize(page), '20px');
    await page.screenshot({ path: shot('appearance-restored') });
    step('appearance_restored_after_reload');

    // 4. mod+k focuses the Settings filter and the matching page is still clickable.
    await settingsOverview(page);
    await settingsFilter(page).waitFor({ timeout: 5000 });
    await page.keyboard.press('Meta+k');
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
    await page.keyboard.press('Meta+k');
    await page.keyboard.type('x');
    assert.equal(await settingsFilter(page).inputValue(), '');
    await page.keyboard.press('Meta+j');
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
    await page.keyboard.press('Meta+k');
    await page.keyboard.type('general');
    assert.equal(await settingsFilter(page).inputValue(), 'general');
    await page.keyboard.press('Escape');
    step('reset_restores_defaults');

    // 9. Gateway gone: Settings still opens and still edits appearance.
    console.log('STOP_GATEWAY');
    const answer = await lines.next();
    assert.equal(answer.value, 'stopped');
    await page.getByText('Gateway disconnected', { exact: true }).first().waitFor({ timeout: 60000 });
    await settingsPage(page, 'Appearance').click();
    await choice(page, 'Scheme light').click();
    await waitSaved(page, 'light');
    assert.equal((await storedPrefs(page)).appearance.scheme, 'light');
    await page.screenshot({ path: shot('offline-settings') });
    step('settings_work_offline');
  } finally {
    await fs.writeFile(path.join(fixture.out, 'web-report.json'), `${JSON.stringify(report, null, 2)}\n`);
    await browser.close();
  }
}

run(process.argv[2]).then(
  () => process.exit(0),
  (error) => {
    console.error(error);
    process.exit(1);
  },
);
