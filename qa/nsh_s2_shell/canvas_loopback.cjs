const { readFileSync } = require('node:fs');
const assert = require('node:assert/strict');
const { chromium, expect } = require('@playwright/test');
const WebSocket = require('ws');

async function seedAsset(origin, data, title, kind = 'image', marks = []) {
  const socket = new WebSocket(`${origin.replace(/^http/, 'ws')}/ws`, { origin });
  let id = 0;
  async function call(method, params) {
    const request = ++id;
    const response = new Promise((resolve, reject) => {
      const receive = body => {
        const reply = JSON.parse(body);
        if (reply.id !== request) return;
        clearTimeout(timer);
        socket.off('message', receive);
        if (reply.error) reject(new Error(`${method}: ${reply.error.message}`));
        else resolve(reply.result);
      };
      const timer = setTimeout(() => {
        socket.off('message', receive);
        reject(new Error(`${method} timed out`));
      }, 5000);
      socket.on('message', receive);
    });
    socket.send(JSON.stringify({ jsonrpc: '2.0', id: request, method, params }));
    return response;
  }
  try {
    await new Promise((resolve, reject) => { socket.once('open', resolve); socket.once('error', reject); });
    const auth = await call('connect', { client_info: { name: 'canvas-asset-qa' } });
    assert.equal(auth.authorized, true);
    const { canvas } = await call('canvas.create', { title });
    const { asset_id } = await call('canvas.asset.put', {
      canvas_id: canvas.id, mime_type: kind === 'html' ? 'text/html' : 'image/png', data,
    });
    const shape = { type: kind, id: 'sample-asset', asset_id, z: 'V', x: 16, y: 16, w: 230, h: 110 };
    if (kind === 'image') Object.assign(shape, { w: 64, h: 64, natural_w: 4, natural_h: 4 });
    await call('canvas.apply', { canvas_id: canvas.id, base_revision: canvas.revision,
      ops: [shape, ...marks].map(shape => ({ op: 'upsert_shape', shape })) });
    return { assetId: asset_id, canvasId: canvas.id };
  } finally {
    socket.close();
  }
}

async function readPixel(drawing, x = 48, y = 48) {
  const png = await drawing.screenshot({ scale: 'css' });
  return decodePixel(drawing.page(), png.toString('base64'), x, y);
}

async function decodePixel(page, encoded, x, y) {
  return page.evaluate(async ({ base64, x, y }) => {
    const image = new Image();
    image.src = `data:image/png;base64,${base64}`;
    await image.decode();
    const surface = document.createElement('canvas');
    surface.width = image.width;
    surface.height = image.height;
    const context = surface.getContext('2d');
    context.drawImage(image, 0, 0);
    return [...context.getImageData(x, y, 1, 1).data];
  }, { base64: encoded, x, y });
}

