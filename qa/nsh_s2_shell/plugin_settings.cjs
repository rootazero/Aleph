const assert = require('node:assert/strict');
const { readFileSync, writeFileSync } = require('node:fs');
const { chromium, expect } = require('@playwright/test');

async function main() {
  const fixture = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome', args: [`--ignore-certificate-errors-spki-list=${fixture.spki}`] });
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  const requests = [];
  const calls = [];
  const errors = [];
  page.on('request', request => requests.push(new URL(request.url()).pathname));
  page.on('pageerror', error => errors.push(error.message));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const call = JSON.parse(payload.subarray(4));
      if (!/^plugins?\./.test(call.method)) return;
      pending.set(call.id, call);
      calls.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) call.reply = reply;
    });
  });
  const name = 'qa-panel-plugin';
  const market = 'qa-panel-market';
  const button = name => page.getByRole('button', { name, exact: true });
  const input = name => page.getByRole('textbox', { name, exact: true });
  const last = method => calls.filter(call => call.method === method).at(-1);
  const saved = () => last('plugins.list')?.reply?.result?.plugins?.find(plugin => plugin.name === name);
  const waitOk = method => expect.poll(() => last(method)?.reply?.result?.ok).toBe(true);
  try {
    const url = new URL('/settings/plugins', fixture.origin);
    url.searchParams.set('bt', fixture.ticket);
    await page.goto(url.href);
    await expect(page).toHaveURL(`${fixture.origin}/v1/panel/#/settings/plugins`);
    await expect(page.getByText('Plugins and marketplaces', { exact: true })).toBeVisible({ timeout: 25_000 });
    await input('Marketplace source').fill(fixture.market);
    await button('Add marketplace').click();
    await waitOk('plugin.marketplace.add');
    await expect(button(`Sync marketplace ${market}`)).toBeEnabled();
    await button(`Sync marketplace ${market}`).click();
    await waitOk('plugin.marketplace.update');
    await input('Search marketplace plugins').fill(name);
    await button('Search marketplaces').click();
    await expect(button(`Install plugin ${name} from ${market}`)).toBeEnabled();
    await button(`Install plugin ${name} from ${market}`).click();
    await button('Cancel').click();
    assert.equal(last('plugin.marketplace.install'), undefined);
    await button(`Install plugin ${name} from ${market}`).click();
    await button('Confirm plugin change').click();
    await waitOk('plugin.marketplace.install');
    await expect.poll(() => saved()?.version).toBe('1.0.0');

    writeFileSync(fixture.manifest, readFileSync(fixture.manifest, 'utf8').replace('version = "1.0.0"', 'version = "2.0.0"'));
    const index = JSON.parse(readFileSync(fixture.index, 'utf8'));
    index.plugins[0].version = '2.0.0';
    writeFileSync(fixture.index, JSON.stringify(index));
    await expect(button(`Sync marketplace ${market}`)).toBeEnabled();
    const previousSync = last('plugin.marketplace.update');
    await button(`Sync marketplace ${market}`).click();
    await expect.poll(() => last('plugin.marketplace.update') !== previousSync).toBe(true);
    await waitOk('plugin.marketplace.update');
    await button(`Update plugin ${name}`).click();
    await button('Confirm plugin change').click();
    await waitOk('plugin.update');
    const update = last('plugin.update');
    assert.equal(update.params.selector, 'g:qa-panel-plugin');
    assert.equal(update.reply.result.from, '1.0.0');
    assert.equal(update.reply.result.to, '2.0.0');
    assert.equal(update.reply.result.runtimeError, null);
    await expect.poll(() => saved()?.version).toBe('2.0.0');

    await page.reload();
    await expect(button(`Update plugin ${name}`)).toBeVisible();
    await expect.poll(() => saved()?.version).toBe('2.0.0');
    assert(requests.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!requests.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ marketAdded: true, searched: true, installed: '1.0.0', upgraded: '2.0.0', persisted: true, legacyAssets: 0 }));
  } catch (error) {
    console.error('Plugin settings:', (await page.locator('body').innerText()).slice(0, 1600));
    console.error('Plugin responses:', calls.map(call => [call.method, call.reply?.error?.message]));
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
