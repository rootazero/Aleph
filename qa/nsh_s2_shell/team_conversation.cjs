const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { chromium, expect } = require('@playwright/test');

async function main() {
  const { origin } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome' });
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  const calls = [];
  const events = [];
  const resources = [];
  page.on('request', request => resources.push(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const entry = JSON.parse(payload.subarray(4));
      pending.set(entry.id, entry);
      calls.push(entry);
    });
    socket.on('framereceived', ({ payload }) => {
      if (!Buffer.isBuffer(payload)) return;
      const reply = JSON.parse(payload.subarray(4));
      if (reply.method === 'event') events.push(reply.params);
      const entry = pending.get(reply.id);
      if (entry) entry.reply = reply;
    });
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const search = page.getByRole('textbox', { name: 'Search conversations', exact: true });
  const composer = page.getByRole('textbox', { name: 'Message team', exact: true });
  const message = 'A durable NSH team message';
  const cobalt = 'team.nsh.cobalt';
  const juniper = 'team.nsh.juniper';
  const openTeam = async name => {
    await button('Team conversations').click();
    await button(`${name} team fixture`).click();
    await expect(composer).toBeVisible();
  };
  try {
    await page.goto(`${origin}/v1/panel/#/chat`);
    await button('Team conversations').click();
    await expect(button('Cobalt team fixture')).toBeVisible();
    await expect(button('Juniper team fixture')).toBeVisible();
    await expect(button('Unshared team fixture')).toHaveCount(0);
    await search.fill('cobalt');
    await expect(button('Juniper team fixture')).toHaveCount(0);
    await button('Cobalt team fixture').click();
    await expect(page.getByText('No team messages yet', { exact: true })).toBeVisible();
    await composer.fill(message);
    await button('Send to team').click();
    await expect(page.getByText(message, { exact: true })).toBeVisible();
    const send = calls.find(call => call.method === 'teams.chat.send');
    assert.equal(send.params.team_id, cobalt);
    assert.ok(send.reply?.result?.message_id);
    await expect.poll(() => events.some(event => event.topic === `team.${cobalt}.message`)).toBe(true);
    await button('Back to conversation').click();
    await openTeam('Juniper');
    await expect(page.getByText('No team messages yet', { exact: true })).toBeVisible();
    await expect(page.getByText(message, { exact: true })).toHaveCount(0);
    assert(calls.some(call => call.method === 'teams.chat.history' && call.params.team_id === juniper && call.reply?.result));
    await page.reload();
    await openTeam('Cobalt');
    await expect(page.getByText(message, { exact: true })).toBeVisible();
    assert.equal(calls.filter(call => call.method === 'teams.chat.send').length, 1);
    assert(resources.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!resources.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    console.log(JSON.stringify({ sent: true, liveEvent: true, separateHistory: true, durableReload: true, foreignAbsent: true }));
  } catch (error) {
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1800));
    console.error('Team replies:', calls.filter(call => call.method?.startsWith('teams.')).map(call => [call.method, call.reply?.error]));
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
