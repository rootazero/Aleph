const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { chromium, expect } = require('@playwright/test');

async function main() {
  const fixture = JSON.parse(readFileSync(0, 'utf8'));
  const { origin } = fixture;
  const browser = await chromium.launch({ channel: 'chrome',
    args: fixture.spki ? [`--ignore-certificate-errors-spki-list=${fixture.spki}`] : [] });
  const context = await browser.newContext({ viewport: { width: fixture.width, height: 800 } });
  const page = await context.newPage();
  const calls = [];
  const errors = [];
  const requests = [];
  const lifecycle = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => requests.push(request.url()));
  page.on('console', message => {
    if (['fixture mounted', 'fixture unmounted'].includes(message.text())) lifecycle.push(message.text());
    if (message.type() === 'error') errors.push(message.text());
  });
  const observe = (observed, records) => observed.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const call = JSON.parse(payload.subarray(4));
      pending.set(call.id, call);
      records.push(call);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      const call = pending.get(reply.id);
      if (call) call.reply = reply;
    });
  });
  observe(page, calls);
  const managementCalls = [];
  try {
    await page.goto(`${origin}/panel/community-live/fixture`);
    assert.equal(page.url(), `${origin}/v1/panel/#/panel/community-live/fixture`);
    if (fixture.ticket) {
      await page.getByRole('textbox', { name: 'Pairing ticket or device token' }).fill(fixture.ticket);
      await page.getByRole('button', { name: 'Pair with ticket', exact: true }).click();
    }
    const view = page.frameLocator('iframe[sandbox]');
    await expect(view.getByText('Verified community render')).toBeVisible({ timeout: 35000 });
    await expect(view.getByText('Scoped bridge verified')).toBeVisible();
    const input = view.getByRole('textbox', { name: 'Community input' });
    await input.click();
    await expect(input).toBeFocused();
    await page.keyboard.type('Panel keyboard input');
    await expect(input).toHaveValue('Panel keyboard input');
    const reads = calls.filter(call => call.method === 'panel.module.get' && call.reply?.result);
    assert.deepEqual(reads.map(call => call.params.offset), Array.from({ length: 6 }, (_, i) => i * 48 * 1024));
    assert.equal(reads.at(-1).reply.result.next_offset, reads.at(-1).reply.result.size);
    assert.equal(calls.filter(call => call.method === 'sessions.list' && call.reply?.result).length >= 1, true);
    assert.equal(calls.some(call => call.method === 'health'), false);
    assert.equal(await page.locator('iframe[sandbox]').evaluate(frame => frame.contentDocument), null);
    const released = async expected => {
      await expect(page.locator('iframe[sandbox]')).toHaveCount(0);
      await expect.poll(() => lifecycle).toEqual(expected);
      // The route refresh runs every two seconds while the community module is mounted.
      const snapshots = calls.filter(call => call.method === 'panel.capabilities.snapshot').length;
      await new Promise(resolve => setTimeout(resolve, 2250));
      assert.equal(calls.filter(call => call.method === 'panel.capabilities.snapshot').length, snapshots);
    };
    let memberScoped = false;
    if (fixture.memberTicket) {
      const memberContext = await browser.newContext({ viewport: { width: fixture.width, height: 800 } });
      try {
        const member = await memberContext.newPage();
        const memberCalls = [];
        observe(member, memberCalls);
        await member.goto(`${origin}/panel/community-live/fixture`);
        await member.getByRole('textbox', { name: 'Pairing ticket or device token' }).fill(fixture.memberTicket);
        await member.getByRole('button', { name: 'Pair with ticket', exact: true }).click();
        await expect(member.frameLocator('iframe[sandbox]').getByText('Scoped bridge verified')).toBeVisible();
        assert(memberCalls.some(call => call.method === 'sessions.list' && call.reply?.result));
        await member.goto(`${origin}/v1/panel/#/extensions`);
        await expect.poll(() => memberCalls.find(call => call.method === 'extensions.installed')?.reply?.error?.message)
          .toMatch(/operator privileges/i);
        await expect(member.getByRole('button', { name: 'Disable Community fixture' })).toHaveCount(0);
        memberScoped = true;
      } finally {
        await memberContext.close();
      }
    }
    if (fixture.lifecycle) {
      const management = await context.newPage();
      observe(management, managementCalls);
      const action = name => management.getByRole('button', { name, exact: true });
      await management.goto(`${origin}/v1/panel/#/extensions`);
      await action('Disable Community fixture').click();
      await action('Enable Community fixture').waitFor();
      await released(['fixture mounted', 'fixture unmounted']);
      await action('Enable Community fixture').click();
      await action('Disable Community fixture').waitFor();
      await page.goto(`${origin}/panel/community-live/fixture`);
      await expect(view.getByText('Verified community render')).toBeVisible();
      await action('Remove Community fixture').click();
      await action('Confirm removal').click();
      await expect.poll(() => managementCalls.find(call => call.method === 'extensions.uninstall')?.reply?.result?.ok).toBe(true);
      await expect(action('Remove Community fixture')).toHaveCount(0);
      await released(['fixture mounted', 'fixture unmounted', 'fixture mounted', 'fixture unmounted']);
      await management.close();
    } else {
      if (fixture.width === 390) {
        await page.goto(`${origin}/v1/panel/#/chat`);
      } else {
        await page.getByLabel('Open Chat', { exact: true }).click();
      }
      await expect(page.getByPlaceholder('Message Aleph')).toBeVisible();
      await released(['fixture mounted', 'fixture unmounted']);
    }
    assert(requests.some(url => /\/nsh\.[\w-]+\.wasm$/.test(new URL(url).pathname)));
    assert(!requests.some(url => /aleph_panel_bg\.wasm|panel_loader\.js/.test(url)));
    console.log(JSON.stringify({ loaded: true, scoped: true, keyboard: true, chunks: reads.length, lifecycle,
      lifecycleFromCore: fixture.lifecycle, memberScoped, errors }));
  } catch (error) {
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1800));
    console.error('Frames:', page.frames().map(frame => frame.url()));
    console.error('Calls:', calls.map(call => [call.method, call.reply?.error?.message]));
    console.error('Errors:', errors.slice(0, 20));
    console.error('Management RPC:', managementCalls.map(call => [call.method, call.reply?.error?.message]));
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
