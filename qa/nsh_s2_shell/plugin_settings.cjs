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
      if (!/^(plugins?|capabilities\.settings)\./.test(call.method)) return;
      call.sentAt = performance.now();
      pending.set(call.id, call);
      calls.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) {
        call.reply = reply;
        call.receivedAt = performance.now();
        pending.delete(reply.id);
      }
    });
  });
  const name = 'qa-panel-plugin';
  const market = 'qa-panel-market';
  const second = 'qa-panel-second';
  const baseline = fixture.mode === 'baseline';
  const dialog = page.getByRole('dialog', { name: 'Install Plugin', exact: true });
  const button = (name, scope = page) => scope.getByRole('button', { name, exact: true });
  const input = (name, scope = page) => scope.getByRole('textbox', { name, exact: true });
  const installScope = baseline ? page : dialog;
  const last = method => calls.filter(call => call.method === method).at(-1);
  const saved = (id = name) => last('plugins.list')?.reply?.result?.plugins?.find(plugin => plugin.name === id);
  const waitOk = method => expect.poll(() => last(method)?.reply?.result?.ok).toBe(true);

  async function register(folder, marketplace) {
    await input('Marketplace source').fill(folder);
    await button('Add marketplace').click();
    await waitOk('plugin.marketplace.add');
    await expect(button(`Sync marketplace ${marketplace}`)).toBeEnabled();
    const previousSync = last('plugin.marketplace.update');
    await button(`Sync marketplace ${marketplace}`).click();
    await expect.poll(() => last('plugin.marketplace.update') !== previousSync).toBe(true);
    await waitOk('plugin.marketplace.update');
  }

  async function openCatalog() {
    if (baseline) return;
    await button('Install Plugin').click();
    await expect(dialog).toBeVisible();
  }

  async function search() {
    await input('Search marketplace plugins', installScope).fill(name);
    const previous = last('plugin.marketplace.browse');
    await button('Search marketplaces', installScope).click();
    await expect.poll(() => {
      const current = last('plugin.marketplace.browse');
      return current !== previous && current?.reply?.result?.plugins?.length;
    }).toBe(2);
  }

  async function remove(id) {
    const remove = baseline ? button('Remove') : button(`Remove plugin ${id}`);
    const scope = baseline ? page : page.getByRole('alertdialog', { name: `Remove ${id}?`, exact: true });
    await remove.click();
    await button('Confirm plugin change', scope).click();
    await waitOk('plugins.uninstall');
    await expect.poll(() => saved(id)).toBeUndefined();
    if (!baseline) await expect(scope).toHaveCount(0);
  }

  async function measure() {
    const timings = { route: [], browse: [], install: [] };
    async function sample(series, trial, work) {
      const start = performance.now();
      const offset = calls.length;
      await work();
      if (trial >= 5) timings[series].push({
        ms: performance.now() - start, rpc: calls.slice(offset).map(call => call.method),
        gatewayRoundTripsMs: calls.slice(offset).map(call => call.receivedAt == null ? null : call.receivedAt - call.sentAt),
      });
    }
    for (let trial = 0; trial < 35; trial++) {
      await page.evaluate(() => { location.hash = '#/settings/general'; });
      await expect(button('System language')).toBeVisible();
      await sample('route', trial, async () => {
        await page.evaluate(() => { location.hash = '#/settings/plugins'; });
        await expect(button(`Sync marketplace ${market}`)).toBeVisible();
      });
      await openCatalog();
      await input('Search marketplace plugins', installScope).fill(name);
      const offer = button(`Install plugin ${name} from ${market}`, installScope);
      if (!baseline) await expect(offer).toBeEnabled();
      const previous = last('plugin.marketplace.browse');
      await sample('browse', trial, async () => {
        await button('Search marketplaces', installScope).click();
        await expect.poll(() => {
          const current = last('plugin.marketplace.browse');
          return current !== previous && current?.params?.query === name && current?.reply?.result?.plugins?.length;
        }, { intervals: [10] }).toBe(2);
        await expect(offer).toBeEnabled();
      });
      await offer.click();
      const confirmation = button('Confirm plugin change', installScope);
      await sample('install', trial, async () => {
        await confirmation.click();
        await expect(button(`Update plugin ${name}`)).toBeVisible();
        assert.equal(saved()?.selector, `g:${name}`);
      });
      await remove(name);
    }
    return { mode: fixture.mode, warmups: 5, marketplaces: [market, second], offers: 2, query: name, timings };
  }
  try {
    const url = new URL('/settings/plugins', fixture.origin);
    url.searchParams.set('bt', fixture.ticket);
    await page.goto(url.href);
    await expect(page).toHaveURL(`${fixture.origin}/v1/panel/#/settings/plugins`);
    const route = hash => page.evaluate(hash => { location.hash = hash; }, hash);
    await route('#/settings/general');
    await page.getByRole('button', { name: /^(English|英语)$/ }).click();
    await expect(page.getByText('Language saved', { exact: true })).toBeVisible();
    await route('#/settings/plugins');
    await expect(button('Refresh plugins')).toBeVisible({ timeout: 25_000 });
    await register(fixture.market, market);
    await register(fixture.secondMarket, second);
    if (fixture.mode !== 'verify') {
      const result = await measure();
      assert.deepEqual(errors, []);
      console.log(JSON.stringify(result));
      return;
    }
    const protectedMarket = last('plugin.marketplace.list')?.reply?.result?.marketplaces?.find(row => !row.removable);
    assert(protectedMarket?.unremovable_reason);
    await expect(page.getByText(protectedMarket.unremovable_reason, { exact: true })).toBeVisible();
    await expect(button(`Remove marketplace ${protectedMarket.name}`)).toHaveCount(0);
    await expect(input('Plugin install source')).toHaveCount(0);
    await openCatalog();
    await expect(input('Plugin install source', dialog)).toBeFocused();
    await search();
    const offer = button(`Install plugin ${name} from ${market}`, dialog);
    await offer.click();
    await button('Cancel', dialog).click();
    assert.equal(last('plugin.marketplace.install'), undefined);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(button('Install Plugin')).toBeFocused();
    await openCatalog();
    await offer.click();
    await button('Confirm plugin change', dialog).click();
    await waitOk('plugin.marketplace.install');
    await expect.poll(() => saved()?.version).toBe('1.0.0');
    await expect(dialog).toHaveCount(0);
    const activation = last('capabilities.settings.list')?.reply?.result?.items?.find(item => item.id === `plugin:g:${name}`);
    assert(activation?.revision);
    await page.getByRole('switch', { name: activation.label, exact: true }).click();
    await expect.poll(() => last('capabilities.settings.set')?.reply?.result?.item?.configured_enabled)
      .toBe(!activation.configured_enabled);
    assert.equal(last('capabilities.settings.set').params.id, `plugin:g:${name}`);
    await expect.poll(() => saved()?.enabled).toBe(!activation.configured_enabled);
    await page.getByRole('switch', { name: activation.label, exact: true }).click();
    await expect.poll(() => saved()?.enabled).toBe(activation.configured_enabled);
    await openCatalog();
    await expect(dialog.getByText('Installed', { exact: true })).toBeVisible();
    await expect(button(`Install plugin ${name} from ${second}`, dialog)).toBeEnabled();
    await page.screenshot({ path: `${fixture.out}/web-install-dialog.png` });
    await input('Plugin install source', dialog).focus();
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);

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
    await page.keyboard.press('Escape');
    await expect(button('Confirm plugin change')).toHaveCount(0);
    assert.equal(last('plugin.update'), undefined);
    await button(`Update plugin ${name}`).click();
    await button('Confirm plugin change').click();
    await waitOk('plugin.update');
    const update = last('plugin.update');
    assert.equal(update.params.selector, 'g:qa-panel-plugin');
    assert.equal(update.params.marketplace, market);
    assert.equal(update.reply.result.from, '1.0.0');
    assert.equal(update.reply.result.to, '2.0.0');
    assert.equal(update.reply.result.runtimeError, null);
    await expect(page.getByText('Plugin updated.', { exact: true })).toBeVisible();
    await expect.poll(() => saved()?.version).toBe('2.0.0');

    await page.reload();
    await expect(button(`Update plugin ${name}`)).toBeVisible();
    await expect.poll(() => saved()?.version).toBe('2.0.0');
    await page.screenshot({ path: `${fixture.out}/web-plugin-inventory.png` });
    await remove(name);
    await openCatalog();
    await button(`Install plugin ${name} from ${second}`, dialog).click();
    await button('Confirm plugin change', dialog).click();
    await waitOk('plugin.marketplace.install');
    await expect.poll(() => saved('qa-panel-other')?.selector).toBe('g:qa-panel-other');
    await expect(dialog).toHaveCount(0);
    await remove('qa-panel-other');
    await openCatalog();
    const source = input('Plugin install source', dialog);
    await source.fill('qa-panel-missing');
    await source.press('Enter');
    await button('Confirm plugin change', dialog).click();
    await expect.poll(() => last('plugin.install')?.reply?.error?.message).toBeTruthy();
    await expect(source).toHaveValue('qa-panel-missing');
    await expect(dialog).toBeVisible();
    await source.fill(fixture.gitSource);
    await source.press('Enter');
    await button('Confirm plugin change', dialog).click();
    await expect.poll(() => saved('qa-panel-git')?.selector).toBe('g:qa-panel-git');
    await expect(dialog).toHaveCount(0);
    assert(requests.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!requests.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ marketplaces: 2, protectedMarket: protectedMarket.name, canceled: true, installed: '1.0.0', upgraded: '2.0.0', persisted: true, exactSecondSelector: 'g:qa-panel-other', gitSelector: 'g:qa-panel-git', activation: true, retryKeptInput: true, legacyAssets: 0 }));
  } catch (error) {
    console.error('Plugin settings:', (await page.locator('body').innerText()).slice(-2400));
    console.error('Plugin accessibility:', (await page.locator('body').ariaSnapshot()).split('\n').slice(-40).join('\n'));
    console.error('Plugin responses:', calls.map(call => [call.method, call.reply?.error?.message]));
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
