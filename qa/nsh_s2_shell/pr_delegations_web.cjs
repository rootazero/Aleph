// Exercise the packaged Panel. Only the test controller speaks over stdio.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const readline = require('node:readline');
const { chromium } = require('playwright');

async function main() {
  const [origin, out, size, scenario] = process.argv.slice(2);
  const [width, height] = size.split('x').map(Number);
  const browser = await chromium.launch({ executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH });
  const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width, height } });
  page.setDefaultTimeout(12000);
  // End the connection after the real, committed reply, before the host sees it.
  if (['lost', 'member'].includes(scenario)) await page.addInitScript(() => {
    const decode = data => JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
    window.WebSocket = class extends WebSocket {
      constructor(...args) {
        super(...args);
        this.addEventListener('message', event => {
          if (!this.lost) return;
          const frame = decode(event.data);
          if (frame.id === this.lost && frame.result?.result === 'detail') {
            event.stopImmediatePropagation();
            this.close();
            window.dropped = true;
          }
        });
      }
      send(data) {
        if (window.loseConfirmation) {
          const frame = decode(data);
          if (frame.method === 'pr.delegation.manage' && frame.params.action === 'confirm_create') {
            this.lost = frame.id;
            window.loseConfirmation = false;
          }
        }
        super.send(data);
      }
    };
  });
  const errors = [], wire = [];
  let firstSubject;
  page.on('pageerror', error => errors.push(error.message));
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const requests = new Map();
    const decode = payload => {
      assert.equal(payload.readUInt32BE(0), payload.length - 4);
      return JSON.parse(payload.subarray(4));
    };
    socket.on('framesent', ({payload}) => {
      const {id, method, params} = decode(payload);
      if (['system.hello', 'pr.delegation.manage', 'sessions.list', 'panel.capabilities.snapshot'].includes(method)) {
        requests.set(id, {method, action: params?.action});
        wire.push({method, id, action: params?.action, operation: params?.operation_id, owned: params?.owned_only});
      }
    });
    socket.on('framereceived', ({payload}) => {
      const {id, method, params, result, error} = decode(payload);
      if ((method === 'event' ? params.topic : method) === 'pr.delegation.changed') {
        assert.deepEqual(method === 'event' ? params.data : params, {});
        wire.push({changed: true});
      }
      if (!requests.has(id)) return;
      const request = requests.get(id);
      requests.delete(id);
      if (scenario === 'overlap' && request.action === 'list') {
        request.observed = result?.views?.some(row => row.details?.observation?.head === 'h1');
        request.retired = result?.views?.length === 2 && result.views.every(row => row.phase === 'revoked');
      }
      if (request.method === 'system.hello') {
        firstSubject ??= result?.subject;
        request.sameSubject = !!result?.subject && firstSubject === result.subject;
      }
      if (request.method === 'panel.capabilities.snapshot') {
        assert.ok(Array.isArray(result?.declarations));
        request.capability = result.pr_delegation_available === undefined ? false : result.pr_delegation_available;
        assert.equal(typeof request.capability, 'boolean');
      }
      wire.push({reply: id, ...request, subject: !!result?.subject, result: result?.result,
        reason: result?.reason, code: error?.code});
    });
  });
  let mark;
  const label = name => page.getByLabel(name, {exact: true});
  const text = name => page.getByText(name, {exact: true});
  const element = name => / tab$|页签$|^Preset |^预置 /.test(name) ? label(name) : text(name).first();
  const shot = async name => {
    await page.screenshot({path: path.join(out, name + '.png')});
    await fs.writeFile(path.join(out, name + '.txt'), await page.locator('body').ariaSnapshot());
  };
  const commands = {
    async pair(ticket) {
      await page.goto(`${origin}/v1/panel/#/dashboard/tasks`);
      await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
      await text('Pair with ticket').click();
    },
    shot,
    capability() { return wire.find(row => 'capability' in row)?.capability; },
    async press(name) { await element(name).click(); },
    async wait(name) { await element(name).waitFor(); },
    async absent(name) { assert.equal(await element(name).count(), 0); },
    async session() { await page.getByLabel(/^(Delegation session|委托会话) .+/).click(); },
    async fill(name, value) { await page.getByRole('textbox', {name, exact: true}).fill(value); },
    async lose() { await page.evaluate(() => { window.loseConfirmation = true; }); },
    async disconnected() {
      await text('Reconnect').waitFor();
      assert.equal(await page.evaluate(() => window.dropped), true);
      wire.push({disconnect: true});
    },
    async changeUser(ticket) {
      const context = page.context();
      await context.clearCookies();
      const response = await context.request.post(`${origin}/v1/session`, {
        headers: {Origin: origin}, data: {bootstrap_ticket: ticket},
      });
      assert.equal(response.status(), 204);
    },
    async reconnect() {
      await text('Reconnect').click();
      const tab = label('PR delegations tab');
      await tab.or(label('Open scheduled jobs')).first().waitFor();
      if (!await tab.isVisible()) await label('Open scheduled jobs').click();
      await tab.click();
    },
    async focus(id) {
      const back = page.getByRole('button', {name: 'Back to task list'});
      if (width === 390) {
        await back.focus();
        await page.keyboard.press('Enter');
        const name = `Open PR delegation ${id}`;
        await page.waitForFunction(name => document.activeElement?.getAttribute('aria-label') === name, name);
        await shot('focus');
        await page.keyboard.press('Enter');
        await back.waitFor();
      }
    },
    async mark() {
      await text('Checking delegations…').waitFor({state: 'hidden'});
      mark = wire.length;
    },
    async retired() {
      if (!wire.some(row => row.retired)) return false;
      await text('Checking delegations…').waitFor({state: 'hidden'});
      return true;
    },
    observed() {
      const delta = wire.slice(mark);
      const event = delta.findIndex(row => row.changed);
      return event >= 0 && delta.slice(event).some(row => row.observed);
    },
    changed() {
      const delta = wire.slice(mark);
      const event = delta.findIndex(row => row.changed);
      assert.ok(event >= 0 && delta.slice(event).some(row => row.action === 'get' && row.result === 'detail'));
    },
  };
  try {
    for await (const line of readline.createInterface({input: process.stdin})) {
      const [action, ...args] = JSON.parse(line);
      const result = await commands[action](...args);
      console.log(JSON.stringify({result}));
    }
    assert.deepEqual(errors, []);
  } catch (error) {
    await shot('failure').catch(() => {});
    throw error;
  } finally {
    await fs.writeFile(path.join(out, 'wire.json'), JSON.stringify({wire, errors}, null, 2));
    await browser.close();
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
