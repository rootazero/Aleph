const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { chromium, expect } = require('@playwright/test');

async function main() {
  const { origin } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome' });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
    const calls = [];
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      const pending = new Map();
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const call = JSON.parse(payload.subarray(4));
        pending.set(call.id, call);
        calls.push(call);
      });
      socket.on('framereceived', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const result = JSON.parse(payload.subarray(4));
        const call = pending.get(result.id);
        if (call) call.reply = result;
      });
    });
    const button = name => page.getByRole('button', { name, exact: true });
    const lists = () => calls.filter(call => call.method === 'sessions.list' && Array.isArray(call.reply?.result?.sessions));
    const submitted = method => calls.find(call => call.method === method && call.reply?.result !== undefined);
    const query = page.getByPlaceholder('Search conversations', { exact: true });
    await page.goto(`${origin}/v1/panel/#/chat`);
    await expect(query).toBeVisible();
    const composer = page.getByPlaceholder('Message Aleph');
    await composer.fill('Retirement conversation filter fixture');
    await button('Send').click();
    await expect(button('Start new conversation')).toBeEnabled();
    await button('Refresh sessions').click();
    await expect.poll(() => lists().at(-1)?.reply.result.sessions.length ?? 0).toBeGreaterThan(0);
    const session = lists().at(-1).reply.result.sessions[0];
    const priorTitle = session.topic || session.label || session.key;
    const nextTitle = 'NSH retained conversation';
    await expect(button(`Open chat ${priorTitle}`)).toBeVisible();
    const beforeFilter = lists().length;
    await query.fill('no such fixture conversation');
    await expect(page.getByText('No matching conversations', { exact: true })).toBeVisible();
    await query.fill(priorTitle.toUpperCase());
    await expect(button(`Open chat ${priorTitle}`)).toBeVisible();
    assert.equal(lists().length, beforeFilter);
    await query.clear();
    await button(`Rename ${priorTitle}`).click();
    await page.getByRole('textbox', { name: 'Conversation title', exact: true }).fill(nextTitle);
    await button('Save conversation title').click();
    await expect(button(`Open chat ${nextTitle}`)).toBeVisible();
    assert.equal(submitted('sessions.set_topic')?.params.session_key, session.key);
    await button(`Delete ${nextTitle}`).click();
    await button('Cancel').click();
    await expect(button(`Open chat ${nextTitle}`)).toBeVisible();
    assert(!calls.some(call => call.method === 'sessions.delete'));
    await button(`Delete ${nextTitle}`).click();
    await button('Delete conversation').click();
    await expect(button(`Open chat ${nextTitle}`)).toHaveCount(0);
    assert.equal(submitted('sessions.delete')?.params.session_key, session.key);
    await page.reload();
    await expect(query).toBeVisible();
    await expect.poll(() => lists().at(-1)?.reply.result.sessions.some(row => row.key === session.key)).toBe(false);
    console.log(JSON.stringify({ localFilter: true, renamed: true, cancelPreserved: true, deletePersisted: true }));
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
