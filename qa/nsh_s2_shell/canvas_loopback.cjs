const { readFileSync } = require('node:fs');
const assert = require('node:assert/strict');
const { chromium, expect } = require('@playwright/test');

async function main() {
  const { origin } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome' });
  const context = await browser.newContext({ viewport: { width: 1100, height: 800 } });
  const page = await context.newPage();
  const calls = [];
  const errors = [];
  const assets = [];
  function observe(view) {
    view.on('pageerror', error => errors.push(error.message));
    view.on('request', request => assets.push(new URL(request.url()).pathname));
    view.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/v1/ws') return;
      const pending = new Map();
      socket.on('framesent', ({ payload }) => {
        if (!Buffer.isBuffer(payload)) return;
        const call = JSON.parse(payload.subarray(4));
        call.view = view;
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
  }
  observe(page);
  const button = (name, view = page) => view.getByRole('button', { name, exact: true });
  const title = 'NSH editor effect';
  const mutations = (view = page) => calls.filter(call => call.view === view && call.method === 'canvas.apply' && call.reply?.result);
  const mountedCanvas = async (view = page) => {
    await button('Open Canvas library', view).click();
    await button(`Open canvas ${title}`, view).click();
    await expect(button('Add rectangle', view)).toBeEnabled();
    await expect(view.getByLabel('Canvas drawing')).toBeVisible();
  };
  try {
    await page.goto(`${origin}/v1/panel/#/chat`);
    await button('Open Canvas library').click();
    await button('New canvas').click();
    await page.getByRole('textbox', { name: 'Canvas title', exact: true }).fill(title);
    await button('Save canvas title').click();
    await button(`Open canvas ${title}`).click();
    await expect(button('Add rectangle')).toBeEnabled();
    await expect(page.getByLabel('Canvas drawing')).toBeVisible();
    await button('Add rectangle').click();
    await expect.poll(() => mutations().length).toBe(1);
    await button('Undo').click();
    await expect.poll(() => mutations().length).toBe(2);
    await button('Redo').click();
    await expect.poll(() => mutations().length).toBe(3);
    await page.reload();
    await mountedCanvas();
    const last = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
    assert.equal(last.reply.result.canvas.title, title);
    assert.equal(last.reply.result.canvas.shapes.length, 1);

    const peer = await context.newPage();
    observe(peer);
    await peer.goto(`${origin}/v1/panel/#/chat`);
    await mountedCanvas(peer);
    await button('Add rectangle', peer).click();
    await expect.poll(() => mutations(peer).length).toBe(1);
    await button('Add rectangle').click();
    await expect.poll(() => mutations().length).toBe(4);
    const conflict = calls.find(call => call.method === 'canvas.apply' && call.reply?.error);
    assert(conflict, 'Concurrent edit should reach the Core revision fence');
    assert.equal(mutations().at(-1).params.base_revision, conflict.params.base_revision + 1);
    await peer.close();
    await page.reload();
    await mountedCanvas();
    const reopened = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
    assert.equal(reopened.reply.result.canvas.shapes.length, 3);
    assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ created: true, shapeCountAfterReload: 3, undo: true, redo: true, concurrentRevisionRecovered: true, applied: mutations().length, legacyAssets: 0 }));
  } catch (error) {
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1600));
    console.error('Canvas calls:', calls.filter(call => call.method?.startsWith('canvas.')).map(call => [call.method, call.reply?.error]));
    console.error('Browser errors:', errors);
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
