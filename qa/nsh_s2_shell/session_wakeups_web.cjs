// Drives the packaged Scheduled Jobs Panel against an isolated, paired Gateway.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const { chromium } = require('playwright');

async function main() {
  const [origin, session, out] = process.argv.slice(2);
  let ticket = '';
  for await (const chunk of process.stdin) ticket += chunk.toString('utf8');
  const executablePath = process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined;
  const browser = await chromium.launch({ executablePath });
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  page.setDefaultTimeout(15000);
  const requests = new Map();
  const results = [];
  const choices = [];
  const notifications = [];
  const decode = (payload) => {
    assert.ok(Buffer.isBuffer(payload) && payload.length >= 4);
    assert.equal(payload.readUInt32BE(0), payload.length - 4);
    return JSON.parse(payload.subarray(4).toString('utf8'));
  };
  page.on('websocket', (socket) => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    socket.on('framesent', ({ payload }) => {
      const frame = decode(payload);
      if (frame.method === 'loop.wakeup.manage' ||
          (frame.method === 'sessions.list' && frame.params?.owned_only === true)) {
        requests.set(frame.id, { method: frame.method, params: frame.params });
      }
    });
    socket.on('framereceived', ({ payload }) => {
      const frame = decode(payload);
      if (frame.method === 'loop.wakeup.changed') notifications.push(frame.params);
      if (frame.method === 'event' && frame.params?.topic === 'loop.wakeup.changed') {
        notifications.push(frame.params.data);
      }
      const pending = requests.get(frame.id);
      if (pending) {
        requests.delete(frame.id);
        const result = { request: pending.params, reply: frame.result ?? frame.error };
        if (pending.method === 'sessions.list') choices.push(result);
        else results.push(result);
      }
    });
  });
  const label = (name) => page.getByLabel(name, { exact: true });
  const shown = (name) => page.getByText(name, { exact: true });
  const click = (name) => shown(name).click();
  const status = (name) => shown(`Status · ${name}`).waitFor();
  try {
    await page.goto(`${origin}/v1/panel/#/dashboard/tasks`);
    await page.getByPlaceholder('Pairing ticket or device token').fill(ticket.trim());
    await click('Pair with ticket');
    await label('Session wakeups tab').click();
    await click('New session wakeup');
    await page.getByLabel(/^Wakeup session .+/).click();
    await label('Session wakeup prompt').fill('QA browser-managed wakeup');
    await label('Wakeup interval').fill('1h');
    await click('Create session wakeup');
    await page.getByLabel(/^Open session wakeup .+/).click();
    await shown(`Target session · ${session}`).waitFor();
    await status('active');
    await page.screenshot({ path: path.join(out, 'panel-session-wakeup.png') });
    await click('Pause session wakeup');
    await status('paused');
    await click('Resume session wakeup');
    await status('active');
    const editedPrompt = 'QA browser-edited wakeup';
    await click('Edit session wakeup');
    await label('Session wakeup prompt').fill(editedPrompt);
    await click('Save session wakeup');
    await shown('Session wakeup updated.').waitFor();
    await page.getByLabel(/^Open session wakeup .+/).click();
    await shown(editedPrompt).waitFor();
    const back = shown('Back to task list');
    if (await back.isVisible()) {
      await back.click();
      await click('Refresh session wakeups');
      await page.getByLabel(/^Open session wakeup .+/).click();
    } else {
      await click('Refresh session wakeups');
    }
    await shown(editedPrompt).waitFor();
    await click('Stop session wakeup');
    await status('stopped');
    assert.deepEqual(results.map(({ request }) => request.action),
      ['start', 'pause', 'resume', 'update', 'stop']);
    assert.equal(results.find(({ request }) => request.action === 'update').reply.row.prompt, editedPrompt);
    const key = results[0].reply.row.key;
    assert.equal(key.session_id, session);
    const idempotencyKeys = new Set();
    for (const { request, reply } of results) {
      assert.ok(reply.success, JSON.stringify(reply));
      assert.deepEqual(reply.row.key, key);
      assert.equal(request.session, session);
      assert.match(request.idempotency_key, /^[0-9a-f-]{36}$/i);
      idempotencyKeys.add(request.idempotency_key);
    }
    assert.equal(idempotencyKeys.size, results.length);
    assert.deepEqual(choices.at(-1).reply.sessions.map(({ key }) => key), [session]);
    assert.ok(notifications.length > 0, 'Expected a session wakeup change notification');
    assert.ok(notifications.every(({ session_key }) => session_key === session));
  } catch (error) {
    await page.screenshot({ path: path.join(out, 'panel-session-wakeup-failure.png') }).catch(() => {});
    throw error;
  } finally {
    await fs.writeFile(path.join(out, 'panel-session-wakeup-wire.json'),
      JSON.stringify({ results, choices, notifications }, null, 2) + '\n');
    await browser.close();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