async function main() {
  const { origin, image, upload, html, realtime, generate, annotate } = JSON.parse(readFileSync(0, 'utf8'));
  const browser = await chromium.launch({ channel: 'chrome' });
  const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1320, height: 800 } });
  const page = await context.newPage();
  const socketCloses = [];
  await page.addInitScript(() => {
    globalThis.alephQaSocketCloses = [];
    const NativeSocket = globalThis.WebSocket;
    globalThis.WebSocket = class extends NativeSocket {
      constructor(...args) {
        super(...args);
        this.addEventListener('close', event => globalThis.alephQaSocketCloses.push({ code: event.code, reason: event.reason }));
      }
    };
  });
  const calls = [];
  const errors = [];
  const consoleWarnings = [];
  const assets = [];
  const deliveredRevisions = [];
  let dropNextUpdate = false;
  await page.routeWebSocket(`${origin.replace(/^http/, "ws")}/v1/ws`, client => {
    const upstream = client.connectToServer();
    upstream.onMessage(payload => {
      if (Buffer.isBuffer(payload)) {
        const message = JSON.parse(payload.subarray(4));
        const update = message.method === "canvas.updated" ? message.params
          : message.method === "event" && message.params?.topic === "canvas.updated" ? message.params.data : null;
        if (update) {
          if (dropNextUpdate) { dropNextUpdate = false; return; }
          deliveredRevisions.push(update.revision);
        }
      }
      client.send(payload);
    });
  });
  function observe(view) {
    view.on('pageerror', error => errors.push(error.message));
    view.on('console', message => {
      if (['error', 'warning'].includes(message.type())) consoleWarnings.push(message.text());
    });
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
  const openCanvasWorkspace = async (view = page) => {
    await button('Open workspace', view).click();
    await view.getByRole('tablist', { name: 'Workspace views', exact: true })
      .getByRole('tab', { name: 'Canvas', exact: true }).click();
  };
  const mountedCanvas = async (view = page) => {
    await openCanvasWorkspace(view);
    await button(`Open canvas ${title}`, view).click();
    await expect(button('Add rectangle', view)).toBeEnabled();
    await expect(view.getByLabel('Canvas drawing')).toBeVisible();
  };
  try {
    if (html) {
      const markup = `<button id="count">Frame count 0</button><p id="isolation"></p><script>
        const label = document.getElementById('isolation');
        let isolated = false;
        try { void parent.document; } catch (error) { isolated = error.name === 'SecurityError'; }
        label.textContent = self.origin === 'null' && isolated ? 'Isolated Canvas content' : 'Unexpected frame origin';
        let count = 0;
        document.getElementById('count').onclick = event => event.target.textContent = 'Frame count ' + (++count);
      </script>`;
      const encoded = Buffer.from(markup, 'utf8').toString('base64');
      const { assetId, canvasId } = await seedAsset(origin, encoded, title, 'html');
      await page.goto(`${origin}/v1/panel/#/chat`);
      const content = page.frameLocator('iframe').first().frameLocator('iframe[title="Canvas HTML content"]');
      for (const entry of ['library', 'direct', 'reload']) {
        if (entry === 'library') {
          await mountedCanvas();
        } else {
          if (entry === 'direct') {
            await page.goto('about:blank');
            await page.goto(`${origin}/v1/panel/#/canvas/${canvasId}`);
          } else await page.reload();
          await expect(button('Add rectangle')).toBeEnabled();
          await expect(page.getByLabel('Canvas drawing')).toBeVisible();
          assert(calls.some(call => call.method === 'canvas.get' && call.params.canvas_id === canvasId && call.reply?.result));
        }
        try {
          await expect(content.getByText('Isolated Canvas content', { exact: true })).toBeVisible();
        } catch (error) {
          console.error(JSON.stringify({ frames: page.frames().map(frame => frame.url()),
            canvasAssetReads: calls.filter(call => call.method === 'canvas.asset.read_chunk')
              .map(call => ({ size: call.reply?.result?.size, mime: call.reply?.result?.mime_type, error: call.reply?.error })),
            htmlFrames: await page.getByLabel('Canvas HTML frame', { exact: true }).count(), consoleWarnings, errors }));
          throw error;
        }
        const chunk = calls.filter(call => call.method === 'canvas.asset.read_chunk' && call.reply?.result).at(-1);
        assert.equal(chunk.params.asset_id, assetId);
        assert.equal(chunk.reply.result.mime_type, 'text/html');
        assert.equal(chunk.reply.result.data, encoded);
        await page.getByLabel('Canvas drawing').click({ position: { x: 70, y: 54 } });
        await content.getByRole('button', { name: 'Frame count 0' }).click();
        await expect(content.getByRole('button', { name: 'Frame count 1' })).toBeVisible();
      }
      assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
      assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
      assert.deepEqual(errors, []);
      console.log(JSON.stringify({ htmlFrame: true, opaqueOrigin: true, interactiveAfterSelection: true, directUrl: true, reload: true, legacyAssets: 0 }));
      return;
    }
    if (annotate) {
      const note = { type: 'note', id: 'overlap', x: 32, y: 32, w: 24, h: 24, z: 'W', text: 'Highlight' };
      await seedAsset(origin, image, title, 'image', [note, { ...note, id: 'outside', x: 200, text: 'Outside' }]);
      await page.goto(`${origin}/v1/panel/#/chat`);
      await mountedCanvas();
      const drawing = page.getByLabel('Canvas drawing');
      await expect.poll(() => readPixel(drawing, 22, 22)).toEqual([7, 185, 74, 255]);
      await drawing.click({ position: { x: 22, y: 22 } });
      await expect(button('Use mark Outside')).toHaveCount(0);
      await button('Use mark Highlight').click();
      await button('Regenerate with annotations').click();
      await expect.poll(() => calls.some(call => call.method === 'chat.send' && call.reply?.result),
        { timeout: 15000 }).toBe(true);
      const send = calls.find(call => call.method === 'chat.send' && call.reply?.result);
      const [original, annotated] = send.params.attachments;
      assert.equal(send.params.attachments.length, 2);
      assert.equal(original.data, image);
      assert.equal(annotated.mime_type, 'image/png');
      assert.deepEqual(await decodePixel(page, annotated.data, 8, 8), [7, 185, 74, 255]);
      assert.deepEqual(await decodePixel(page, annotated.data, 34, 34), [255, 240, 174, 255]);
      const chunks = calls.filter(call => call.method === 'canvas.asset.put_chunk' && call.reply?.result);
      assert.equal(chunks.map(call => call.params.data).join(''), annotated.data);
      assert.ok(annotated.name.includes(chunks.at(-1).reply.result.asset_id));
      await expect.poll(() => readPixel(drawing, 135, 32), { timeout: 20000 }).toEqual([7, 185, 74, 255]);
      await page.reload();
      await mountedCanvas();
      const last = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
      const next = last.reply.result.canvas.shapes.find(shape => shape.type === 'image' && shape.id !== 'sample-asset');
      assert.deepEqual([next.x, next.y, next.w, next.h], [120, 16, 64, 64]);
      assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
      assert.deepEqual(errors, []);
      console.log(JSON.stringify({ annotated: true, attachments: 2, persisted: true, legacyAssets: 0 }));
      return;
    }
    if (image && !upload) {
      const { assetId } = await seedAsset(origin, image, title);
      await page.goto(`${origin}/v1/panel/#/chat`);
      await mountedCanvas();
      const chunks = () => calls.filter(call => call.method === 'canvas.asset.read_chunk' && call.reply?.result);
      await expect.poll(() => chunks().length).toBe(2);
      assert.deepEqual(chunks().map(call => call.params.offset), [0, 48 * 1024]);
      assert(chunks().every(call => call.params.asset_id === assetId));
      assert.equal(chunks().map(call => call.reply.result.data).join(''), image);
      const drawing = page.getByLabel('Canvas drawing');
      await expect.poll(() => readPixel(drawing)).toEqual([7, 185, 74, 255]);
      assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
      assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
      assert.deepEqual(errors, []);
      console.log(JSON.stringify({ imageChunks: 2, bytes: Buffer.from(image, 'base64').length,
        imageDecoded: true, legacyAssets: 0 }));
      return;
    }
    await page.goto(`${origin}/v1/panel/#/chat`);
    await openCanvasWorkspace();
    await button('New canvas').click();
    await page.getByRole('textbox', { name: 'Canvas title', exact: true }).fill(title);
    await button('Save canvas title').click();
    await button(`Open canvas ${title}`).click();
    await expect(button('Add rectangle')).toBeEnabled();
    await expect(page.getByLabel('Canvas drawing')).toBeVisible();
    if (generate) {
      await button('Add image frame').click();
      await expect.poll(() => mutations().length).toBe(1);
      const frame = mutations()[0].params.ops[0].shape;
      assert.equal(frame.type, 'ai_image_frame');
      await page.getByRole('textbox', { name: 'Image prompt', exact: true }).fill('Fixture green square');
      await button('Generate image').click();
      await expect.poll(() => mutations().length).toBe(2);
      const armed = mutations()[1].params.ops[0].shape;
      assert.deepEqual([armed.id, armed.status], [frame.id, 'pending']);
      await expect.poll(() => calls.some(call => call.method === 'chat.send' && call.reply?.result),
        { timeout: 12000 }).toBe(true);
      const drawing = page.getByLabel('Canvas drawing');
      const pixel = () => readPixel(drawing, Math.floor(frame.x + 2), Math.floor(frame.y + 2));
      await expect.poll(pixel, { timeout: 20000 }).toEqual([7, 185, 74, 255]);
      await page.reload();
      await mountedCanvas();
      const last = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
      const [shape] = last.reply.result.canvas.shapes;
      assert.equal(last.reply.result.canvas.shapes.length, 1);
      assert.equal(shape.type, 'image');
      assert.notEqual(shape.id, frame.id);
      assert.deepEqual([shape.x, shape.y, shape.w, shape.h], [frame.x, frame.y, frame.w, frame.h]);
      await expect.poll(pixel).toEqual([7, 185, 74, 255]);
      assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
      assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
      assert.deepEqual(errors, []);
      console.log(JSON.stringify({ generated: true, persisted: true, replacedFrame: frame.id, image: shape.id, legacyAssets: 0 }));
      return;
    }
    if (upload) {
      const chooser = page.waitForEvent('filechooser');
      await button('Add image').click();
      await (await chooser).setFiles({ name: 'canvas-fixture.png', mimeType: 'image/png', buffer: Buffer.from(image, 'base64') });
      await expect.poll(() => mutations().length).toBe(1);
      const chunks = calls.filter(call => call.method === 'canvas.asset.put_chunk' && call.reply?.result);
      assert.deepEqual(chunks.map(call => call.params.offset), [0, 48 * 1024]);
      assert.equal(chunks[0].reply.result.asset_id, null);
      assert.equal(chunks.map(call => call.params.data).join(''), image);
      const assetId = chunks[1].reply.result.asset_id;
      assert(assetId);
      await page.reload();
      await mountedCanvas();
      const last = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
      const [shape] = last.reply.result.canvas.shapes;
      assert.deepEqual([shape?.type, shape?.asset_id, shape?.natural_w, shape?.natural_h], ['image', assetId, 4, 4]);
      const drawing = page.getByLabel('Canvas drawing');
      await expect.poll(() => readPixel(drawing, Math.floor(shape.x + 2), Math.floor(shape.y + 2))).toEqual([7, 185, 74, 255]);
      assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
      assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
      assert.deepEqual(errors, []);
      console.log(JSON.stringify({ uploaded: true, persisted: true, chunks: chunks.length, assetId, legacyAssets: 0 }));
      return;
    }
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
    const reads = () => calls.filter(call => call.view === page && call.method === 'canvas.get' && call.reply?.result);
    const beforePeer = reads().length;
    if (!realtime) dropNextUpdate = true;
    await button('Add rectangle', peer).click();
    await expect.poll(() => mutations(peer).length).toBe(1);
    const peerRevision = mutations(peer).at(-1).reply.result.revision;
    if (realtime) {
      await expect.poll(() => deliveredRevisions).toContain(peerRevision);
      await expect(button('Add rectangle')).toBeEnabled();
      assert.equal(reads().length, beforePeer, 'A contiguous event needs no refetch');
    }
    await button('Add rectangle').click();
    await expect.poll(() => mutations().length).toBe(4);
    const conflict = calls.find(call => call.method === 'canvas.apply' && call.reply?.error);
    if (realtime) {
      assert.equal(conflict, undefined, 'A live peer update should advance the local revision before the edit');
      assert.equal(mutations().at(-1).params.base_revision, peerRevision);
      dropNextUpdate = true;
      await button('Add rectangle', peer).click();
      await expect.poll(() => mutations(peer).length).toBe(2);
      await expect.poll(() => dropNextUpdate).toBe(false);
      await button('Add rectangle', peer).click();
      await expect.poll(() => mutations(peer).length).toBe(3);
      await expect.poll(() => reads().length).toBe(beforePeer + 1);
      const readback = reads().at(-1).reply.result.canvas;
      assert.equal(readback.revision, mutations(peer).at(-1).reply.result.revision);
      assert.equal(readback.shapes.length, 5);
    } else {
      assert(conflict, 'Concurrent edit should reach the Core revision fence');
      assert.equal(mutations().at(-1).params.base_revision, conflict.params.base_revision + 1);
    }
    await peer.close();
    await page.reload();
    await mountedCanvas();
    const reopened = calls.filter(call => call.method === 'canvas.get' && call.reply?.result).at(-1);
    assert.equal(reopened.reply.result.canvas.shapes.length, realtime ? 5 : 3);
    assert(assets.some(path => /^\/v1\/panel\/nsh\..+\.wasm$/.test(path)));
    assert(!assets.some(path => /aleph_panel_bg\.wasm|panel_loader\.js/.test(path)));
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ created: true, shapeCountAfterReload: reopened.reply.result.canvas.shapes.length, undo: true, redo: true, concurrentRevisionRecovered: !realtime, realtime, applied: mutations().length, legacyAssets: 0 }));
  } catch (error) {
    console.error('Panel:', (await page.locator('body').innerText()).slice(0, 1600));
    console.error('RPCs:', calls.map(({ method, reply, params }) => [method, reply?.error?.code ?? (reply ? 'ok' : 'no reply'), JSON.stringify(params ?? {}).length]));
    socketCloses.push(...await page.evaluate(() => globalThis.alephQaSocketCloses ?? []));
    console.error('Socket closes:', socketCloses);
    console.error('Browser errors:', errors);
    throw error;
  } finally {
    await browser.close();
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
