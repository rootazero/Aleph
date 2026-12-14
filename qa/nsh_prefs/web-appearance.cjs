// Run from appearance_live.py against its isolated loopback Core and an empty browser profile.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require('playwright');

async function run(port, out) {
  const browser = await chromium.launch({ executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined });
  try {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 1170, height: 820 } });
    const editor = page.getByPlaceholder('Message Aleph').first();
    const appearance = () => page.evaluate(() => {
      const key = Object.keys(localStorage).find(k => k.endsWith('aleph.panel.prefs.v1'));
      return key && JSON.parse(localStorage[key]).appearance;
    });
    const submit = async (line, result) => {
      await editor.fill(line);
      await editor.press('Enter');
      await page.getByText(result, { exact: false }).last().waitFor();
    };
    await page.goto(`http://127.0.0.1:${Number(port)}/v1/panel/#/chat`);
    await submit('/config font desktop size 20', '20 pt');
    await submit('/config font panel family "Noto Sans CJK SC"', 'Noto Sans CJK SC');
    await submit('/config theme desktop dark', 'theme dark');
    const saved = await appearance();
    assert.equal(saved.fontFamily, 'Noto Sans CJK SC');
    assert.equal(saved.fontSize, 20);
    assert.equal(saved.scheme, 'dark');
    await page.screenshot({ path: path.join(out, 'wide.png') });
    await submit('/config theme tui amber', 'TUI requires a local Desktop connection');
    assert.deepEqual(await appearance(), saved);
    await page.reload();
    await submit('/config', '20 pt');
    assert.deepEqual(await appearance(), saved);
    assert.match(await editor.evaluate(el => getComputedStyle(el).fontFamily), /Noto Sans CJK SC/);
    await page.setViewportSize({ width: 390, height: 800 });
    await page.getByText('Sessions', { exact: true }).last().waitFor();
    await page.screenshot({ path: path.join(out, 'narrow.png') });
    const permissions = page.getByText('Execution permissions · Default', { exact: true }).last();
    const bounds = await permissions.boundingBox();
    assert.ok(bounds && bounds.x + bounds.width <= 390, JSON.stringify(bounds));
    assert.equal(await page.getByText('Open workspace', { exact: true }).isVisible(), false);
    await submit('/config font desktop reset', 'font system');
    const reset = await appearance();
    assert.ok(!reset.fontFamily && !reset.fontSize && reset.scheme === 'dark');
    console.log(JSON.stringify({ chromium: browser.version(), permissions: bounds, browserRestored: true }));
  } finally {
    await browser.close();
  }
}

run(...process.argv.slice(2)).catch(error => { console.error(error); process.exitCode = 1; });
