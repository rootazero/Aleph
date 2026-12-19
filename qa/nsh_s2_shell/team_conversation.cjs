const assert = require('node:assert/strict');
const { readFileSync, writeFileSync, renameSync, existsSync } = require('node:fs');
const { chromium, expect } = require('playwright/test');

async function main() {
  const { origin, ticket, spki, evidence, width = 1100 } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({
    channel: 'chrome',
    args: spki ? [`--ignore-certificate-errors-spki-list=${spki}`] : [],
  });
  const page = await browser.newPage({ viewport: { width, height: 800 } });
  page.setDefaultTimeout(10000);
  const fixture = async action => {
    const path = `${evidence}/fixture.json`;
    writeFileSync(`${path}.tmp`, JSON.stringify(action));
    renameSync(`${path}.tmp`, path);
    await expect.poll(() => existsSync(path)).toBe(false);
  };
  // Drop a committed or rejected command reply before Panel receives it.
  await page.addInitScript(() => {
    const Original = window.WebSocket;
    window.WebSocket = class extends Original {
      constructor(...args) {
        super(...args);
        if (new URL(this.url).pathname !== '/v1/ws') return;
        this.addEventListener('message', event => {
          if (!window.dropRunReply || !(event.data instanceof ArrayBuffer)) return;
          const reply = JSON.parse(new TextDecoder().decode(new Uint8Array(event.data, 4)));
          if (window.dropRunReply === 'refusal' ? reply.error?.code !== -32602 : !reply.result?.orchestration?.run_id) return;
          window.dropRunReply = false;
          event.stopImmediatePropagation();
          this.close();
        });
      }
    };
  });
  // Simulate only the Shell identity event. Gateway authorization stays unchanged.
  await page.route(/\/host\.[a-z0-9]+\.js$/, async route => {
    const response = await route.fetch();
    const source = await response.text();
    const anchor = 'player.hostEvent("aleph.connection", state);';
    assert(source.includes(anchor));
    await route.fulfill({ response, body: source.replace(anchor, `${anchor}
      window.notifyFixtureChange = team_id => player.hostEvent("aleph.event", { topic: "team.changed", data: { team_id, change: "updated" } });
      window.changeFixtureIdentity = () => player.hostEvent("aleph.connection", { ...state, subject: "fixture-other" });`) });
  });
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
  const message = '@main A durable NSH team message';
  const cobalt = 'team.nsh.cobalt';
  const juniper = 'team.nsh.juniper';
  const conversations = `${origin}/v1/panel/#/${width === 390 ? 'chat/history' : 'chat'}`;
  const listTeams = async () => {
    if (width === 390) await page.goto(conversations);
    else {
      await expect(button('Team conversations')).toBeEnabled();
      await button('Team conversations').click();
      await expect(button('Conversations')).toBeEnabled();
    }
    await expect(search).toBeVisible();
    await search.fill('');
  };
  const openTeam = async name => {
    await listTeams();
    await button(`${name} team fixture`).click();
    await expect(composer).toBeVisible();
    if (width === 390) await expect(page).toHaveURL(`${origin}/v1/panel/#/chat`);
  };
  try {
    if (ticket) {
      await page.goto(conversations);
      await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
      const exchange = page.waitForResponse(response => new URL(response.url()).pathname === '/v1/session');
      await button('Pair with ticket').click();
      assert.equal((await exchange).status(), 204);
      if (width === 390) await expect(search).toBeVisible();
      else await expect(page.getByPlaceholder('Message Aleph')).toBeVisible();
    } else {
      await page.goto(conversations);
    }
    await listTeams();
    await expect(button('Cobalt team fixture')).toBeVisible();
    await expect(button('Juniper team fixture')).toBeVisible();
    await expect(button('Unshared team fixture')).toHaveCount(0);
    await search.fill('cobalt');
    await expect(button('Juniper team fixture')).toHaveCount(0);
    await button('Cobalt team fixture').click();
    if (width === 390) await expect(page).toHaveURL(`${origin}/v1/panel/#/chat`);
    await expect(page.getByText('No team messages yet', { exact: true })).toBeVisible();
    await composer.fill('Please @m later');
    for (const _ of ' later') await composer.press('ArrowLeft');
    await expect(page.getByRole('button', { name: /^Mention .*\(@main\)$/ })).toBeVisible();
    await composer.press('Enter');
    await expect(composer).toHaveValue('Please @main later');
    assert.equal(calls.filter(call => call.method === 'teams.chat.send').length, 0);
    await composer.fill(message);
    await button('Send to team').click();
    await expect(page.getByText(message, { exact: true })).toBeVisible();
    const send = calls.find(call => call.method === 'teams.chat.send');
    assert.equal(send.params.team_id, cobalt);
    assert.equal(send.params.message, message);
    assert.ok(send.reply?.result?.message_id);
    assert.equal(send.params.request_id, send.params.idempotency_key);
    assert.ok(send.params.request_id);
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
    await page.evaluate(() => { window.dropRunReply = true; });
    await composer.fill('/swarm "Compare local release notes"');
    await composer.press('Enter');
    await expect.poll(() => calls.filter(call => call.method === 'teams.chat.send').at(-1)?.reply?.result?.orchestration?.kind).toBe('swarm');
    const receipt = calls.filter(call => call.method === 'teams.chat.send').at(-1).reply.result;
    assert.equal(receipt.run_id, null);
    assert.ok(receipt.orchestration.run_id);
    const reconnect = page.getByRole('button', { name: /^(Reconnect|重新连接)$/ });
    await expect(reconnect).toBeVisible();
    await page.screenshot({ path: `${evidence}/disconnected.png` });
    await reconnect.click();
    await openTeam('Cobalt');
    await expect.poll(() => calls.some(call => call.method === 'swarm.status' &&
      call.params.request_id === receipt.orchestration.request_id && call.reply?.result?.run_id === receipt.orchestration.run_id)).toBe(true);
    await expect(button('Refresh progress')).toBeVisible();
    await expect(button('Stop team reply')).toHaveCount(0);
    await page.screenshot({ path: `${evidence}/progress.png` });
    await fixture({ kind: 'result', run: receipt.orchestration.run_id });
    const tasks = button('Team tasks');
    await tasks.focus();
    await page.keyboard.press('Enter');
    await page.getByRole('tab', { name: 'Deliverables', exact: true }).click();
    await expect(button('Refresh deliverables')).toBeVisible();
    await expect(page.getByText('Verified local delivery', { exact: true }).last()).toBeVisible();
    await page.screenshot({ path: `${evidence}/deliverables.png` });
    await button('Close team deliverables').click();
    await expect(composer).toBeVisible();
    await expect(tasks).toBeFocused();
    await tasks.click();
    await page.getByRole('tab', { name: 'Deliverables', exact: true }).click();
    await button('View task').click();
    await expect(button('Back to tasks')).toBeVisible();
    await page.screenshot({ path: `${evidence}/task.png` });
    await button('Approve task').click();
    await expect(button('Keep task status')).toBeVisible();
    await page.getByPlaceholder('Comment (optional)').fill('Checked local delivery');
    // Let the native modal fade finish before capturing the evidence.
    await page.waitForTimeout(400);
    await page.screenshot({ path: `${evidence}/approval.png` });
    await button('Approve task').last().click();
    await expect.poll(() => calls.find(call => call.method === 'teams.workflow.approve_step' &&
      call.params.task_id === 'qa-review')?.reply?.result?.status).toBe('completed');
    await button('Close team tasks').click();
    await page.reload();
    await openTeam('Cobalt');
    await expect(button('Refresh progress')).toBeVisible();
    assert.equal(calls.filter(call => call.method === 'teams.chat.send').length, 2);
    await page.screenshot({ path: `${evidence}/restored.png` });
    const cancel = button('Cancel Swarm');
    await cancel.click();
    await button(`Confirm cancel ${receipt.orchestration.run_id}`).click();
    await expect.poll(() => calls.find(call => call.method === 'swarm.control')?.reply?.result?.run_id).toBe(receipt.orchestration.run_id);
    await expect(cancel).toHaveCount(0);
    assert.equal(calls.filter(call => call.method === 'teams.chat.cancel').length, 0);
    await page.screenshot({ path: `${evidence}/cancelled.png` });
    assert.equal(calls.filter(call => call.method === 'teams.chat.send').length, 2);

    const missing = '/workflow run missing-local-template';
    const attempts = () => calls.filter(call => call.method === 'teams.chat.send' && call.params.message === missing);
    await composer.fill(missing);
    await page.evaluate(() => { window.dropRunReply = 'refusal'; });
    await composer.press('Enter');
    await expect(reconnect).toBeVisible();
    assert.equal(attempts()[0].reply.error.code, -32602);
    await reconnect.click();
    await openTeam('Cobalt');
    const retry = button('Retry original command');
    await expect(retry).toBeEnabled();
    await retry.click();
    await expect.poll(() => attempts()[1]?.reply?.error?.code).toBe(-32602);
    assert.equal(attempts()[1].params.request_id, attempts()[0].params.request_id);
    await expect(retry).toHaveCount(0);
    await expect(composer).toHaveValue(missing);
    await expect(button('Send to team')).toBeEnabled();
    await page.screenshot({ path: `${evidence}/refused.png` });
    const revised = 'Local message after refusal';
    await composer.fill(revised);
    await composer.press('Enter');
    await expect(page.getByText(revised, { exact: true })).toBeVisible();
    await button('Back to conversation').click();
    await openTeam('Cobalt');
    await expect(page.getByText(revised, { exact: true })).toBeVisible();
    await expect(retry).toHaveCount(0);
    await expect(composer).toHaveValue('');
    await page.screenshot({ path: `${evidence}/after-refusal.png` });
    await fixture({ kind: 'revoke' });
    const start = calls.length;
    await page.evaluate(team => window.notifyFixtureChange(team), cobalt);
    await expect.poll(() => calls.slice(start).some(call => call.method === 'teams.chat.history' &&
      call.params.team_id === cobalt && [-32008, -32009].includes(call.reply?.error?.code))).toBe(true);
    await expect(composer).toHaveCount(0);
    await expect(button('Refresh progress')).toHaveCount(0);
    await expect(page.getByText('Verified local delivery', { exact: true })).toHaveCount(0);
    await page.screenshot({ path: `${evidence}/revoked.png` });
    await openTeam('Juniper');
    await expect(page.getByText('No team messages yet', { exact: true })).toBeVisible();
    await composer.fill('Account-specific draft');
    await page.screenshot({ path: `${evidence}/before-switch.png` });
    await page.evaluate(() => window.changeFixtureIdentity());
    await expect(composer).toHaveCount(0);
    await expect(page.getByText(message, { exact: true })).toHaveCount(0);
    await page.screenshot({ path: `${evidence}/identity.png` });
    await page.goto(conversations);
    await openTeam('Juniper');
    await expect(composer).toHaveValue('');
    await page.screenshot({ path: `${evidence}/after-switch.png` });
    assert.equal(calls.filter(call => call.method === 'teams.chat.send').length, 5);
    assert(resources.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!resources.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    console.log(JSON.stringify({ sent: true, liveEvent: true, separateHistory: true, durableReload: true,
      selectedMention: true, foreignAbsent: true, focusRestored: true, swarmCancelled: true, reviewed: true, refusedRetryCleared: true, disconnected: true, revoked: true, simulatedIdentity: true, paired: Boolean(ticket), width }));
  } catch (error) {
    await page.screenshot({ path: `${evidence}/failure.png` });
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1800));
    console.error('Run snapshots:', JSON.stringify(calls.filter(call => /^(swarm|workflow)\./.test(call.method)).map(call => [call.method, call.reply?.error?.code, call.reply?.result?.runs?.map(row => [row.kind, row.session, row.team_id, row.run_id])])));
    console.error('Team replies:', calls.filter(call => call.method?.startsWith('teams.')).map(call => [call.method, call.reply?.error]));
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
