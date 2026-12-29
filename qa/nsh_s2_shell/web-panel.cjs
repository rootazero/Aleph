// Drives the TSX Panel web package served by an isolated Gateway at /v1/panel/.
// Invoked by run.py with a fixture file; never pointed at an installed Gateway.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const https = require('node:https');
const path = require('node:path');
const { chromium } = require('playwright');
const { measureFiles, openChatView } = require('./workspace-benchmark.cjs');

const LAYOUT_PREFIX = 'aleph.panel.layout.v1';
const PANEL_PATH = '/v1/panel/';
const LOG_BOOKMARK = `${PANEL_PATH}#/dashboard/logs`;
const LOG_INFO = '2026-12-07 12:00:00.000 INFO  qa: S5 synthetic info line';
const LOG_WARNING = '2026-12-07 12:00:01.000 WARN  qa: S5 synthetic warning line';

async function layoutEntries(page) {
  return page.evaluate((prefix) => {
    const entries = {};
    for (let index = 0; index < localStorage.length; index += 1) {
      const key = localStorage.key(index);
      if (key.includes(prefix)) entries[key] = localStorage.getItem(key);
    }
    return entries;
  }, LAYOUT_PREFIX);
}

function recordRpcFrames(page, prefix, requests) {
  const prefixes = Array.isArray(prefix) ? prefix : [prefix];
  const frames = [];
  page.on('websocket', (socket) => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    const pending = new Map();
    const decode = (payload) => {
      assert.ok(Buffer.isBuffer(payload) && payload.length >= 4, 'expected a v1 binary frame');
      assert.equal(payload.readUInt32BE(0), payload.length - 4);
      return JSON.parse(payload.subarray(4).toString('utf8'));
    };
    socket.on('framesent', ({ payload }) => {
      const request = decode(payload);
      if (!prefixes.some((current) => request.method?.startsWith(current))) return;
      requests?.push(request);
      pending.set(request.id, request);
    });
    socket.on('framereceived', ({ payload }) => {
      const response = decode(payload);
      const request = pending.get(response.id);
      if (!request) return;
      pending.delete(response.id);
      frames.push({ request, response, bytes: payload.length - 4 });
    });
  });
  return frames;
}

function recordTopicFrames(page, topic) {
  const frames = [];
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/v1/ws') return;
    socket.on('framereceived', ({ payload }) => {
      assert.ok(Buffer.isBuffer(payload) && payload.length >= 4, 'expected a v1 binary frame');
      assert.equal(payload.readUInt32BE(0), payload.length - 4);
      const frame = JSON.parse(payload.subarray(4).toString('utf8'));
      if (frame.method === topic) frames.push(frame.params);
      if (frame.method === 'event' && frame.params?.topic === topic) frames.push(frame.params.data);
    });
  });
  return frames;
}

async function graphPixel(canvas, [r, g, b], margin = 0, pointerTarget = false) {
  return canvas.evaluate((element, [red, green, blue, padding, needsPointer]) => {
    const { width, height } = element;
    const context = element.getContext('2d');
    if (!context || !width || !height) return null;
    const pixels = context.getImageData(0, 0, width, height).data;
    const bounds = element.getBoundingClientRect();
    for (let i = 0; i < pixels.length; i += 4) {
      if (pixels[i] !== red || pixels[i + 1] !== green || pixels[i + 2] !== blue) continue;
      const x = (i / 4) % width;
      const y = Math.floor(i / 4 / width);
      if (x < width * padding || x >= width * (1 - padding) || y < height * padding || y >= height * (1 - padding)) continue;
      const point = { x: bounds.left + (x + 0.5) / width * bounds.width,
        y: bounds.top + (y + 0.5) / height * bounds.height };
      if (needsPointer && document.elementFromPoint(point.x, point.y) !== element) continue;
      return point;
    }
    return null;
  }, [r, g, b, margin, pointerTarget]);
}

async function sampleCanvasFrames(page, exercise) {
  await page.evaluate(() => {
    const canvas = document.querySelector('[aria-label="Memory graph"] canvas, canvas[aria-label="Memory graph"]');
    const context = canvas.getContext('2d');
    const methods = Object.fromEntries(['clearRect', 'save', 'restore', 'fill', 'stroke', 'fillText']
      .map((name) => [name, context[name]]));
    const sample = window.nebulaQaFrames = { deltas: [], draws: [], last: null, handle: 0, peakJsHeapBytes: null };
    let draw;
    let depth = 0;
    context.clearRect = function (...args) {
      draw = { started: performance.now(), fill: 0, stroke: 0, fillText: 0 };
      depth = 0;
      return methods.clearRect.apply(this, args);
    };
    context.save = function (...args) {
      if (draw) depth += 1;
      return methods.save.apply(this, args);
    };
    context.restore = function (...args) {
      const result = methods.restore.apply(this, args);
      if (draw && --depth === 0) {
        sample.draws.push({ ms: performance.now() - draw.started, fill: draw.fill, stroke: draw.stroke, fillText: draw.fillText });
        draw = null;
      }
      return result;
    };
    for (const name of ['fill', 'stroke', 'fillText']) {
      context[name] = function (...args) {
        if (draw) draw[name] += 1;
        return methods[name].apply(this, args);
      };
    }
    sample.stop = () => {
      cancelAnimationFrame(sample.handle);
      for (const name of Object.keys(methods)) delete context[name];
    };
    function tick(timestamp) {
      if (sample.last !== null) sample.deltas.push(timestamp - sample.last);
      const heapBytes = performance.memory?.usedJSHeapSize;
      if (Number.isFinite(heapBytes)) sample.peakJsHeapBytes = Math.max(sample.peakJsHeapBytes ?? 0, heapBytes);
      sample.last = timestamp;
      sample.handle = requestAnimationFrame(tick);
    }
    sample.handle = requestAnimationFrame(tick);
  });
  let measured;
  try {
    await exercise();
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  } finally {
    measured = await page.evaluate(() => {
      const { stop, deltas, draws, peakJsHeapBytes } = window.nebulaQaFrames;
      stop();
      delete window.nebulaQaFrames;
      return { deltas, draws, peakJsHeapBytes, pixelRatio: window.devicePixelRatio };
    });
  }
  const { deltas, draws, peakJsHeapBytes, pixelRatio } = measured;
  assert.ok(deltas.length >= 12, 'expected frame samples throughout the replay');
  assert.ok(draws.length > 0, 'expected actual Canvas draws throughout the replay');
  const summary = (samples) => {
    const ordered = [...samples].sort((left, right) => left - right);
    const percentile = (p) => Number(ordered[Math.ceil(ordered.length * p) - 1].toFixed(3));
    return { count: ordered.length, p50: percentile(0.50), p95: percentile(0.95), max: percentile(1) };
  };
  return { framesMs: summary(deltas), canvasReplayMs: summary(draws.map(({ ms }) => ms)),
    fills: summary(draws.map(({ fill }) => fill)), strokes: summary(draws.map(({ stroke }) => stroke)),
    textDraws: summary(draws.map(({ fillText }) => fillText)), peakJsHeapBytes, pixelRatio };
}

async function sampleZoomFrames(page) {
  return sampleCanvasFrames(page, async () => {
    for (let index = 0; index < 12; index += 1) {
      await page.getByLabel('Zoom in').click();
      await page.getByLabel('Zoom out').click();
    }
    await page.getByText('Fit graph', { exact: true }).click();
  });
}

async function sampleHoverFrames(page, canvas) {
  const star = await graphPixel(canvas, [147, 197, 253], 0.24, true);
  assert.ok(star, 'expected a visible star near the center of the viewport');
  const bounds = await canvas.boundingBox();
  const nextFrame = () => page.evaluate(() => new Promise(requestAnimationFrame));
  await page.mouse.move(bounds.x - 4, star.y);
  return sampleCanvasFrames(page, async () => {
    for (let index = 0; index < 12; index += 1) {
      await page.mouse.move(star.x, star.y);
      await nextFrame();
      await page.mouse.move(bounds.x - 4, star.y);
      await nextFrame();
    }
  });
}

async function sampleIdleDraws(canvas, ms) {
  return canvas.evaluate(async (element, duration) => {
    const context = element.getContext('2d');
    const { arc, clearRect } = context;
    const nodeFrames = [];
    let centers;
    let draws = 0;
    const started = performance.now();
    context.clearRect = function (...args) {
      draws += 1;
      centers = [];
      nodeFrames.push(centers);
      return clearRect.apply(this, args);
    };
    context.arc = function (...args) {
      centers?.push(`${args[0]},${args[1]}`);
      return arc.apply(this, args);
    };
    try {
      await new Promise((resolve) => setTimeout(resolve, duration));
      const distinctNodeFrames = new Set(nodeFrames.filter((frame) => frame.length).map((frame) => frame.join('|'))).size;
      return { elapsedMs: performance.now() - started, draws, distinctNodeFrames,
        focused: document.hasFocus(), visibility: document.visibilityState,
        reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches };
    } finally {
      delete context.arc;
      delete context.clearRect;
    }
  }, ms);
}

async function verifyNebula(page, fixture, frames, graphRequests, vaultFrames, step, shot) {
  const pairedSample = process.env.ALEPH_NEBULA_PAIRED_SAMPLE === '1';
  const motionSample = process.env.ALEPH_NEBULA_MOTION_SAMPLE === '1';
  // Pixel comparisons in the interaction replay use a stable camera and scene.
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${new URL(page.url()).origin}${PANEL_PATH}#/dashboard/memory`);
  await page.getByText(/^(Galaxy|Show graph)$/).waitFor();
  const directGalaxy = await page.getByText('Galaxy', { exact: true }).isVisible();
  assert.equal(new URL(page.url()).hash, '#/memory?view=table');
  if (fixture.nebula !== 'off') {
    const total = (fixture.nebula === 'dense' ? 502 : 102) + Number(Boolean(fixture.project_memory)) + Number(Boolean(fixture.memory_raw));
    const pageCount = page.getByText(`1–30 of ${total}`, { exact: true });
    const deadline = performance.now() + 45000;
    while (!(await pageCount.isVisible())) {
      try {
        await pageCount.waitFor({ timeout: 1500 });
      } catch (error) {
        if (error.name !== 'TimeoutError' || performance.now() >= deadline) throw error;
        await page.getByText('Refresh notes', { exact: true }).click();
      }
    }
  }
  step('memory_table_route', { hash: new URL(page.url()).hash });
  await page.setViewportSize({ width: 1200, height: 850 });
  await page.goto(`${new URL(page.url()).origin}${PANEL_PATH}#/memory`);
  const openStarted = performance.now();
  if (fixture.nebula === 'off') {
    await page.getByText('memory_unavailable').waitFor();
    assert.equal(frames.filter(({ request }) => request.method === 'graph.query').length, 1);
    step('nebula_runtime_unavailable');
    return;
  }
  const total = fixture.nebula === 'dense' ? 501 : 101;
  const overview = page.getByText(`100 of ${total} graph notes`);
  const indexingDeadline = performance.now() + 45000;
  let readyStarted = openStarted;
  let refreshes = 0;
  while (!(await overview.isVisible())) {
    try {
      await overview.waitFor({ timeout: 1500 });
    } catch (error) {
      if (error.name !== 'TimeoutError' || performance.now() >= indexingDeadline) throw error;
      readyStarted = performance.now();
      await page.getByText('Refresh graph', { exact: true }).click();
      refreshes += 1;
    }
  }
  const graph = frames.findLast(({ request, response }) => request.method === 'graph.query' && response.result?.total === total);
  assert.ok(graph);
  assert.equal(graph.response.result.nodes.length, 100);
  assert.ok(graph.response.result.nodes.every((node) => node.agent_id === 'main__u-owner'));
  const edgeCount = graph.response.result.edges.length;
  assert.ok(edgeCount >= (fixture.nebula === 'dense' ? 1200 : 90), `only ${edgeCount} edges arrived`);
  const canvas = page.locator('[aria-label="Memory graph"] canvas, canvas[aria-label="Memory graph"]');
  await canvas.waitFor();
  if (motionSample) {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    const active = await sampleIdleDraws(canvas, 1200);
    assert.equal(active.visibility, 'visible');
    assert.ok(active.focused && !active.reducedMotion);
    assert.ok(active.draws >= 2, `expected recurring ambient draws on the active graph: ${JSON.stringify(active)}`);
    const bounds = await canvas.boundingBox();
    assert.ok(bounds);
    const x = bounds.x + bounds.width * 0.4;
    const y = bounds.y + bounds.height * 0.4;
    await page.mouse.move(x, y);
    await page.mouse.down();
    let dragging;
    try {
      await page.mouse.move(x + 20, y + 10);
      await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      dragging = await sampleIdleDraws(canvas, 800);
      assert.equal(dragging.draws, 0, 'ambient draws must settle while the primary pointer owns the camera');
    } finally {
      await page.mouse.up();
    }
    await page.getByText('Reset view', { exact: true }).click();
    // Chromium headless keeps both pages visible. Drive the same NSH lifecycle listener explicitly.
    await page.evaluate(() => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    let background;
    try {
      await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      background = await sampleIdleDraws(canvas, 1200);
      assert.equal(background.visibility, 'hidden');
      assert.equal(background.draws, 0, 'ambient draws must settle when the graph goes to the background');
    } finally {
      await page.evaluate(() => {
        delete document.visibilityState;
        document.dispatchEvent(new Event('visibilitychange'));
      });
    }
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const reduced = await sampleIdleDraws(canvas, 1200);
    assert.ok(reduced.reducedMotion);
    assert.equal(reduced.draws, 0, 'ambient draws must settle with reduced motion enabled');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    const resumed = await sampleIdleDraws(canvas, 800);
    assert.ok(resumed.draws >= 2, 'ambient draws must resume after motion is enabled');
    const oldCanvas = await canvas.elementHandle();
    await page.getByText('Browse notes', { exact: true }).click();
    await canvas.waitFor({ state: 'detached' });
    let unmounted;
    try {
      unmounted = await sampleIdleDraws(oldCanvas, 800);
      assert.equal(unmounted.draws, 0, 'a detached Galaxy canvas must stop drawing');
    } finally {
      await oldCanvas.dispose();
    }
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.getByText('Galaxy', { exact: true }).click();
    await canvas.waitFor();
    step('nebula_paired_motion', { active, dragging, simulatedBackground: background, reduced, resumed, unmounted });
  }
  if (pairedSample) {
    const record = async (sample, frame) => {
      const { nodes, edges } = frame.response.result;
      const measured = await sampleZoomFrames(page);
      assert.ok(measured.fills.max <= nodes.length + 26, 'static graph redraws must bound extra halo fills');
      step(sample, { nodes: nodes.length, edges: edges.length, graphBytes: frame.bytes,
        viewport: page.viewportSize(), canvas: await canvas.boundingBox(), ...measured });
      if (process.env.ALEPH_NEBULA_HOVER_SAMPLE === '1') {
        step(`${sample}_hover`, { nodes: nodes.length, edges: edges.length, ...await sampleHoverFrames(page, canvas) });
      }
    };
    await expectGraphPixel();
    await record('nebula_paired_overview', graph);
    if (fixture.nebula === 'dense') {
      const nodeId = 'reference/nebula-000';
      await page.getByPlaceholder('Search notes').fill('nebula-000');
      await page.getByText('Search', { exact: true }).click();
      const result = page.getByRole('button').filter({ has: page.getByText('nebula-000', { exact: true }) })
        .filter({ hasText: 'main__u-owner · reference' });
      await result.click();
      await page.getByText('Personal note fixture only.', { exact: false }).first().waitFor();
      const overviewButton = page.getByText('Back to overview', { exact: true });
      if (await overviewButton.isVisible()) await overviewButton.click();
      await page.getByText('Show neighborhood', { exact: true }).click();
      await page.getByText(/^500 notes in this neighborhood/).waitFor();
      const neighborhood = frames.findLast(({ request, response }) => request.method === 'graph.query'
        && request.params.focus?.node_id === nodeId && request.params.focus.agent_id === 'main__u-owner' && response.result?.nodes.length === 500);
      assert.ok(neighborhood);
      assert.equal(neighborhood.response.result.edges.length, 4096);
      await expectGraphPixel();
      await record('nebula_paired_neighborhood', neighborhood);
    }
    return;
  }
  const density = page.getByRole('slider', { name: 'Link density' });
  await density.waitFor({ timeout: 5000 });
  assert.equal(await density.getAttribute('aria-valuemin'), '0');
  assert.equal(await density.getAttribute('aria-valuemax'), '10');
  const queriesBeforeDensity = graphRequests.filter(({ method }) => method === 'graph.query').length;
  await density.press('Home');
  assert.equal(await density.getAttribute('aria-valuenow'), '0');
  await density.press('End');
  assert.equal(await density.getAttribute('aria-valuenow'), '10');
  for (let step = 0; step < 5; step += 1) await density.press('ArrowLeft');
  assert.equal(await density.getAttribute('aria-valuenow'), '5');
  assert.equal(graphRequests.filter(({ method }) => method === 'graph.query').length, queriesBeforeDensity);
  const galaxyRow = await page.getByRole('button', { name: 'Galaxy', exact: true }).boundingBox();
  const vaultRow = await page.getByRole('button', { name: 'Browse notes', exact: true }).boundingBox();
  assert.ok(galaxyRow && vaultRow && vaultRow.y >= galaxyRow.y + galaxyRow.height,
    'Galaxy and Vault are stacked navigation rows');
  const agentSelector = page.getByRole('button', { name: /^Choose Agent:/ });
  await agentSelector.click();
  assert.equal(await agentSelector.getAttribute('aria-expanded'), 'true');
  const activeAgent = await agentSelector.getAttribute('aria-label');
  const currentAgent = page.getByRole('button', { name: activeAgent.slice('Choose Agent: '.length), exact: true });
  assert.ok(['true', '1'].includes(await currentAgent.getAttribute('aria-pressed') ?? await currentAgent.getAttribute('aria-selected')));
  await agentSelector.click();
  assert.equal(await agentSelector.getAttribute('aria-expanded'), 'false');
  await page.getByRole('button', { name: 'Memory settings', exact: true }).waitFor();
  step('nebula_sidebar_layout', { density: [0, 10], stacked: true, agentDisclosure: true });
  await expectGraphPixel();
  const readyMs = Math.round(performance.now() - readyStarted);
  if (refreshes) step('nebula_fixture_indexing', { refreshes });
  await page.screenshot({ path: shot('memory-nebula') });
  step('nebula_zoom_frame_sample', await sampleZoomFrames(page));
  if (directGalaxy) {
    const snapshot = () => canvas.evaluate(element => element.toDataURL());
    const beforePan = await graphPixel(canvas, [0x93, 0xc5, 0xfd], 0.2);
    assert.ok(beforePan, 'the fitted graph must have an interior node');
    await page.mouse.move(beforePan.x, beforePan.y);
    await page.mouse.down({ button: 'middle' });
    await page.mouse.move(beforePan.x + 23, beforePan.y + 12);
    await page.mouse.up({ button: 'middle' });
    await waitForGraphPaint();
    const afterPan = await graphPixel(canvas, [0x93, 0xc5, 0xfd], 0.2);
    assert.ok(afterPan && (afterPan.x !== beforePan.x || afterPan.y !== beforePan.y),
      'one middle-button movement must move the painted graph');
    const middlePanned = await snapshot();
    await page.getByText('Fit graph', { exact: true }).click();
    await waitForGraphPaint();
    step('nebula_middle_button_pan');

    const fitted = await snapshot();
    if (motionSample) {
      const fitButton = page.getByRole('button', { name: 'Fit graph', exact: true });
      await fitButton.focus();
      await page.keyboard.press('Shift+Equal');
      await waitForGraphPaint();
      assert.notEqual(await snapshot(), fitted, 'the graph should zoom from a focused viewport control');
      const search = page.getByPlaceholder('Search notes');
      await search.focus();
      const editing = await snapshot();
      await page.keyboard.press('0');
      await page.keyboard.press('Shift+Equal');
      await waitForGraphPaint();
      assert.equal(await search.inputValue(), '0+');
      assert.equal(await snapshot(), editing, 'editing search must leave the graph camera alone');
      await search.fill('');
      await fitButton.focus();
      await page.keyboard.press('0');
      await waitForGraphPaint();
      assert.equal(await snapshot(), fitted, '0 should reset the graph camera outside an editor');
      step('nebula_scoped_shortcuts');
    }
    await page.mouse.move(beforePan.x, beforePan.y);
    await page.keyboard.down('Shift');
    await page.mouse.down();
    await page.mouse.move(beforePan.x + 23, beforePan.y + 12);
    await page.mouse.up();
    await page.keyboard.up('Shift');
    await waitForGraphPaint();
    assert.ok(await snapshot() === middlePanned, 'Shift-drag must pan by the same distance as a middle-button drag');
    await page.getByText('Fit graph', { exact: true }).click();
    await waitForGraphPaint();
    const reads = () => graphRequests.filter(({ method }) => method === 'graph.node_detail').length;
    const readsBeforeDrag = reads();
    await page.mouse.move(beforePan.x, beforePan.y);
    await page.mouse.down();
    await page.mouse.move(beforePan.x + 46, beforePan.y + 22, { steps: 4 });
    await page.mouse.up();
    await waitForGraphPaint();
    assert.ok(await snapshot() !== fitted, 'primary drag must orbit the painted graph');
    assert.equal(reads(), readsBeforeDrag, 'orbit must not select a note on release');
    await page.getByText('Reset view', { exact: true }).click();
    await waitForGraphPaint();
    assert.ok(await snapshot() === fitted, 'reset must restore the fitted camera');

    await page.mouse.move(beforePan.x, beforePan.y);
    await page.mouse.wheel(0, -40);
    await waitForGraphPaint();
    assert.ok(await snapshot() !== fitted, 'wheel zoom must repaint the graph');
    await page.getByText('Reset view', { exact: true }).click();
    await waitForGraphPaint();
    step('nebula_orbit_shift_pan_and_wheel');

    const bounds = await canvas.boundingBox();
    assert.ok(bounds && bounds.width > 200 && bounds.height > 150, 'pinch needs a visible graph');
    const x = Math.round(bounds.x + bounds.width / 2);
    const y = Math.round(bounds.y + bounds.height / 2);
    const fingers = (distance) => [{ x: x - distance, y, id: 0 }, { x: x + distance, y, id: 1 }];
    const cdp = await page.context().newCDPSession(page);
    try {
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 2 });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: fingers(24) });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: fingers(40) });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: fingers(80) });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
      await waitForGraphPaint();
      assert.ok(await snapshot() !== fitted, 'a two-finger pinch must repaint the graph');
      assert.equal(reads(), readsBeforeDrag, 'releasing a pinch must not open a note');
      if (motionSample) {
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: fingers(24) });
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchCancel', touchPoints: [] });
        await waitForGraphPaint();
        assert.equal(reads(), readsBeforeDrag, 'a cancelled touch must not open a note');
        step('nebula_touch_cancel');
      }
    } finally {
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: false });
      await cdp.detach();
    }
    await page.getByText('Reset view', { exact: true }).click();
    await waitForGraphPaint();
    step('nebula_touch_pinch');
  }
  await page.getByLabel('Zoom in').click();
  await waitForGraphPaint();
  const point = await graphPixel(canvas, [0x93, 0xc5, 0xfd]);
  assert.ok(point, 'the zoomed canvas must contain rendered nodes');
  const graphResponseCount = frames.filter(({ request }) => request.method === 'graph.query').length;
  await page.getByText('Refresh graph', { exact: true }).click();
  await page.getByText('Loading graph…').waitFor({ state: 'hidden' });
  assert.equal(frames.filter(({ request }) => request.method === 'graph.query').length, graphResponseCount + 1);
  await expectGraphPixel();
  await waitForGraphPaint();
  const refreshedPoint = await graphPixel(canvas, [0x93, 0xc5, 0xfd]);
  assert.ok(refreshedPoint && Math.hypot(point.x - refreshedPoint.x, point.y - refreshedPoint.y) <= 1,
    `same-window refresh should retain the zoomed camera (${JSON.stringify({ point, refreshedPoint })})`);
  await canvas.evaluate((element) => {
    const context = element.getContext('2d');
    const stroke = context.stroke;
    element.dataset.nebulaIncidentStrokes = '0';
    // Arm after sampling so the drawing-path assertion does not affect timings.
    context.stroke = function (...args) {
      if (this.strokeStyle === '#7dd3fc') {
        element.dataset.nebulaIncidentStrokes = String(Number(element.dataset.nebulaIncidentStrokes) + 1);
        // One highlighted real edge is enough; leave subsequent frames untouched.
        this.stroke = stroke;
      }
      return stroke.apply(this, args);
    };
  });
  // The inspector can resize the canvas. Pick inside it so edges stay visible.
  const interiorPoint = await graphPixel(canvas, [0x93, 0xc5, 0xfd], 0.2);
  assert.ok(interiorPoint, 'the zoomed canvas must contain an interior node');
  await page.mouse.move(0, 0);
  await canvas.evaluate((element) => {
    const context = element.getContext('2d');
    const fillText = context.fillText;
    context.fillText = function (text, ...args) {
      element.dataset.nebulaHoverLabel = text;
      this.fillText = fillText;
      return fillText.call(this, text, ...args);
    };
  });
  await page.mouse.move(interiorPoint.x, interiorPoint.y);
  await page.waitForFunction(() => Boolean(document.querySelector('canvas[data-nebula-hover-label]')));
  await page.mouse.click(interiorPoint.x, interiorPoint.y);
  await page.waitForFunction(() => {
    const canvas = document.querySelector('[aria-label="Memory graph"] canvas, canvas[aria-label="Memory graph"]');
    const pixels = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
    for (let i = 0; i < pixels.length; i += 4) {
      if (pixels[i] === 0xfb && pixels[i + 1] === 0xbf && pixels[i + 2] === 0x24) return true;
    }
    return false;
  });
  await page.waitForFunction(() => document.querySelector('canvas[data-nebula-incident-strokes="1"]') !== null);
  await page.getByText('Loading note…').waitFor({ state: 'hidden' });
  const picked = frames.find(({ request }) => request.method === 'graph.node_detail');
  assert.equal(picked?.request.params.agent_id, 'main__u-owner');
  assert.ok(graph.response.result.nodes.some((node) => node.id === picked.request.params.node_id));
  step('nebula_zoomed_canvas_pick', { readyMs, address: picked.request.params });

  const graphViewport = page.getByLabel('Graph viewport', { exact: true });
  await graphViewport.press('Shift+Digit1');
  await waitForGraphPaint();
  await graphViewport.press('Shift+Digit2');
  await waitForGraphPaint();
  const focusedStar = await graphPixel(canvas, [0xfb, 0xbf, 0x24]);
  const canvasBounds = await canvas.boundingBox();
  assert.ok(focusedStar && Math.hypot(focusedStar.x - canvasBounds.x - canvasBounds.width / 2,
    focusedStar.y - canvasBounds.y - canvasBounds.height / 2) < 8, 'Shift+2 should center the selected star');
  const noteDetails = page.getByLabel('Note details', { exact: true });
  assert.equal(await noteDetails.getByText('category: reference', { exact: false }).count(), 0,
    'note metadata should render through the category and tags, outside the Markdown body');
  await page.getByRole('button', { name: 'Fit graph', exact: true }).click({ trial: true });
  await page.getByRole('button', { name: 'Focus note', exact: true }).click({ trial: true });
  for (const width of [800, 720, 600, 599]) {
    await page.setViewportSize({ width, height: 850 });
    await page.getByRole('button', { name: 'Back to notes', exact: true }).waitFor();
    await canvas.waitFor({ state: 'hidden' });
    await noteDetails.waitFor();
  }
  await page.setViewportSize({ width: 1200, height: 850 });
  await page.getByRole('button', { name: 'Close note', exact: true }).waitFor();
  await canvas.waitFor();
  await graphViewport.press('Escape');
  await noteDetails.waitFor({ state: 'hidden' });
  await page.getByText('Recently viewed', { exact: true }).waitFor();
  await page.getByRole('button', { name: picked.response.result.node.name, exact: true }).click();
  await noteDetails.waitFor();
  await page.getByText('Loading note…', { exact: true }).waitFor({ state: 'hidden' });
  await waitForGraphPaint();
  const detailReads = graphRequests.filter(({ method }) => method === 'graph.node_detail').length;
  const blank = await canvas.evaluate((element) => {
    const bounds = element.getBoundingClientRect();
    const context = element.getContext('2d');
    const background = [8, 8, 24, 255];
    for (const xFraction of [0.1, 0.2, 0.3]) {
      for (const yFraction of [0.35, 0.45, 0.55, 0.65]) {
        const x = Math.round(bounds.width * xFraction);
        const y = Math.round(bounds.height * yFraction);
        const pixelX = Math.round(x * element.width / bounds.width);
        const pixelY = Math.round(y * element.height / bounds.height);
        const { data } = context.getImageData(pixelX - 8, pixelY - 8, 17, 17);
        if (data.every((channel, index) => channel === background[index % 4])) return { x, y };
      }
    }
    return null;
  });
  assert.ok(blank, 'the graph should have a visible blank area to click');
  await canvas.click({ position: blank });
  await noteDetails.waitFor({ state: 'hidden' });
  assert.equal(graphRequests.filter(({ method }) => method === 'graph.node_detail').length, detailReads);
  step('nebula_hover_and_shortcuts', { detailPageWidths: [800, 720, 600, 599], blankClick: true });

  const input = page.getByPlaceholder('Search notes');
  const search = page.getByText('Search', { exact: true });
  const searchCount = () => graphRequests.filter(({ method }) => method === 'graph.search').length;
  const initialSearchCount = searchCount();
  await input.press('0');
  assert.equal(await input.inputValue(), '0', 'search input must receive 0 before canvas shortcuts');
  await input.fill('nebula-000');
  assert.equal(searchCount(), initialSearchCount, 'typing should not send a graph search');
  await search.click();
  const exactTitle = page.getByText('nebula-000', { exact: true });
  const results = page.getByRole('button').filter({ has: exactTitle });
  const orgNote = results.filter({ hasText: 'main · reference' });
  await orgNote.waitFor();
  const hits = frames.find(({ request }) => request.method === 'graph.search');
  const firstMatch = hits.response.result.results.find(({ id, agent_id }) => id && agent_id);
  await page.getByLabel('Note details', { exact: true }).waitFor();
  await page.getByText('Loading note…', { exact: true }).waitFor({ state: 'hidden' });
  assert.ok(frames.some(({ request }) => request.method === 'graph.node_detail' &&
    request.params.node_id === firstMatch.id && request.params.agent_id === firstMatch.agent_id));
  const exactMatches = hits?.response.result.results.filter((note) => note.id === 'reference/nebula-000');
  assert.deepEqual(exactMatches?.map((note) => note.agent_id).sort(), ['main', 'main__u-owner']);
  assert.equal(searchCount() - initialSearchCount, 1);
  step('nebula_search_submission', { typingRequests: 0, submittedRequests: 1, exactMatches: exactMatches.length });
  const ownNote = results.filter({ hasText: 'main__u-owner · reference' });
  await ownNote.click();
  await page.getByText('Personal note fixture only.', { exact: false }).first().waitFor();
  assert.equal(await page.getByText('Foreign twin.', { exact: false }).count(), 0);
  const detail = frames.find(({ request, response }) => request.method === 'graph.node_detail' &&
    request.params.node_id === 'reference/nebula-000' && request.params.agent_id === 'main__u-owner' && response.result);
  assert.equal(detail?.response.result.node.agent_id, 'main__u-owner');
  const provenance = () => vaultFrames.filter(({ request }) => request.method === 'memory.trace');
  const viewport = page.viewportSize();
  if (fixture.nebula === 'normal') {
    assert.equal(provenance().length, 0);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByText('Show sources', { exact: true }).click();
    await noteDetails.getByText('reference/nebula-000 · Available', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Back to notes', exact: true }).click();
  }
  await orgNote.click();
  await page.getByText('Organization twin.', { exact: false }).waitFor();
  assert.ok(frames.some(({ request }) => request.method === 'graph.query' &&
    request.params.focus?.agent_id === 'main' && request.params.focus.node_id === 'reference/nebula-000'));
  const orgDetail = frames.find(({ request, response }) => request.method === 'graph.node_detail'
    && request.params.node_id === 'reference/nebula-000' && request.params.agent_id === 'main' && response.result);
  assert.equal(orgDetail?.response.result.node.agent_id, 'main');
  if (fixture.nebula === 'normal') {
    assert.equal(await page.getByText('reference/nebula-000 · Available', { exact: true }).count(), 0);
    await page.getByText('Show sources', { exact: true }).click();
    await page.getByText('reference/organization-source', { exact: true }).waitFor();
    await page.getByText('Some recorded sources are unavailable.', { exact: true }).waitFor();
    assert.equal(await page.getByText('reference/foreign-source', { exact: true }).count(), 0);
    assert.deepEqual(provenance().map(({ request }) => request.params), ['main__u-owner', 'main'].map(agent_id => ({
      agent_id, target: 'reference/nebula-000', kind: 'note', max_results: 20, exact_partition: true,
    })));
    const sources = provenance().map(({ response }) => response.result.note_sources);
    assert.deepEqual(sources.map(rows => rows.map(({ source_path, status }) => [source_path, status])), [
      [['reference/nebula-001', 'available']], [['reference/organization-source', 'unavailable']],
    ]);
    await page.screenshot({ path: shot('memory-note-sources-narrow') });
    step('memory_note_sources', { width: 390, partitions: ['main__u-owner', 'main'], statuses: ['available', 'unavailable'] });
    await page.getByRole('button', { name: 'Back to notes', exact: true }).click();
    const decisions = () => provenance().filter(({ request }) => request.params.kind === 'write_decision');
    assert.equal(decisions().length, 0);
    await page.getByText('Show write decisions', { exact: true }).click();
    await page.getByText('S5 refused preference', { exact: true }).waitFor();
    await page.getByText('S5 accepted preference', { exact: true }).waitFor();
    assert.equal(await page.getByText('S5 foreign preference', { exact: true }).count(), 0);
    assert.equal(decisions().length, 1);
    assert.deepEqual(decisions()[0].request.params, { agent_id: 'main', target: '', kind: 'write_decision', max_results: 20 });
    assert.deepEqual(decisions()[0].response.result.write_decisions.map(({ subject, reason }) => [subject, reason]), [
      ['S5 refused preference', 'over_budget'], ['S5 accepted preference', 'written'],
    ]);
    await page.screenshot({ path: shot('memory-write-decisions-narrow') });
    await page.getByText('Hide write decisions', { exact: true }).click();
    assert.equal(await page.getByText('S5 refused preference', { exact: true }).count(), 0);
    step('memory_write_decisions', { width: 390, ownRows: 2, foreignRows: 0 });
    const curated = () => vaultFrames.filter(({ request }) => request.method === 'memory.curated.list');
    assert.equal(curated().length, 0);
    await page.getByText('Curated memory', { exact: true }).click();
    await page.getByText('偏好记录', { exact: true }).waitFor();
    assert.equal(curated().length, 1);
    assert.deepEqual(curated()[0].request.params, { agent_id: 'main' });
    const snapshot = curated()[0].response.result;
    assert.deepEqual(snapshot.entries, [{ text: '偏好记录', chars: 4 }]);
    assert.equal(snapshot.usage_chars, 7);
    assert.equal(snapshot.legacy, false);
    await page.getByText(`7 / ${snapshot.limit} characters · ${snapshot.usage_pct}%`, { exact: true }).waitFor();
    await page.getByText('4 characters', { exact: true }).waitFor();
    assert.equal(await page.getByText('S5 foreign curated entry', { exact: true }).count(), 0);
    await page.screenshot({ path: shot('memory-curated-narrow') });

    const originalFile = await fs.readFile(fixture.curated_memory_file, 'utf8');
    const foreignFile = path.resolve(path.dirname(fixture.curated_memory_file), '../main__u-s5-foreign/MEMORY.md');
    const originalForeignFile = await fs.readFile(foreignFile, 'utf8');
    const mutations = (verb) => vaultFrames.filter(({ request }) => request.method === `memory.curated.${verb}`);
    const editor = page.getByRole('textbox', { name: 'Curated entry text' });
    await page.getByRole('button', { name: 'Edit entry', exact: true }).click();
    await editor.fill('超'.repeat(snapshot.limit + 1));
    await page.getByRole('button', { name: 'Save entry' }).click();
    await page.getByText(/^over budget:/).waitFor();
    const overBudget = mutations('replace')[0];
    assert.equal(overBudget.response.error.code, -32602);
    await page.getByText(overBudget.response.error.message, { exact: true }).waitFor();
    assert.equal(await fs.readFile(fixture.curated_memory_file, 'utf8'), originalFile);
    await editor.fill('偏好已更新');
    await page.getByRole('button', { name: 'Save entry' }).click();
    await page.getByText('偏好已更新', { exact: true }).waitFor();
    const [rejected, replaced] = mutations('replace');
    assert.notEqual(rejected.request.params.idempotency_key, replaced.request.params.idempotency_key);
    const { idempotency_key: replaceKey, ...replace } = replaced.request.params;
    assert.ok(replaceKey);
    assert.deepEqual(replace, { agent_id: 'main', old_text: '偏好记录', content: '偏好已更新' });
    assert.deepEqual(replaced.response.result.entries, [{ text: '偏好已更新', chars: 5 }]);
    assert.equal(await fs.readFile(fixture.curated_memory_file, 'utf8'), '偏好已更新\n§\n');

    await page.getByRole('button', { name: 'Remove entry', exact: true }).click();
    assert.equal(mutations('remove').length, 0);
    await page.getByRole('button', { name: 'Confirm removal' }).click();
    await page.getByText('No curated entries.', { exact: true }).waitFor();
    const [removed] = mutations('remove');
    const { idempotency_key: removeKey, ...remove } = removed.request.params;
    assert.ok(removeKey && removeKey !== replaceKey);
    assert.deepEqual(remove, { agent_id: 'main', old_text: '偏好已更新' });
    assert.deepEqual(removed.response.result.entries, []);
    assert.equal(await fs.readFile(fixture.curated_memory_file, 'utf8'), '');
    assert.equal(await fs.readFile(foreignFile, 'utf8'), originalForeignFile);
    await page.getByRole('button', { name: 'Close curated memory' }).click();
    assert.equal(await page.getByText('No curated entries.', { exact: true }).count(), 0);
    step('memory_curated', { width: 390, entries: snapshot.entries.length, usageChars: snapshot.usage_chars });
    step('memory_curated_mutations', { width: 390, overBudget: -32602, replaced: 1, removed: 1 });
    await page.setViewportSize(viewport);
    await waitForGraphPaint();
  }

  if (fixture.nebula === 'dense') {
    await ownNote.click();
    await page.getByText('Personal note fixture only.', { exact: false }).first().waitFor();
    const backToOverview = page.getByText('Back to overview', { exact: true });
    if (await backToOverview.isVisible()) await backToOverview.click();
    const focusStarted = performance.now();
    await page.getByText('Show neighborhood', { exact: true }).click();
    await page.getByText(/^500 notes in this neighborhood/).waitFor();
    await expectGraphPixel();
    const focusReadyMs = Math.round(performance.now() - focusStarted);
    const focus = frames.findLast(({ request, response }) => request.method === 'graph.query'
      && request.params.focus?.agent_id === 'main__u-owner'
      && request.params.focus.node_id === 'reference/nebula-000' && response.result);
    assert.equal(focus?.response.result.nodes.length, 500);
    assert.equal(focus.response.result.truncated, true);
    assert.equal(focus.response.result.edges.filter((edge) => edge.from === 'reference/nebula-000').length, 499);
    assert.ok(focus.bytes < 1024 * 1024);
    assert.equal(focus.response.result.edges.length, 4_096);
    step('nebula_dense_frame_sample', { readyMs: focusReadyMs, nodes: focus.response.result.nodes.length,
      edges: focus.response.result.edges.length, graphBytes: focus.bytes, ...await sampleZoomFrames(page) });
    await page.screenshot({ path: shot('memory-nebula-dense') });
  }

  await input.fill('nebula-oversize');
  await search.click();
  await page.getByText('response exceeds Web v1 limits', { exact: false }).waitFor();
  const oversized = frames.filter(({ request }) => request.method === 'graph.node_detail' && request.params.node_id.includes('oversize'));
  assert.equal(oversized.length, 1);
  assert.ok(oversized[0].response.error);
  assert.equal(oversized[0].response.result, undefined);
  step('memory_nebula_read_loop', { nodes: 100, edges: edgeCount, graphBytes: graph.bytes,
    detailBytes: detail.bytes, oversizedReplyBytes: oversized[0].bytes });

  if (fixture.nebula === 'normal') {
    const total = 102 + Number(Boolean(fixture.project_memory)) + Number(Boolean(fixture.memory_raw));
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByRole('button', { name: 'Back to notes', exact: true }).click();
    await input.fill('');
    await page.getByText('Browse notes', { exact: true }).click();
    await page.getByText(`1–30 of ${total}`, { exact: true }).waitFor();
    await page.getByText('Next notes', { exact: true }).click();
    await page.getByText(`31–60 of ${total}`, { exact: true }).waitFor();
    const pages = vaultFrames.filter(({ request }) => request.method === 'memory.listFacts');
    const offsets = process.env.ALEPH_NEBULA_MOTION_SAMPLE === '1' ? [0, 0, 0, 30] : [0, 0, 30];
    assert.deepEqual(pages.map(({ request }) => request.params), offsets.map(offset => ({ agent_id: 'main', offset, limit: 30 })));
    const notes = pages.flatMap(({ response }) => response.result.facts);
    assert.equal(notes.length, offsets.length * 30);
    assert.equal(new Set(notes.map(note => `${note.agent_id}/${note.id}`)).size, 60);
    assert.ok(notes.every(note => ['main', 'main__u-owner'].includes(note.agent_id)));
    const detailCount = frames.filter(({ request }) => request.method === 'graph.node_detail').length;
    const visiblePageNotes = pages.at(-1).response.result.facts.filter((fact) => fact.id.startsWith('reference/nebula-'));
    const rowFor = (fact) => page.getByRole('button').filter({ hasText: `${fact.agent_id} · ${fact.category}` })
      .filter({ has: page.getByText(fact.content, { exact: true }) });
    let note;
    for (const fact of visiblePageNotes) {
      if (await rowFor(fact).isVisible()) { note = fact; break; }
    }
    assert.ok(note, 'expected a mounted Nebula fixture row on the second Vault page');
    await rowFor(note).click();
    await page.waitForFunction(() => !document.body.innerText.includes('Loading note…'));
    const details = frames.filter(({ request }) => request.method === 'graph.node_detail');
    assert.equal(details.length, detailCount + 1);
    assert.deepEqual(details.at(-1).request.params, { agent_id: note.agent_id, node_id: note.id });
    assert.equal(details.at(-1).response.result.node.agent_id, note.agent_id);
    await page.screenshot({ path: shot('memory-vault-narrow') });
    step('memory_vault_pagination', { total, pages: pages.length, narrowWidth: 390 });
    await page.getByRole('button', { name: 'Back to notes', exact: true }).click();
    await page.getByText(`31–60 of ${total}`, { exact: true }).waitFor();
    assert.equal(vaultFrames.filter(({ request }) => request.method === 'memory.listFacts').length, pages.length);
    const selectItems = page.getByText('Select items', { exact: true });
    if (await selectItems.isVisible()) {
      await selectItems.click();
      await page.getByLabel(`Select ${note.content}`, { exact: true }).and(page.locator(':visible')).click();
      const [download] = await Promise.all([
        page.waitForEvent('download'),
        page.getByText('Export selected', { exact: true }).click(),
      ]);
      const exported = JSON.parse(await fs.readFile(await download.path(), 'utf8'));
      const exportedDetail = frames.filter(({ request }) => request.method === 'graph.node_detail').at(-1);
      assert.deepEqual(exportedDetail.request.params, { agent_id: note.agent_id, node_id: note.id });
      assert.equal(exported.export_type, 'knowledge_notes');
      assert.match(exportedDetail.response.result.content, /\[\[reference\/nebula-\d{3}\]\]/);
      assert.deepEqual(exported.items, [{ id: note.id, agent_id: note.agent_id, content: exportedDetail.response.result.content }]);
      await page.getByText('Done selecting', { exact: true }).click();
      step('memory_vault_export', { items: exported.items.length, exactAddress: true });
    }
    await page.getByText(/^(Galaxy|Show graph)$/).click();
    await page.setViewportSize({ width: 1100, height: 720 });
    await waitForGraphPaint();
    await input.fill('nebula-098');
    await search.click();
    await page.getByLabel('Note details', { exact: true }).getByText('nebula-098', { exact: true }).first().waitFor();
    await page.getByText('Edit Markdown', { exact: true }).click();
    const markdown = page.getByLabel('Note Markdown');
    await markdown.fill(`${await markdown.inputValue()}\n\nNebula QA updated this note.\n`);
    if (fixture.nebula_conflict_file) {
      const changed = '\nFixture edit from another writer.\n';
      await fs.appendFile(fixture.nebula_conflict_file, changed);
      await page.getByText('Save', { exact: true }).click();
      await page.getByText('Note changed. Reload it before retrying.', { exact: false }).waitFor();
      assert.ok((await fs.readFile(fixture.nebula_conflict_file, 'utf8')).endsWith(changed));
      await page.getByText('Reload note', { exact: true }).click();
      await page.getByText('Use latest revision', { exact: true }).click();
      step('memory_nebula_revision_conflict');
    }
    await page.getByText('Save', { exact: true }).click();
    await page.getByText('Nebula QA updated this note.', { exact: false }).waitFor();
    await page.getByText('Rename', { exact: true }).click();
    await page.getByLabel('New note title').fill('nebula-qa-renamed');
    await page.getByText('Save', { exact: true }).click();
    await page.getByText('nebula-qa-renamed', { exact: true }).first().waitFor();
    await page.getByText('Delete', { exact: true }).click();
    await page.getByText('Confirm delete', { exact: true }).click();
    await noteDetails.waitFor({ state: 'hidden' });
    await page.getByRole('button', { name: /^nebula-qa-renamed main__u-owner/ }).waitFor({ state: 'hidden' });
    const writes = frames.filter(({ request }) => request.method === 'graph.mutate_note');
    if (fixture.nebula_conflict_file) {
      const rejected = writes.shift();
      assert.match(rejected.response.error?.message ?? '', /Note changed/);
      assert.notEqual(rejected.request.params.revision, writes[0].request.params.revision);
      assert.notEqual(rejected.request.params.idempotency_key, writes[0].request.params.idempotency_key);
    }
    assert.deepEqual(writes.map(({ response }) => response.result?.status), ['updated', 'renamed', 'deleted']);
    assert.deepEqual(writes.map(({ request }) => request.params.address), [
      { agent_id: 'main__u-owner', node_id: 'reference/nebula-098' },
      { agent_id: 'main__u-owner', node_id: 'reference/nebula-098' },
      { agent_id: 'main__u-owner', node_id: 'reference/nebula-qa-renamed' },
    ]);
    step('memory_nebula_write_loop', { writes: (fixture.nebula_conflict_file ? 1 : 0) + writes.length });

    const issues = [];
    const visible = page.locator(':visible');
    const browse = page.getByText('Browse notes', { exact: true }).and(visible);
    const refresh = page.getByRole('button', { name: 'Refresh notes', exact: true }).and(visible);
    const back = page.getByRole('button', { name: 'Back to notes', exact: true }).and(visible);
    const journeyRow = (fact) => page.getByRole('button').and(visible).filter({ hasText: `${fact.agent_id} · ${fact.category}` })
      .filter({ has: page.getByText(fact.content ?? fact.name, { exact: true }) });
    for (const scenario of [
      { width: 390, term: '', agent: null },
      { width: 390, term: 'nebula-000', agent: 'main__u-owner' },
      { width: 1100, term: 'nebula-000', agent: 'main' },
    ]) {
      const { width, term, agent } = scenario;
      const next = page.getByRole('button', { name: 'Next notes', exact: true }).and(visible);
      const listRange = page.getByText(/^\d+–\d+ of \d+( returned matches)?$/).and(visible);
      const readMethods = new Set(['graph.search', 'graph.node_detail', 'graph.query', 'memory.trace', 'memory.listFacts', 'memory.stats']);
      let cursor = { graph: frames.length, memory: vaultFrames.length };
      const actions = {};
      function record(action) {
        actions[action] = [...frames.slice(cursor.graph), ...vaultFrames.slice(cursor.memory)]
          .filter(({ request }) => readMethods.has(request.method))
          .map(({ request, response }) => ({ method: request.method, params: request.params,
            error: response.error?.code, total: response.result?.total,
            focus: response.result?.focus, sources: response.result?.note_sources?.length }));
        cursor = { graph: frames.length, memory: vaultFrames.length };
      }
      await page.setViewportSize({ width, height: 844 });
      await browse.click();
      await refresh.waitFor();
      await listRange.waitFor();
      if (term) {
        await input.fill(term);
        await search.click();
        await page.getByText(/^\d+–\d+ of \d+ returned matches$/).waitFor();
      } else {
        await next.click();
        await page.getByText(/^31–60 of /).waitFor();
      }
      record('list');
      const before = await listRange.innerText();
      const candidates = term ? frames.findLast(({ request }) => request.method === 'graph.search').response.result.results
        .filter(({ agent_id, id }) => agent_id === agent && id === 'reference/nebula-000')
        : vaultFrames.findLast(({ request }) => request.method === 'memory.listFacts').response.result.facts;
      let entry;
      for (const fact of candidates) {
        if (await journeyRow(fact).isVisible()) { entry = fact; break; }
      }
      assert.ok(entry, 'expected an exact visible Vault entry');
      const target = { agent_id: entry.agent_id, node_id: entry.id };
      await journeyRow(entry).focus();
      await journeyRow(entry).press('Enter');
      await noteDetails.waitFor();
      await page.getByText('Loading note…', { exact: true }).waitFor({ state: 'hidden' });
      record('detail');
      assert.deepEqual(actions.detail.map(({ method, params }) => [method, params]), [['graph.node_detail', target]]);
      const opened = frames.at(-1).response.result.node;
      assert.deepEqual({ agent_id: opened.agent_id, node_id: opened.id }, target);
      await noteDetails.getByText('Show sources', { exact: true }).click();
      const trace = () => provenance().findLast(({ request }) => request.params.agent_id === target.agent_id && request.params.target === target.node_id);
      await noteDetails.getByText('Show sources', { exact: true }).waitFor({ state: 'hidden' });
      await noteDetails.getByText(/^Loading sources/).waitFor({ state: 'hidden' });
      record('sources');
      assert.deepEqual(actions.sources.map(({ method, params }) => [method, params]), [['memory.trace', {
        agent_id: target.agent_id, target: target.node_id, kind: 'note', max_results: 20, exact_partition: true,
      }]]);
      assert.equal(trace().response.result.target, target.node_id);
      if (term) assert.deepEqual(trace().response.result.note_sources.map(({ source_path, status }) => [source_path, status]),
        agent === 'main' ? [['reference/organization-source', 'unavailable']] : [['reference/nebula-001', 'available']]);
      const suffix = `${width}-${agent ?? 'page-two'}`;
      await page.screenshot({ path: shot(`vault-journey-${suffix}-sources`) });
      const showNeighborhood = noteDetails.getByRole('button', { name: 'Show neighborhood', exact: true });
      if (agent === 'main__u-owner') {
        const start = graphRequests.length;
        await noteDetails.getByText('Edit Markdown', { exact: true }).click();
        const draft = noteDetails.getByLabel('Note Markdown', { exact: true });
        await draft.fill(`${await draft.inputValue()}\n\nLocal draft for the navigation check.`);
        assert.equal(await showNeighborhood.isDisabled(), true);
        await page.screenshot({ path: shot('vault-journey-draft-paused') });
        await noteDetails.getByRole('button', { name: 'Cancel', exact: true }).click();
        assert.equal(await showNeighborhood.isEnabled(), true);
        const writes = graphRequests.slice(start).filter(({ method }) => method === 'graph.mutate_note').length;
        assert.equal(writes, 0);
        step('memory_nebula_draft_navigation_paused', { target, writes });
      }
      await showNeighborhood.click();
      await page.getByText(/^\d+ notes in this neighborhood/).waitFor();
      await page.getByText('Loading graph…', { exact: true }).waitFor({ state: 'hidden' });
      record('neighborhood');
      assert.deepEqual(actions.neighborhood.map(({ method, params, focus }) => [method, params, focus]),
        [['graph.query', { limit: 500, focus: target }, target]]);
      await page.screenshot({ path: shot(`vault-journey-${suffix}-neighborhood`) });
      const explicit = await back.isVisible();
      await (explicit ? back : browse).click();
      await listRange.waitFor();
      await waitForGraphPaint();
      const returned = await listRange.innerText();
      const query = await input.inputValue();
      const origin = journeyRow(entry);
      if (explicit) await origin.and(page.locator(':focus')).waitFor({ timeout: 2500 });
      const focused = await page.evaluate(() => {
        const el = document.activeElement;
        return { tag: el?.tagName, label: el?.getAttribute('aria-label'), text: el?.innerText?.slice(0, 100) };
      });
      const exactFocus = await origin.isVisible() && await origin.evaluate((row) => row === document.activeElement);
      record('return');
      if (explicit) {
        const reads = actions.return.map(({ method, params }) => [method, params]);
        assert.deepEqual(reads, [
          ...(term ? [['graph.search', { agent_id: 'main', query: term }]] : []),
          ['memory.stats', { agent_id: 'main', skip_graph: true }],
          ...(!term ? [['memory.listFacts', { agent_id: 'main', limit: 30, offset: 30 }]] : []),
        ]);
      }
      await page.screenshot({ path: shot(`vault-journey-${suffix}-returned`) });
      step('memory_vault_neighborhood_return', { width, target, before, returned, term, query, explicit, focused, exactFocus, actions });
      if (!explicit || returned !== before || query !== term || !exactFocus) issues.push({ width, target, explicit, before, returned, term, query, focused });
      await page.getByText(/^(Galaxy|Show graph)$/).and(visible).click();
    }
    assert.deepEqual(issues, [], 'Vault neighborhood must restore the prior list only through explicit return');

    await browse.click();
    await refresh.waitFor();
    await input.fill('nebula-000');
    await search.click();
    const personal = { agent_id: 'main__u-owner', category: 'reference', name: 'nebula-000' };
    const organization = { ...personal, agent_id: 'main' };
    const target = { agent_id: personal.agent_id, node_id: 'reference/nebula-000' };
    await journeyRow(personal).click();
    await page.setViewportSize({ width: 800, height: 844 });
    await waitForGraphPaint();
    await noteDetails.getByRole('button', { name: 'Show neighborhood', exact: true }).click();
    const neighborhood = page.getByText(/^\d+ notes in this neighborhood/);
    const graphVisible = await neighborhood.waitFor({ timeout: 2500 }).then(() => true, () => false);
    if (!graphVisible) await noteDetails.getByRole('button', { name: /^(Back to notes|Close note)$/ }).first().click();
    await back.click();
    await journeyRow(personal).waitFor();
    step('memory_vault_neighborhood_constrained_graph', { width: 800, graphVisible });
    await page.setViewportSize({ width: 1100, height: 844 });
    await journeyRow(personal).click();
    await page.getByRole('button', { name: 'Select items', exact: true }).and(visible).click();
    await noteDetails.getByRole('button', { name: 'Show neighborhood', exact: true }).click();
    await page.getByText(/^\d+ notes in this neighborhood/).waitFor();
    await page.setViewportSize({ width: 390, height: 844 });
    await noteDetails.getByRole('button', { name: 'Back to notes', exact: true }).waitFor();
    const closeAvailable = await noteDetails.getByRole('button', { name: 'Close note', exact: true }).isVisible();
    await page.screenshot({ path: shot('vault-journey-390-neighborhood-detail') });
    await noteDetails.getByRole('button', { name: 'Back to notes', exact: true }).click();
    const returnedFromDetail = await refresh.waitFor({ timeout: 1500 }).then(() => true, () => false);
    if (!returnedFromDetail) await back.click();
    await journeyRow(personal).waitFor();
    await waitForGraphPaint();
    const selectingRowFocused = await journeyRow(personal).and(page.locator(':focus')).isVisible();
    step('memory_vault_neighborhood_return_from_compact_detail', { closeAvailable, returnedFromDetail, selectingRowFocused });
    assert.deepEqual({ graphVisible, closeAvailable, returnedFromDetail, selectingRowFocused }, {
      graphVisible: true, closeAvailable: true, returnedFromDetail: true, selectingRowFocused: true,
    });
    await page.getByRole('button', { name: 'Done selecting', exact: true }).and(visible).click();
    await page.setViewportSize({ width: 1100, height: 844 });
    await journeyRow(personal).click();
    await noteDetails.getByRole('button', { name: 'Show neighborhood', exact: true }).click();
    await page.getByText(/^\d+ notes in this neighborhood/).waitFor();
    await page.getByText('Loading graph…', { exact: true }).waitFor({ state: 'hidden' });
    const beforeDelete = frames.length;
    await noteDetails.getByRole('button', { name: 'Delete', exact: true }).click();
    await noteDetails.getByRole('button', { name: 'Confirm delete', exact: true }).click();
    await noteDetails.waitFor({ state: 'hidden' });
    await back.click();
    await journeyRow(organization).waitFor();
    await refresh.and(page.locator(':focus')).waitFor({ timeout: 2500 });
    assert.equal(await journeyRow(personal).isVisible(), false);
    assert.equal(await input.inputValue(), 'nebula-000');
    const confirmed = frames.slice(beforeDelete).filter(({ request }) => request.method === 'graph.mutate_note');
    assert.deepEqual(confirmed.map(({ request, response }) => [request.params.address, request.params.action.type, response.result.status]),
      [[target, 'delete', 'deleted']]);
    step('memory_vault_neighborhood_return_after_delete', { target, visibleTwin: organization.agent_id, focus: 'Refresh notes', writes: confirmed.length });
    await page.screenshot({ path: shot('vault-journey-deleted-return') });
  }

  // Let the renderer present the updated canvas before reading its pixels.
  async function waitForGraphPaint() {
    await page.evaluate(() => new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(resolve));
    }));
  }

  async function expectGraphPixel() {
    await page.waitForFunction(() => {
      const element = document.querySelector('[aria-label="Memory graph"] canvas, canvas[aria-label="Memory graph"]');
      if (!element?.width || !element.height) return false;
      const { data } = element.getContext('2d').getImageData(0, 0, element.width, element.height);
      for (let i = 0; i < data.length; i += 4) {
        if (data[i] === 0x93 && data[i + 1] === 0xc5 && data[i + 2] === 0xfd) return true;
      }
      return false;
    });
  }
}

async function verifyRawMemory(page, frames, step, shot, memoryOff) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${new URL(page.url()).origin}${PANEL_PATH}#/memory?view=table`);
  const raw = page.getByText('Raw records', { exact: true }).and(page.locator(':visible'));
  const browse = page.getByText('Browse notes', { exact: true }).and(page.locator(':visible'));
  await raw.or(browse).first().waitFor();
  if (!(await raw.isVisible())) await browse.click();
  await raw.click();
  await page.getByText('1–20 of 22', { exact: true }).waitFor();
  await page.getByText('Next records', { exact: true }).click();
  await page.getByText('21–22 of 22', { exact: true }).waitFor();
  const query = page.getByPlaceholder('Search raw records');
  await query.fill('Organization raw');
  await page.getByText('Search records', { exact: true }).click();
  await page.getByText('1–1 of 1', { exact: true }).waitFor();
  await page.getByRole('button').filter({ hasText: 'Organization raw fixture' }).click();
  await page.getByText('Organization raw fixture', { exact: true }).last().waitFor();
  const reads = frames.filter(({ request }) => request.method === 'memory.search');
  assert.deepEqual(reads.map(({ request }) => request.params), [
    { agent_id: 'main', offset: 0, limit: 20, query: '' },
    { agent_id: 'main', offset: 20, limit: 20, query: '' },
    { agent_id: 'main', offset: 0, limit: 20, query: 'Organization raw' },
  ]);
  assert.deepEqual(reads.map(({ response }) => response.result.total), [22, 22, 1]);
  const rows = reads.slice(0, 2).flatMap(({ response }) => response.result.memories);
  assert.equal(new Set(rows.map(row => row.id)).size, 22);
  assert.ok(rows.every(row => ['main', 'main__u-owner'].includes(row.agent_id)));
  assert.equal(reads.at(-1).response.result.memories[0].content, 'Organization raw fixture');
  await page.screenshot({ path: shot('memory-raw-narrow') });
  step('memory_raw_search', { visibleRecords: rows.length, filteredRecords: 1, narrowWidth: 390 });

  const traces = () => frames.filter(({ request }) => request.method === 'memory.trace' && request.params.kind === 'raw');
  if (!memoryOff) {
    assert.equal(traces().length, 0);
    await page.getByText('Show provenance', { exact: true }).click();
    await page.getByText('Citing notes', { exact: true }).waitFor();
    await page.getByText('reference/s5-raw-citation', { exact: true }).first().waitFor();
    assert.equal(await page.getByText('reference/s5-foreign-citation', { exact: true }).count(), 0);
    assert.deepEqual(traces()[0]?.request.params, { agent_id: 'main', target: 's5-raw-21', kind: 'raw', max_results: 20, exact_partition: true });
    assert.deepEqual(traces()[0].response.result.notes, ['reference/s5-raw-citation']);
    assert.ok(traces()[0].response.result.evidence.some(row => row.raw_id === 's5-raw-21' && row.content === 'Organization raw fixture'));
    await page.screenshot({ path: shot('memory-raw-provenance-narrow') });
  }

  await query.fill('Owner raw record 00');
  await page.getByText('Search records', { exact: true }).click();
  await page.getByText('1–1 of 1', { exact: true }).waitFor();
  await page.getByRole('button').filter({ hasText: 'Owner raw record 00' }).click();
  if (!memoryOff) {
    assert.equal(await page.getByText('reference/s5-raw-citation', { exact: true }).count(), 0);
    await page.getByText('Show provenance', { exact: true }).click();
    await page.getByText('s5-raw-00', { exact: true }).waitFor();
    assert.equal(traces().length, 2);
    assert.deepEqual(traces()[1].request.params, { agent_id: 'main__u-owner', target: 's5-raw-00', kind: 'raw', max_results: 20, exact_partition: true });
    assert.deepEqual(traces()[1].response.result.notes, []);
    assert.ok(traces()[1].response.result.evidence.some(row => row.raw_id === 's5-raw-00' && row.content === 'Owner raw record 00'));
    step('memory_raw_provenance', { width: 390, partitions: ['main', 'main__u-owner'], citingNotes: [1, 0] });
  }

  const selectItems = page.getByText('Select items', { exact: true });
  if (await selectItems.isVisible()) {
    await selectItems.click();
    const ownerRow = page.getByLabel('Select Owner raw record 00', { exact: true }).and(page.locator(':visible'));
    await ownerRow.click();
    const downloading = page.waitForEvent('download');
    await page.getByText('Export Markdown', { exact: true }).click();
    const download = await downloading;
    assert.equal(download.suggestedFilename(), 'aleph-memory.md');
    const markdown = await fs.readFile(await download.path(), 'utf8');
    assert.match(markdown, /`s5-raw-00` · main__u-owner/);
    assert.match(markdown, /Owner raw record 00/);
    assert.doesNotMatch(markdown, /Organization raw|Foreign raw/);
    await page.getByText('Download started · 1 prepared · 0 unavailable', { exact: true }).waitFor();
    step('memory_raw_markdown', { file: download.suggestedFilename(), bytes: Buffer.byteLength(markdown) });
    const deletes = () => frames.filter(({ request }) => request.method === 'memory.delete');
    assert.equal(deletes().length, 0);
    await page.getByText('Delete selected', { exact: true }).click();
    assert.equal(deletes().length, 0);
    await page.getByText('Confirm batch delete', { exact: true }).click();
    await page.getByText('1 deleted · 0 failed', { exact: true }).waitFor();
    await page.getByText('0 records', { exact: true }).waitFor();
    assert.equal(deletes().length, 1);
    assert.equal(deletes()[0].request.params.id, 's5-raw-00');
    assert.ok(deletes()[0].request.params.idempotency_key);
    assert.deepEqual(deletes()[0].response.result, { ok: true });
    await page.screenshot({ path: shot('memory-raw-delete-narrow') });
    step('memory_raw_delete', { width: 390, calls: 1, confirmed: true, readback: 0 });
  }
  await page.getByText(/^(Galaxy|Show graph)$/).click();
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function openTeamsPage(page, name) {
  const pages = page.getByRole('button', { name: 'Team pages', exact: true });
  if (await pages.isVisible()) await pages.click();
  await page.getByRole('button', { name, exact: true }).click();
}

async function profileTeamsBoard(page, frames, step) {
  const samples = [];
  const boardReads = () => frames.filter(({ request }) => request.method === 'teams.list_tasks' && request.params.observation);
  const beforeOpen = frames.length;
  const start = performance.now();
  await openPanelModule(page, 'Teams');
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  const openMs = performance.now() - start;
  const openMethods = frames.slice(beforeOpen).map(({ request }) => request.method);
  assert.equal(boardReads().length, 1);
  const snapshot = boardReads()[0];
  assert.equal(snapshot.response.result.observation.tasks[0].id, 's4-visible-task');
  for (let index = 0; index < 30; index += 1) {
    const before = boardReads().length;
    const started = performance.now();
    await page.getByText('Refresh tasks', { exact: true }).click();
    const deadline = started + 5000;
    while (boardReads().length === before && performance.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    assert.equal(boardReads().length, before + 1);
    const reply = boardReads().at(-1);
    assert.equal(reply.response.result.observation.status, 'unchanged');
    samples.push({ elapsedMs: performance.now() - started, bytes: reply.bytes });
  }
  const pages = [];
  async function openSection(name, ready) {
    const before = frames.length;
    const started = performance.now();
    await openTeamsPage(page, name);
    await ready();
    pages.push({ name, elapsedMs: performance.now() - started,
      methods: frames.slice(before).map(({ request }) => request.method) });
  }
  await openSection('Plan', async () => {
    await page.getByLabel('Open plan task S4 publish notes', { exact: true }).waitFor();
  });
  await openSection('Replay', async () => {
    await page.getByLabel('Replay task S4 publish notes', { exact: true }).click();
    await page.getByText('No recorded activity', { exact: true }).waitFor();
  });
  step('teams_board_profile', { width: page.viewportSize().width, snapshotBytes: snapshot.bytes, openMs, openMethods, samples, pages });
}

// Hold delivery to the Panel while leaving the real Gateway exchange visible to the frame recorder.
async function instrumentTeamDirectory(page) {
  await page.addInitScript(() => {
    let holding = false;
    let release;
    const decode = (data) => JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
    window.addEventListener('qa:hold-teams-directory', () => { holding = true; });
    window.addEventListener('qa:release-teams-directory', () => { holding = false; release?.(); release = undefined; });
    window.WebSocket = class extends window.WebSocket {
      directoryRequest;

      constructor(...args) {
        super(...args);
        if (new URL(this.url).pathname !== '/v1/ws') return;
        this.addEventListener('message', (event) => {
          if (!holding || this.directoryRequest === undefined || !(event.data instanceof ArrayBuffer)) return;
          if (decode(event.data).id !== this.directoryRequest) return;
          window.__qaTeamDirectoryHeld = true;
          event.stopImmediatePropagation();
          release = () => this.dispatchEvent(new MessageEvent('message', { data: event.data }));
        });
      }

      send(data) {
        if (holding && new URL(this.url).pathname === '/v1/ws') {
          const request = decode(data);
          if (request.method === 'teams.list') this.directoryRequest = request.id;
        }
        super.send(data);
      }
    };
  });
}

async function verifyTeamsWorkspace(page, frames, teamChanges, step, shot) {
  const width = page.viewportSize().width;
  const text = (value) => page.getByText(value, { exact: true });
  const calls = (method) => frames.filter(({ request }) => request.method === method);
  const result = (method) => {
    const response = calls(method).at(-1)?.response;
    assert.ok(response, `missing ${method} response`);
    assert.equal(response.error, undefined, JSON.stringify(response.error));
    return response.result;
  };
  const content = page.getByTestId('team-workspace-content');
  await page.evaluate(() => window.dispatchEvent(new Event('qa:hold-teams-directory')));
  try {
    await openPanelModule(page, 'Teams');
    await text('Loading teams…').waitFor();
    await page.waitForFunction(() => window.__qaTeamDirectoryHeld === true);
    await openTeamsPage(page, 'Plan');
    await content.getByText('Plan', { exact: true }).waitFor();
    await text('Loading teams…').waitFor();
    assert.equal(calls('teams.list_tasks').length, 0);
  } finally {
    await page.evaluate(() => window.dispatchEvent(new Event('qa:release-teams-directory')));
  }
  await page.getByLabel('Open plan task S4 publish notes', { exact: true }).waitFor();
  assert.deepEqual(calls('teams.list_tasks')[0].request.params, { team_id: 's4-owned' });
  const nav = page.getByRole('button', { name: 'Team pages', exact: true });
  if (await nav.isVisible()) await nav.click();
  const currentTeam = page.getByTestId('team-current-selection');
  await currentTeam.getByText('Current team', { exact: true }).waitFor();
  await currentTeam.getByText('S4 Release', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Overview', exact: true }).click();
  await page.getByLabel('Details for S4 Release', { exact: true }).click();
  await text('Task summary').waitFor();
  await text('Pending 1 · Waiting review 1').waitFor();
  const release = result('teams.list').teams.find(({ id }) => id === 's4-owned');
  assert.equal(release.member_count, 1);
  await text('1 member').waitFor();
  await text('S4 publish notes').waitFor();
  await text('s5-reviewer').first().waitFor();
  assert.equal(await page.getByLabel('Open team S4 Private', { exact: true }).count(), 0);
  await page.screenshot({ path: shot(`teams-overview-${width}`) });
  await openTeamsPage(page, 'Kanban');
  await page.getByLabel('Open task S4 publish notes', { exact: true }).click();
  await text('Release checklist approved').waitFor();
  const taskDetails = page.getByLabel('Task details', { exact: true });
  await taskDetails.getByText('Duration · 1 s', { exact: true }).waitFor();
  await taskDetails.getByText(/^Posted · /).waitFor();
  await taskDetails.getByText('Pause task', { exact: true }).click();
  await taskDetails.getByText('Resume task', { exact: true }).waitFor();
  assert.deepEqual(result('teams.task.pause'), { status: 'paused' });
  await taskDetails.getByText('Resume task', { exact: true }).click();
  await taskDetails.getByText('Pause task', { exact: true }).waitFor();
  assert.deepEqual(result('teams.task.resume'), { status: 'pending' });
  for (const method of ['teams.task.pause', 'teams.task.resume']) {
    const { task_id, idempotency_key } = calls(method)[0].request.params;
    assert.equal(task_id, 's4-visible-task');
    assert.match(idempotency_key, /^[0-9a-f-]{36}$/);
  }
  const note = 'Ready to publish after the workspace check';
  await taskDetails.getByLabel('Task comment', { exact: true }).fill(`  ${note}  `);
  await taskDetails.getByRole('button', { name: 'Post comment', exact: true }).click();
  await taskDetails.getByText(note, { exact: true }).waitFor();
  const { comment } = result('teams.add_task_comment');
  assert.equal(comment.body, note);
  assert.match(calls('teams.add_task_comment')[0].request.params.idempotency_key, /^[0-9a-f-]{36}$/);
  await text('Back to tasks').click();
  await page.screenshot({ path: shot(`teams-kanban-${width}`) });

  const [blankEvidence, dispatcherClaim] = await invokePairedV1(page, [
    ['teams.workflow.approve_step', { task_id: 's5-review-task', grounding: { kind: 'exit_code', source: '  ', value: '' },
      idempotency_key: 's5-block-blank-grounding' }],
    ['teams.update_task', { task_id: 's4-visible-task', status: 'in_progress', metadata: { managed_by: 'dispatcher' },
      idempotency_key: 's5-block-forged-claim' }],
  ]);
  assert.equal(blankEvidence.error?.code, -32602);
  assert.match(blankEvidence.error.message, /must be non-empty/);
  assert.equal(dispatcherClaim.error?.code, -32601);
  assert.match(dispatcherClaim.error.message, /method unavailable on Web v1/);

  await page.getByRole('button', { name: 'Waiting review · 1', exact: true }).click();
  await page.getByLabel('Open task S5 review measurement', { exact: true }).click();
  await taskDetails.getByText('Approve task', { exact: true }).click();
  const approval = page.getByRole('alertdialog', { name: 'Approve task' });
  const confirmApproval = approval.getByRole('button', { name: 'Approve task', exact: true });
  assert.equal(await confirmApproval.isEnabled(), false);
  await approval.getByLabel('Evidence type', { exact: true }).click();
  await page.getByRole('option', { name: 'Exit code', exact: true }).click();
  await approval.getByLabel('Evidence source', { exact: true }).fill('Release fixture verification');
  await approval.getByLabel('Measured result', { exact: true }).fill('0');
  await confirmApproval.focus();
  await page.keyboard.press('Enter');
  await approval.waitFor({ state: 'hidden' });
  await taskDetails.getByText('Completed', { exact: true }).waitFor();
  await text('Back to tasks').click();
  await text('Completed · 1').waitFor();
  assert.deepEqual(result('teams.workflow.approve_step'), { status: 'completed' });

  const taskTitle = 'Review the rollout notes';
  await page.getByRole('button', { name: 'All statuses', exact: true }).click();
  await page.getByRole('button', { name: 'New task', exact: true }).click();
  const title = page.getByLabel('Task title', { exact: true });
  await title.fill('   ');
  assert.equal(await page.getByRole('button', { name: 'Create task', exact: true }).isEnabled(), false);
  assert.equal(calls('teams.create_task').length, 0);
  await title.fill(`  ${taskTitle}  `);
  await page.getByLabel('Task description', { exact: true }).fill('Cross-check the release summary.');
  await page.getByLabel('Task owner', { exact: true }).fill('s5-reviewer');
  await page.getByRole('radio', { name: 'High', exact: true }).click();
  await page.getByRole('button', { name: 'Create task', exact: true }).click();
  await page.getByLabel(`Open task ${taskTitle}`, { exact: true }).waitFor();
  const { task: createdTask } = result('teams.create_task');
  assert.equal(createdTask.subject, taskTitle);
  assert.equal(createdTask.owner, 's5-reviewer');
  assert.equal(createdTask.priority, 'high');
  assert.match(calls('teams.create_task')[0].request.params.idempotency_key, /^[0-9a-f-]{36}$/);

  await openTeamsPage(page, 'Plan');
  await page.getByLabel('Open plan task S4 publish notes', { exact: true }).waitFor();
  await page.screenshot({ path: shot(`teams-plan-${width}`) });
  await openTeamsPage(page, 'Replay');
  await text('Audit Trail').waitFor();
  await text('Select a task to view its replay.').waitFor();
  const replayTask = page.getByLabel('Replay task S4 publish notes', { exact: true });
  await replayTask.getByText('Pending · s5-reviewer', { exact: true }).waitFor();
  await replayTask.click();
  await page.getByTestId('replay-task-status').filter({ hasText: /^Pending · s5-reviewer$/ }).waitFor();
  await text('Ready for the release review').waitFor();
  await text('s5-reviewer · completed').waitFor();
  await text('Confidence 80%').waitFor();
  await page.getByText(/^Recorded · /).waitFor();
  const comments = result('teams.task.trace').comments;
  assert.ok(comments.some(({ id }) => id === 's5-comment'));
  assert.ok(comments.some(({ id, body }) => id === comment.id && body === note));
  assert.equal(result('teams.task.journal.list').journals[0].task_id, 's4-visible-task');
  await page.screenshot({ path: shot(`teams-replay-${width}`) });
  await openTeamsPage(page, 'ACP Workers');
  await text('Refresh ACP workers').waitFor();
  await text('Inspect and manage ACP sessions launched by agents.').waitFor();
  await page.screenshot({ path: shot(`teams-workers-${width}`) });

  await openTeamsPage(page, 'Overview');
  await text('Create from template').click();
  await page.getByLabel('Team template', { exact: true }).click();
  await page.getByRole('option', { name: 'code-review', exact: true }).click();
  const template = result('teams.list_templates').templates.find(({ name }) => name === 'code-review');
  assert.ok(template?.default_goal);
  await text(`Default goal · ${template.default_goal}`).waitFor();
  const name = 'S5 template lifecycle';
  await page.getByLabel('New team name', { exact: true }).fill(name);
  await page.getByLabel('Team goal', { exact: true }).fill('Review the isolated release fixture');
  await text('Create team').click();
  const creationDeadline = performance.now() + 15_000;
  while (calls('teams.create_from_template').length === 0 && performance.now() < creationDeadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  const { team_id: teamId } = result('teams.create_from_template');
  assert.ok(teamId);
  const openCreated = page.getByLabel(`Open team ${name}`, { exact: true });
  await openCreated.waitFor();
  const creation = calls('teams.create_from_template')[0].request.params;
  assert.deepEqual(creation, {
    template: 'code-review', team_name: name, goal: 'Review the isolated release fixture',
    idempotency_key: creation.idempotency_key,
  });
  const [repeatedCreate] = await invokePairedV1(page, [['teams.create_from_template', creation]]);
  assert.deepEqual(repeatedCreate.result, { team_id: teamId });
  const directory = page.getByTestId('team-workspace-content');
  for (const verb of ['Disband', 'Delete']) {
    const name = `${verb} team`;
    const method = `teams.${verb.toLowerCase()}`;
    const openConfirmation = directory.getByRole('button', { name, exact: true });
    await openConfirmation.click();
    const confirmation = page.getByRole('alertdialog', { name });
    await confirmation.getByRole('button', { name: 'Cancel', exact: true }).click();
    await confirmation.waitFor({ state: 'hidden' });
    assert.equal(calls(method).length, 0);
    await openConfirmation.click();
    await confirmation.getByRole('button', { name, exact: true }).click();
    await confirmation.waitFor({ state: 'hidden' });
    if (verb === 'Disband') await directory.getByRole('button', { name: 'Delete team', exact: true }).waitFor();
    else await openCreated.waitFor({ state: 'detached' });
    assert.deepEqual(result(method), { success: true });
    const { team_id, idempotency_key } = calls(method)[0].request.params;
    assert.equal(team_id, teamId);
    assert.match(idempotency_key, /^[0-9a-f-]{36}$/);
  }
  assert.match(calls('teams.create_from_template')[0].request.params.idempotency_key, /^[0-9a-f-]{36}$/);
  assert.ok(!result('teams.list').teams.some(({ id }) => id === teamId));
  assert.ok(teamChanges.length > 0, 'missing team directory invalidation');
  assert.ok(teamChanges.every((data) => data && Object.keys(data).length === 0), 'team invalidation carried resource metadata');
  step('teams_workspace', { width, teamId, directoryInvalidations: teamChanges.length, frames: frames.map(({ request, response, bytes }) => ({
    method: request.method, bytes, error: response.error?.code,
  })) });

  const denied = await invokePairedV1(page, [
    ['teams.task.trace', { task_id: 's4-other-task' }],
    ['teams.task.journal.list', { team_id: 's4-foreign' }],
    ['teams.task.skip', { task_id: 's4-visible-task' }],
    ['tools.invoke', {}],
  ]);
  assert.deepEqual(denied.map(({ error }) => error?.code), [-32009, -32009, -32030, -32601]);
  assert.ok(denied.every(({ result }) => result === undefined));
  assert.doesNotMatch(JSON.stringify(denied), /Private task description|Private exit journal/);
  step('teams_v1_boundaries', { width, codes: denied.map(({ error }) => error.code) });
}

async function invokePairedV1(page, requests) {
  return page.evaluate((calls) => new Promise((resolve, reject) => {
    const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/v1/ws`, 'aleph.protocol.v1');
    socket.binaryType = 'arraybuffer';
    const timer = setTimeout(() => finish(new Error('Paired Protocol v1 requests timed out')), 5000);
    const responses = [];
    let requestId = 1;
    function finish(error) {
      clearTimeout(timer);
      socket.close();
      if (error) reject(error);
      else resolve(responses);
    }
    function send(id, method, params) {
      const payload = new TextEncoder().encode(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
      const frame = new Uint8Array(payload.length + 4);
      new DataView(frame.buffer).setUint32(0, payload.length);
      frame.set(payload, 4);
      socket.send(frame);
    }
    socket.onerror = () => finish(new Error('Paired Protocol v1 socket failed'));
    socket.onopen = () => send(1, 'system.hello', {
      protocol: { major: 1, minor: 0 },
      client: { name: 'aleph-panel', version: '0.1.0', platform: 'web', ui_runtime: 'nsh' },
      features: [],
    });
    socket.onmessage = ({ data }) => {
      const response = JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
      if (response.id !== requestId) return;
      if (requestId === 1) {
        if (response.error) return finish(new Error('Paired Protocol v1 handshake failed'));
      } else {
        responses.push(response);
      }
      if (responses.length === calls.length) return finish();
      requestId += 1;
      send(requestId, ...calls[responses.length]);
    };
  }), requests);
}

async function verifyTeamDetails(page, frames, step, shot) {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Teams');
  await page.getByLabel('Details for S4 Release', { exact: true }).click();
  await page.getByText('Coordinate the release fixture', { exact: true }).waitFor();
  await page.getByText('s5-reviewer', { exact: true }).waitFor();
  const reads = frames.filter(({ request }) => request.method === 'teams.get');
  assert.equal(reads.length, 1);
  assert.deepEqual(reads[0].request.params, { team_id: 's4-owned', include_tasks: false });
  assert.deepEqual(reads[0].response.result.members.map(({ agent_id, role }) => [agent_id, role]),
    [['s5-reviewer', 'reviewer']]);
  assert.equal(Object.hasOwn(reads[0].response.result, 'tasks'), false);
  await page.screenshot({ path: shot('team-details-narrow') });
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  await openTeamsPage(page, 'Overview');
  assert.equal(await page.getByLabel('Open team S4 Private', { exact: true }).count(), 0);
  await page.setViewportSize({ width: 1100, height: 720 });
  step('team_details', { teamId: 's4-owned', members: 1, narrowWidth: 390 });
}

async function verifyTeamDisband(page, frames, step, teamName) {
  await page.setViewportSize({ width: 390, height: 844 });
  const detailPane = page.getByTestId('team-workspace-content');
  await detailPane.getByRole('button', { name: `Open team ${teamName}`, exact: true }).click();
  await detailPane.getByRole('button', { name: 'Team details', exact: true }).click();
  const disbandButton = detailPane.getByRole('button', { name: 'Disband team', exact: true });
  const disband = page.getByRole('alertdialog', { name: 'Disband team' });
  await disbandButton.click();
  await disband.getByRole('button', { name: 'Cancel', exact: true }).click();
  await disband.waitFor({ state: 'hidden' });
  assert.equal(frames.filter(({ request }) => request.method === 'teams.disband').length, 0);
  await disbandButton.click();
  await disband.getByRole('button', { name: 'Disband team', exact: true }).click();
  await disband.waitFor({ state: 'hidden' });
  await detailPane.getByText('Status · Disbanded', { exact: true }).waitFor();
  const writes = frames.filter(({ request }) => request.method === 'teams.disband');
  assert.equal(writes.length, 1);
  assert.equal(writes[0].request.params.team_id, 's4-owned');
  assert.equal(writes[0].response.result.success, true);
  assert.equal(frames.filter(({ request }) => request.method === 'teams.get').at(-1).response.result.team.status, 'disbanded');
  await page.setViewportSize({ width: 1100, height: 720 });
  step('team_disband_confirmed', { teamId: 's4-owned', status: 'disbanded', narrowWidth: 390 });
}

async function verifyTeamTaskActivity(page, fixture, frames, step, shot) {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Teams');
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  const detailReads = () => frames.filter(({ request }) => request.method === 'teams.task.get');
  assert.equal(detailReads().length, 0);
  await page.getByLabel('Open task S4 publish notes', { exact: true }).click();
  for (const detail of ['Publish the reviewed release checklist', 'Owner · s5-reviewer', 'Priority · high', 'Release checklist approved']) {
    await page.getByText(detail, { exact: true }).waitFor();
  }
  assert.equal(detailReads().length, 1);
  assert.deepEqual(detailReads()[0].request.params, { task_id: 's4-visible-task' });
  assert.deepEqual(detailReads()[0].response.result, { task: {
    id: 's4-visible-task', team_id: 's4-owned', description: 'Publish the reviewed release checklist',
    owner: 's5-reviewer', priority: 'high', result: 'Release checklist approved', dependency_count: 0,
    created_at: 1, started_at: null, completed_at: null,
  } });
  assert.equal(await page.getByText('Private task description', { exact: true }).count(), 0);
  const denied = await invokePairedV1(page, [['teams.task.get', { task_id: 's4-other-task' }]]);
  assert.equal(denied[0].error?.code, -32009);
  assert.equal(denied[0].result, undefined);
  assert.equal(JSON.stringify(denied[0]).includes('Private task description'), false);
  await page.getByText('Checked the release fixture', { exact: true }).waitFor();
  await page.getByText('Ready for the release review', { exact: true }).waitFor();
  await page.getByText('task completed · s5-reviewer', { exact: true }).waitFor();
  await page.getByText('Recorded the release decision', { exact: true }).waitFor();
  for (const detail of ['Keep the checklist', 'release.md', 'Publish the notes', 'Confidence 80%']) {
    await page.getByText(detail, { exact: true }).waitFor();
  }
  const journalReads = () => frames.filter(({ request }) => request.method === 'teams.task.journal.get');
  assert.equal(journalReads().length, 1);
  assert.deepEqual(journalReads()[0].request.params, { task_id: 's4-visible-task' });
  const { journal } = journalReads()[0].response.result;
  assert.deepEqual([journal.task_id, journal.summary, journal.decisions, journal.artifacts_ref, journal.next_steps, journal.confidence],
    ['s4-visible-task', 'Recorded the release decision', ['Keep the checklist'], ['release.md'], ['Publish the notes'], 80]);
  assert.equal(await page.getByText('Private exit journal', { exact: true }).count(), 0);

  const activity = [
    ['runs', 's5-run'], ['comments', 's5-comment'], ['events', 's5-visible-task-event'],
  ];
  for (const [kind, id] of activity) {
    const reads = frames.filter(({ request }) => request.method === `teams.list_task_${kind}`);
    assert.equal(reads.length, 1);
    assert.deepEqual(reads[0].request.params, {
      task_id: 's4-visible-task', ...(kind === 'events' ? { recent_only: true } : {}),
    });
    assert.deepEqual(reads[0].response.result[kind].map((row) => row.id), [id]);
  }
  const body = 'Ready to publish from the NSH task drawer';
  await page.getByLabel('Task comment', { exact: true }).fill(`  ${body}  `);
  await page.getByText('Post comment', { exact: true }).click();
  const commentWrites = () => frames.filter(({ request }) => request.method === 'teams.add_task_comment');
  const deadline = Date.now() + 5000;
  while (commentWrites().length === 0 && Date.now() < deadline) await page.waitForTimeout(50);
  const writes = commentWrites();
  assert.equal(writes.length, 1);
  assert.equal(writes[0].response.error, undefined, JSON.stringify(writes[0].response.error));
  await page.getByText(body, { exact: true }).waitFor();
  const { idempotency_key: key, ...params } = writes[0].request.params;
  assert.match(key, /^[0-9a-f-]{36}$/);
  assert.deepEqual(params, { task_id: 's4-visible-task', author: 'panel', body });
  const { id: commentId } = writes[0].response.result.comment;
  assert.ok(commentId);
  await page.getByText('Refresh task activity', { exact: true }).click();
  await page.getByText(body, { exact: true }).waitFor();
  assert.equal(await page.getByText(body, { exact: true }).count(), 1);
  const commentReads = frames.filter(({ request }) => request.method === 'teams.list_task_comments');
  assert.equal(commentReads.length, 2);
  assert.equal(commentReads[1].response.result.comments.find((comment) => comment.id === commentId)?.body, body);
  const rows = JSON.parse(execFileSync('python3', ['-c', `
import json, sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    print(json.dumps(db.execute('SELECT author, body FROM coord_task_comments WHERE task_id = ? AND id = ?',
                                ('s4-visible-task', sys.argv[2])).fetchall()))
`, fixture.observation_db, commentId], { encoding: 'utf8' }));
  assert.deepEqual(rows, [['panel', body]]);
  await page.screenshot({ path: shot('team-task-activity-narrow') });
  await page.getByText('Back to tasks', { exact: true }).click();
  await page.getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  assert.equal(journalReads().length, 2);
  assert.equal(journalReads()[1].response.result.journal.task_id, journal.task_id);
  assert.equal(await page.getByText('Recorded the release decision', { exact: true }).count(), 0);
  step('team_task_journal', { taskId: journal.task_id, reads: journalReads().length, narrowWidth: 390, removedOnClose: true });
  const subject = 'S5 manual release task';
  const description = 'Review the candidate before release.';
  const taskOwner = 's5-reviewer';
  const beforeCreate = frames.length;
  await page.getByRole('button', { name: 'New task', exact: true }).click();
  await page.getByLabel('Task title', { exact: true }).fill(`  ${subject}  `);
  await page.getByLabel('Task description', { exact: true }).fill(description);
  await page.getByLabel('Task owner', { exact: true }).fill(`  ${taskOwner}  `);
  await page.getByRole('radio', { name: 'High', exact: true }).click();
  await page.getByRole('button', { name: 'Create task', exact: true }).click();
  await page.getByLabel(`Open task ${subject}`, { exact: true }).waitFor();
  const creation = frames.slice(beforeCreate);
  const creates = creation.filter(({ request }) => request.method === 'teams.create_task');
  assert.equal(creates.length, 1);
  const { idempotency_key: createKey, ...createParams } = creates[0].request.params;
  assert.match(createKey, /^[0-9a-f-]{36}$/);
  assert.deepEqual(createParams, { team_id: 's4-owned', subject, description, owner: taskOwner, priority: 'high' });
  const { response } = creates[0];
  assert.equal(response.error, undefined, JSON.stringify(response.error));
  const { task } = response.result;
  assert.ok(task.id);
  assert.deepEqual([task.team_id, task.subject, task.description, task.status, task.owner, task.priority],
    ['s4-owned', subject, description, 'pending', taskOwner, 'high']);
  assert.ok(creation.some(({ request, response: reply }) => request.method === 'teams.list_tasks'
    && request.params.team_id === 's4-owned'
    && reply.result?.observation?.tasks?.some((row) => row.id === task.id)));
  const taskRows = JSON.parse(execFileSync('python3', ['-c', `
import json, sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    print(json.dumps(db.execute('SELECT id, team_id, description, status, owner, priority FROM coord_tasks WHERE subject = ?',
                                (sys.argv[2],)).fetchall()))
`, fixture.observation_db, subject], { encoding: 'utf8' }));
  assert.deepEqual(taskRows, [[task.id, 's4-owned', description, 'pending', taskOwner, 'high']]);
  await page.screenshot({ path: shot('team-task-create-narrow') });
  step('team_task_create', { taskId: task.id, teamId: task.team_id, narrowWidth: 390, persisted: true, owner: task.owner });
  await page.getByLabel(`Open task ${subject}`, { exact: true }).click();
  await page.getByText('No runs.', { exact: true }).waitFor();
  assert.deepEqual(journalReads().at(-1).request.params, { task_id: task.id });
  assert.deepEqual(journalReads().at(-1).response.result, { journal: null });
  assert.equal(await page.getByText('Exit journal', { exact: true }).count(), 0);
  const ownedDetailReads = () => detailReads().filter(({ request }) => request.params.task_id !== 's4-other-task');
  assert.deepEqual(ownedDetailReads().at(-1).request.params, { task_id: task.id });
  assert.equal(ownedDetailReads().at(-1).response.result.task.description, description);
  assert.equal(ownedDetailReads().at(-1).response.result.task.owner, taskOwner);
  await page.getByText(description, { exact: true }).waitFor();
  await page.getByText(`Owner · ${taskOwner}`, { exact: true }).waitFor();
  assert.equal(await page.getByText('Release checklist approved', { exact: true }).count(), 0);
  step('team_task_details', { taskIds: ['s4-visible-task', task.id], narrowWidth: 390, lazyRead: true, removedOnSwitch: true, foreignDenied: true });
  const transitions = [];
  for (const [verb, status, nextAction] of [['Pause', 'paused', 'Resume'], ['Resume', 'pending', 'Pause']]) {
    const method = `teams.task.${verb.toLowerCase()}`;
    const start = frames.length;
    await page.getByRole('button', { name: `${verb} task`, exact: true }).click();
    await page.getByRole('button', { name: `${nextAction} task`, exact: true }).waitFor({ state: 'visible' });
    const observed = frames.slice(start);
    const changes = observed.filter(({ request }) => request.method === method);
    assert.equal(changes.length, 1);
    const { request, response: reply } = changes[0];
    assert.match(request.params.idempotency_key, /^[0-9a-f-]{36}$/);
    assert.deepEqual(Object.keys(request.params).sort(), ['idempotency_key', 'task_id']);
    assert.equal(request.params.task_id, task.id);
    assert.deepEqual(reply.result, { status });
    assert.ok(observed.some(({ request: read, response: result }) => read.method === 'teams.list_tasks'
      && read.params.team_id === task.team_id
      && result.result?.observation?.tasks?.some((row) => row.id === task.id && row.status === status)));
    const persisted = JSON.parse(execFileSync('python3', ['-c', `
import json, sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    print(json.dumps(db.execute('SELECT status, owner FROM coord_tasks WHERE id = ?', (sys.argv[2],)).fetchall()))
`, fixture.observation_db, task.id], { encoding: 'utf8' }));
    assert.deepEqual(persisted, [[status, taskOwner]]);
    transitions.push({ method, status });
    await page.screenshot({ path: shot(`team-task-${status}-narrow`) });
  }
  step('team_task_lifecycle', { taskId: task.id, transitions, narrowWidth: 390, persisted: true });
  await page.getByText('Team details', { exact: true }).click();
  await page.getByText('Rename team', { exact: true }).click();
  const renamed = 'S4 Release readiness';
  const beforeRename = frames.length;
  await page.getByLabel('Team name', { exact: true }).fill(`  ${renamed}  `);
  await page.getByText('Save team name', { exact: true }).click();
  try {
    await page.getByText('Rename team', { exact: true }).waitFor();
  } catch (error) {
    await page.screenshot({ path: shot('team-rename-failure') });
    const calls = frames.slice(beforeRename).map(({ request, response }) => [request.method, response.error?.code]);
    throw new Error(`Team rename did not return to details. Core calls: ${JSON.stringify(calls)}`, { cause: error });
  }
  const renameFrames = frames.slice(beforeRename);
  const renames = renameFrames.filter(({ request }) => request.method === 'teams.rename');
  assert.equal(renames.length, 1);
  const { idempotency_key: renameKey, ...renameParams } = renames[0].request.params;
  assert.match(renameKey, /^[0-9a-f-]{36}$/);
  assert.deepEqual(renameParams, { team_id: 's4-owned', name: renamed });
  assert.deepEqual(renames[0].response.result, { ok: true });
  assert.ok(renameFrames.some(({ request, response }) => request.method === 'teams.get'
    && request.params.team_id === 's4-owned' && response.result?.team?.name === renamed));
  const teamRows = JSON.parse(execFileSync('python3', ['-c', `
import json, pathlib, sqlite3, sys
with sqlite3.connect(pathlib.Path(sys.argv[1]).with_name('teams.db')) as db:
    print(json.dumps(db.execute('SELECT id, name FROM teams WHERE id IN (?, ?) ORDER BY id',
                                ('s4-owned', 's4-foreign')).fetchall()))
`, fixture.observation_db], { encoding: 'utf8' }));
  assert.deepEqual(teamRows, [['s4-foreign', 'S4 Private'], ['s4-owned', renamed]]);
  await page.screenshot({ path: shot('team-renamed-narrow') });
  await openTeamsPage(page, 'Overview');
  await page.getByLabel(`Open team ${renamed}`, { exact: true }).waitFor();
  step('team_rename', { teamId: 's4-owned', teamName: renamed, narrowWidth: 390, persisted: true, listed: true });
  await page.setViewportSize({ width: 1100, height: 720 });
  step('team_task_activity', { taskId: 's4-visible-task', reads: activity.length, commentId, commentPersisted: true, narrowWidth: 390 });
  return renamed;
}

async function verifyObservation(page, fixture, frames, step, shot) {
  await openPanelModule(page, 'Teams');
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByText('S4 publish notes', { exact: true }).waitFor();
  await page.getByText('Pending · 1', { exact: true }).waitFor();
  await page.getByText('Blocked · 0', { exact: true }).waitFor();
  assert.equal(await page.getByText('S4 Private', { exact: true }).count(), 0);
  await page.screenshot({ path: shot('observation-baseline') });

  function writeFixture(count, status) {
    execFileSync('python3', ['-c', `
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    for _ in range(int(sys.argv[2])):
        db.execute("UPDATE coord_tasks SET status = ? WHERE id = 's4-visible-task'", (sys.argv[3],))
`, fixture.observation_db, String(count), status]);
  }
  writeFixture(1, 'completed');
  await page.getByText('Refresh tasks', { exact: true }).click();
  await page.getByText('Completed · 1', { exact: true }).waitFor();
  writeFixture(257, 'paused');
  await page.getByText('Refresh tasks', { exact: true }).click();
  await page.getByText('Paused · 1', { exact: true }).waitFor();
  await page.setViewportSize({ width: 390, height: 720 });
  await page.getByTestId('team-column-paused').getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  await page.getByTestId('drag-team-task-s4-visible-task').waitFor({ state: 'hidden' });
  await page.screenshot({ path: shot('observation-recovered-narrow') });
  await page.setViewportSize({ width: 1100, height: 720 });
  await page.getByTestId('team-pages-button').waitFor({ state: 'hidden' });
  await openTeamsPage(page, 'Overview');
  await page.getByLabel('Open team S4 Release', { exact: true }).waitFor();
  assert.equal(await page.getByLabel('Open team S4 Private', { exact: true }).count(), 0);

  const reads = frames.filter(({ request }) => request.method === 'teams.list_tasks');
  const statuses = reads.map(({ response }) => response.result?.observation?.status);
  assert.equal(reads[0].request.params.observation.cursor, undefined);
  const resync = statuses.indexOf('resync_required');
  assert.ok(resync > 0, `retention expiry was not observed: ${statuses}`);
  assert.equal(typeof reads[resync].request.params.observation.cursor, 'string');
  assert.equal(reads[resync + 1].request.params.observation.cursor, undefined);
  assert.equal(statuses[resync + 1], 'snapshot');
  assert.deepEqual([...new Set(frames.map(({ request }) => request.method))].sort(),
    ['teams.list', 'teams.list_tasks']);
  step('scoped_task_observation', { statuses, privateTeamVisible: false, narrowWidth: 390 });

  writeFixture(1, 'pending');
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByLabel('Search tasks', { exact: true }).fill('no matching fixture');
  await page.getByText('No matching tasks', { exact: true }).waitFor();
  await page.getByLabel('Search tasks', { exact: true }).fill('PUBLISH');
  await page.getByLabel('Open task S4 publish notes', { exact: true }).click();
  const taskDetails = page.getByLabel('Task details', { exact: true });
  await taskDetails.getByText('Start task', { exact: true }).click();
  await taskDetails.getByText('Complete task', { exact: true }).click();
  const confirmation = page.getByRole('alertdialog', { name: 'Complete task' });
  const confirm = confirmation.getByRole('button', { name: 'Complete task', exact: true });
  await confirm.click();
  await taskDetails.getByText('Completed', { exact: true }).waitFor();
  const writes = frames.filter(({ request }) => request.method === 'teams.update_task');
  assert.deepEqual(writes.map(({ request, response }) => [request.params.task_id, request.params.status, response.result.task.status]), [
    ['s4-visible-task', 'in_progress', 'in_progress'], ['s4-visible-task', 'completed', 'completed'],
  ]);
  await page.screenshot({ path: shot('team-lifecycle-completed') });
  step('scoped_task_lifecycle', { taskId: 's4-visible-task', transitions: ['in_progress', 'completed'] });
  await openTeamsPage(page, 'Overview');
  await page.setViewportSize({ width: 2000, height: 720 });
  writeFixture(1, 'pending');
  await page.getByLabel('Open team S4 Release', { exact: true }).click();
  await page.getByLabel('Search tasks', { exact: true }).fill('');
  const moves = () => frames.filter(({ request }) => request.method === 'teams.update_task').slice(writes.length);
  async function dropOn(source, destination) {
    const from = await page.getByTestId(`team-column-${source}`).getByTestId('drag-team-task-s4-visible-task').boundingBox();
    const to = await page.getByTestId(`team-column-${destination}`).boundingBox();
    assert.ok(from && to && to.x + to.width / 2 < page.viewportSize().width, `Drag target ${destination} is not visible`);
    await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
    await page.mouse.down();
    try {
      await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 12 });
    } finally {
      await page.mouse.up();
    }
  }
  await dropOn('pending', 'in_progress');
  await page.getByTestId('team-column-in_progress').getByTestId('drag-team-task-s4-visible-task').waitFor();
  await dropOn('in_progress', 'completed');
  await confirmation.getByRole('button', { name: 'Keep task status', exact: true }).click();
  await confirmation.waitFor({ state: 'hidden' });
  assert.equal(moves().length, 1);
  await dropOn('in_progress', 'completed');
  await confirm.click();
  await confirmation.waitFor({ state: 'hidden' });
  await page.getByTestId('team-column-completed').getByLabel('Open task S4 publish notes', { exact: true }).waitFor();
  assert.deepEqual(moves().map(({ response }) => response.result.task.status), ['in_progress', 'completed']);
  await page.screenshot({ path: shot('team-drag-completed') });
  step('scoped_task_drag', { transitions: ['in_progress', 'completed'], cancelledWithoutWrite: true });
  await openTeamsPage(page, 'Overview');
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function openPanelModule(page, label) {
  const row = page.getByRole('button', { name: `Open ${label}`, exact: true }).first();
  const switcher = page.getByRole('button', { name: 'Chat tools and pages', exact: true });
  const compactMore = page.getByRole('button', { name: /^More(?:,|$)/ });
  await row.or(switcher).or(compactMore).first().waitFor();
  if (await row.isVisible()) {
    await row.click();
    return;
  }
  if (await switcher.isVisible()) await switcher.click();
  else await compactMore.click();
  await page.getByRole('button', { name: `More: ${label}`, exact: true }).click();
}

async function openDashboardSection(page, label) {
  const nav = page.getByLabel('Dashboard navigation', { exact: true });
  if (!await nav.isVisible()) await page.getByRole('button', { name: /^(?:Back to )?Dashboard menu$/i }).click();
  await nav.getByLabel(label, { exact: true }).click();
}

async function openDashboardHome(page) {
  await openPanelModule(page, 'Dashboard');
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
}

async function verifyDashboard(page, frames, fixture, browser, step, shot) {
  const { system, memory, runtimes, activity } = frames;
  const width = fixture.viewport_width ?? 1100;
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  const index = await page.goto(`${fixture.origin}/dashboard`);
  assert.equal(new URL(page.url()).hash, '#/dashboard');
  assert.equal(new URL(index.request().redirectedFrom().url()).pathname, '/dashboard');
  const nav = page.getByLabel('Dashboard navigation', { exact: true });
  await nav.waitFor();
  assert.deepEqual(await nav.getByRole('button').allTextContents(), [
    'Agent Trace', 'Subagents', 'Scheduled Tasks', 'Server Logs', 'Runtimes', 'Usage',
  ]);
  assert.equal(await page.getByLabel('Open Chat', { exact: true }).count(), 0);
  if (width === 390) {
    assert.equal(await page.getByText('Active tasks', { exact: true }).count(), 0);
    await page.screenshot({ path: shot('dashboard-menu') });
  } else {
    assert.equal(await page.getByText('Connected', { exact: true }).count(), 1);
    const main = await page.getByRole('main').boundingBox();
    const rail = await nav.boundingBox();
    assert.ok(rail.x + rail.width <= main.x);
  }
  await openDashboardHome(page);
  await page.getByText(/^Platform · /).waitFor();
  await page.getByText(/^\d+ facts · \d+ memories$/).waitFor();
  assert.equal(new URL(page.url()).hash, '#/dashboard/overview');
  const info = system.find(({ response }) => !!response.result?.version).response.result;
  assert.ok(info.cpu_count > 0);
  await page.getByText(`Platform · ${info.platform}`, { exact: true }).waitFor();
  const stats = memory.find(({ response }) => !!response.result).response.result;
  assert.deepEqual(memory.at(-1).request.params, { agent_id: 'main' });
  await page.getByText(`${stats.totalFacts} facts · ${stats.totalMemories} memories`, { exact: true }).waitFor();
  const total = activity.find(({ response }) => Number.isSafeInteger(response.result?.active_total))?.response.result.active_total;
  assert.equal(total, 0);
  await page.getByText('0', { exact: true }).waitFor();
  assert.equal(await page.getByRole('button', { name: 'Restart Gateway', exact: true }).count(), 0);
  await page.screenshot({ path: shot('dashboard-home') });
  const beforeReconnect = activity.length;
  await page.getByRole('button', { name: 'Reconnect Gateway', exact: true }).click();
  await page.waitForFunction(() => location.hash === '#/dashboard/overview');
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  const activityDeadline = Date.now() + 15_000;
  while (activity.length === beforeReconnect && Date.now() < activityDeadline) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.ok(activity.length > beforeReconnect, 'Dashboard must reread task counts after reconnect');
  if (width === 390) await page.getByRole('button', { name: 'Dashboard menu', exact: true }).waitFor();

  const beforeDisconnect = activity.length;
  await page.getByRole('button', { name: 'Disconnect from Gateway', exact: true }).click();
  await page.getByText('Disconnected from Aleph', { exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, '#/dashboard/overview');
  assert.equal(await page.getByText('Active tasks', { exact: true }).count(), 0);
  assert.equal(await page.getByPlaceholder('Pairing ticket or device token').count(), 0);
  await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  await page.getByText(`Platform · ${info.platform}`, { exact: true }).waitFor();
  assert.ok(activity.length > beforeDisconnect, 'Explicit reconnect must refresh the same Dashboard route');
  assert.equal(new URL(page.url()).hash, '#/dashboard/overview');

  const memberContext = await browser.newContext({ locale: 'en-US', viewport: { width, height: 844 } });
  try {
    const member = await memberContext.newPage();
    const memberActivity = recordRpcFrames(member, 'activity.stats');
    const memberJoins = recordTopicFrames(member, 'presence.joined');
    const memberLeaves = recordTopicFrames(member, 'presence.left');
    await member.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/overview`);
    await member.getByPlaceholder('Pairing ticket or device token').fill(fixture.dashboard_member_ticket);
    await member.getByText('Pair with ticket').click();
    await member.getByText('Administrator access required', { exact: true }).first().waitFor();
    assert.equal(memberActivity[0]?.response.error?.code, -32000);
    await page.getByText('A client connected', { exact: true }).first().waitFor();
    assert.ok(frames.joined.length > 0);
    for (const data of frames.joined) {
      assert.deepEqual(Object.keys(data), ['timestamp']);
      assert.ok(Number.isSafeInteger(data.timestamp) && data.timestamp > 0);
    }
    await page.getByRole('button', { name: 'Clear activity', exact: true }).click();
    await page.getByText('No recent activity', { exact: true }).waitFor();
    const second = await memberContext.newPage();
    await second.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/overview`);
    await second.getByText('Administrator access required', { exact: true }).first().waitFor();
    await page.getByText('A client connected', { exact: true }).first().waitFor();
    await second.close();
    await page.getByText('A client disconnected', { exact: true }).first().waitFor();
    assert.ok(frames.left.length > 0);
    for (const data of frames.left) {
      assert.deepEqual(Object.keys(data), ['timestamp']);
      assert.ok(Number.isSafeInteger(data.timestamp) && data.timestamp > 0);
    }
    assert.deepEqual(memberJoins, []);
    assert.deepEqual(memberLeaves, []);
    await page.screenshot({ path: shot('dashboard-activity') });
  } finally {
    await memberContext.close();
  }

  await page.getByRole('button', { name: 'View all logs', exact: true }).click();
  await page.getByRole('button', { name: 'Refresh Gateway logs', exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, '#/dashboard/logs');
  await page.goBack();
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  await page.goForward();
  await page.getByRole('button', { name: 'Refresh Gateway logs', exact: true }).waitFor();
  await page.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/runtimes`);
  await page.getByRole('button', { name: 'Rescan runtimes', exact: true }).click();
  await page.getByText('Checking runtimes…', { exact: true }).waitFor({ state: 'hidden' });
  const inventory = runtimes.find(({ request }) => request.method === 'runtimes.refresh')?.response.result.runtimes;
  assert.ok(inventory?.length > 0);
  await page.getByText(inventory[0].name, { exact: true }).first().waitFor();
  await page.screenshot({ path: shot('dashboard-runtimes') });
  await page.reload();
  await page.getByRole('button', { name: 'Rescan runtimes', exact: true }).waitFor();
  for (const [section, text] of [
    ['trace', 'Waiting for agent trace events…'], ['subagents', 'No subagents in visible sessions.'],
    ['cron', 'New scheduled job'], ['usage', 'Run slots'],
  ]) {
    await page.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/${section}`);
    await page.getByText(text, { exact: true }).waitFor();
  }
  await openDashboardHome(page);
  await page.goto(`${fixture.origin}${PANEL_PATH}#/settings/general`);
  await page.getByRole('button', { name: 'Chinese', exact: true }).click();
  await page.getByText('语言已保存', { exact: true }).waitFor();
  await page.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/overview`);
  const dashboardMenu = width === 390
    ? page.getByRole('button', { name: '仪表盘菜单', exact: true })
    : page.getByRole('navigation', { name: '仪表盘导航', exact: true });
  await dashboardMenu.waitFor();
  await page.getByText('活跃任务', { exact: true }).waitFor();
  await page.getByRole('button', { name: '断开 Gateway 连接', exact: true }).waitFor();
  await page.screenshot({ path: shot('dashboard-home-zh') });
  await page.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/usage`);
  await page.getByText('运行槽位', { exact: true }).waitFor();
  await page.goto(`${fixture.origin}${PANEL_PATH}#/settings/general`);
  await page.getByRole('button', { name: '英语', exact: true }).click();
  await page.getByText('Language saved', { exact: true }).waitFor();
  await page.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/overview`);
  await page.getByText('Active tasks', { exact: true }).waitFor();
  step('dashboard_overview_and_sections', { width, runtimes: inventory.length, platform: info.platform,
    activeTotal: total, memberDenial: -32000, adminPresenceMinimized: true, memberPresenceEvents: 0,
    coldRoute: true, history: true, routeReload: true, chineseHome: true, chineseUsage: true, manualDisconnect: true });
}

async function verifyScheduledJobs(page, jobId, frames, step, shot, toggle, action, width = 390, preview = false) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  const origin = new URL(page.url()).origin;
  const bookmark = preview ? '#/dashboard/cron' : '#/dashboard/tasks';
  const destination = `${origin}${PANEL_PATH}${bookmark}`;
  const reminder = page.getByText('S5 release reminder · Disabled', { exact: true });
  if (preview) {
    const overview = `${origin}${PANEL_PATH}#/dashboard/overview`;
    await page.goto(overview);
    await page.getByText('Gateway: healthy', { exact: true }).waitFor();
    const legacy = `${origin}/dashboard/cron`;
    const response = await page.goto(legacy);
    const redirect = response?.request().redirectedFrom();
    assert.equal(redirect?.url(), legacy);
    const redirectResponse = await redirect.response();
    assert.equal(redirectResponse?.status(), 307);
    assert.equal(redirectResponse?.headers()['cache-control'], 'no-store');
    await page.waitForURL(destination);
    await reminder.waitFor();
    await page.goBack();
    await page.waitForURL(overview);
    await page.getByText('Gateway: healthy', { exact: true }).waitFor();
    await page.goForward();
    await page.waitForURL(destination);
  } else {
    await page.goto(destination);
  }
  await reminder.waitFor();
  await page.reload();
  await reminder.waitFor();
  assert.equal(page.url(), destination);
  const beforeOpen = frames.length;
  await page.getByRole('button', { name: 'Open scheduled job S5 release reminder' }).click();
  await page.getByText(/^Schedule · Once · /).waitFor();
  await page.getByText('Last delivery · Delivered', { exact: true }).waitFor();
  await page.getByText('Failure alert · After 3 consecutive failures', { exact: true }).waitFor();
  await page.getByText('Cooldown · 90 seconds', { exact: true }).waitFor();
  await page.getByText('Alert target · Memory', { exact: true }).waitFor();
  await page.getByText('Delivery · Delivered', { exact: true }).waitFor();
  await page.getByText('23 ms', { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.innerWidth), width);
  const listed = frames.slice(0, beforeOpen).filter(({ request }) => request.method === 'cron.list').at(-1);
  const job = listed?.response.result.jobs.find(({ id }) => id === jobId);
  assert.ok(job, 'Expected the scheduled job to come from Core');
  assert.deepEqual(job.schedule_kind, { kind: 'at', at: 1893456000000, delete_after_run: false });
  assert.equal(job.enabled, false);
  assert.equal(job.last_delivery_status, 'delivered');
  assert.deepEqual(job.failure_alert, { after: 3, cooldown_ms: 90000,
    target: { kind: 'Memory', tags: [], importance: null } });
  const detailReads = frames.slice(beforeOpen).filter(({ request }) => request.method === 'cron.runs');
  assert.equal(detailReads.length, 1);
  const [history] = detailReads;
  assert.deepEqual(history.request.params, { job_id: jobId, limit: 20 });
  assert.deepEqual(history.response.result.runs.map(({ id, status, delivery_status }) => [id, status, delivery_status]),
    [['s5-fixture-run', 'ok', 'Delivered']]);
  await page.screenshot({ path: shot('scheduled-job-narrow') });
  if (toggle) {
    const before = frames.length;
    await page.getByText('Enable scheduled job', { exact: true }).click();
    await page.getByText('Job status · Enabled', { exact: true }).waitFor();
    const progressed = frames.slice(before);
    const writes = progressed.filter(({ request }) => !['cron.list', 'cron.runs'].includes(request.method));
    assert.deepEqual(writes.map(({ request }) => request.method), ['cron.toggle']);
    const [toggled] = writes;
    const refreshed = progressed.find(({ request }) => request.method === 'cron.list');
    assert.deepEqual(toggled.request.params, { job_id: jobId, enabled: true });
    assert.deepEqual(toggled.response.result, { job_id: jobId, enabled: true });
    assert.equal(refreshed.response.result.jobs.find(({ id }) => id === jobId).enabled, true);
    await page.screenshot({ path: shot('scheduled-job-enabled-narrow') });
    step('scheduled_job_enabled', { width, jobId });
  }
  if (action === 'run') {
    const before = frames.length;
    await page.getByText('Run scheduled job now', { exact: true }).click();
    await page.getByText('Run queued. Check Recent runs for its result.', { exact: true }).waitFor();
    const progressed = frames.slice(before);
    const writes = progressed.filter(({ request }) => !['cron.list', 'cron.runs'].includes(request.method));
    assert.deepEqual(writes.map(({ request }) => request.method), ['cron.run']);
    assert.deepEqual(writes[0].request.params, { job_id: jobId });
    assert.equal(writes[0].response.result.triggered, jobId);
    assert.equal(writes[0].response.result.status, 'queued');
    assert.ok(progressed.some(({ request, response }) => request.method === 'cron.list' &&
      response.result.jobs.some(({ id }) => id === jobId)));
    await page.screenshot({ path: shot('scheduled-job-queued-narrow') });
    step('scheduled_job_queued', { width, jobId });
  }
  if (action === 'delete') {
    const before = frames.length;
    await page.getByText('Delete scheduled job', { exact: true }).click();
    await page.getByText('Cancel deletion', { exact: true }).click();
    await page.getByText('Confirm job deletion', { exact: true }).waitFor({ state: 'hidden' });
    assert.equal(frames.length, before);
    await page.getByText('Delete scheduled job', { exact: true }).click();
    await page.getByText('Confirm job deletion', { exact: true }).click();
    await page.getByText('Scheduled job deleted.', { exact: true }).waitFor();
    await page.getByText('No scheduled jobs.', { exact: true }).waitFor();
    const progressed = frames.slice(before);
    const writes = progressed.filter(({ request }) => !['cron.list', 'cron.runs'].includes(request.method));
    assert.deepEqual(writes.map(({ request }) => request.method), ['cron.delete']);
    assert.deepEqual(writes[0].request.params, { job_id: jobId });
    assert.deepEqual(writes[0].response.result, { deleted: jobId });
    const refreshed = progressed.find(({ request }) => request.method === 'cron.list');
    assert.equal(refreshed.response.result.jobs.some(({ id }) => id === jobId), false);
    await page.screenshot({ path: shot('scheduled-job-deleted-narrow') });
    step('scheduled_job_deleted', { width, jobId });
  } else {
    const row = page.getByText(`S5 release reminder · ${toggle ? 'Enabled' : 'Disabled'}`, { exact: true });
    const back = page.getByText('Back to task list', { exact: true });
    if (width === 390) {
      await back.waitFor();
      assert.equal(await row.isVisible(), false);
      await back.click();
      await row.waitFor();
    } else {
      await row.waitFor();
      assert.equal(await back.isVisible(), false);
      await page.getByText('Recent runs', { exact: true }).waitFor();
    }
  }
  const beforeOverview = frames.length;
  await openDashboardHome(page);
  if (!toggle && !action && !preview) {
    await page.getByLabel('S5 release reminder, oldest to newest: ok', { exact: true }).waitFor();
    const trend = frames.slice(beforeOverview).find(({ request }) => request.method === 'cron.runs' && request.params.job_id === jobId);
    assert.equal(trend.response.result.runs[0].id, 's5-fixture-run');
    await page.screenshot({ path: shot('overview-scheduled-activity') });
    step('overview_scheduled_activity', { width, jobId, runId: 's5-fixture-run' });
  }
  await page.setViewportSize({ width: 1100, height: 720 });
  step('scheduled_job_and_run_history', { width, jobId, enabled: false, runCount: 1,
    bookmark, legacyBookmark: preview, lastDelivery: job.last_delivery_status,
    failureAlert: { after: job.failure_alert.after, cooldownMs: job.failure_alert.cooldown_ms,
      target: job.failure_alert.target.kind } });
}

async function verifyScheduledJobEditor(page, frames, step, shot, width = 390) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  await openDashboardSection(page, 'Open scheduled jobs');
  const beforePreset = frames.length;
  await page.getByText('Quick create', { exact: true }).click();
  await page.getByText('Daily 9 AM digest', { exact: true }).click();
  assert.equal(await page.getByRole('textbox', { name: 'Schedule value', exact: true }).inputValue(), '0 0 9 * * *');
  await page.getByText('Return to scheduled jobs', { exact: true }).click();
  assert.equal(frames.slice(beforePreset).some(({ request }) => request.method === 'cron.create'), false);
  await page.getByText('New scheduled job', { exact: true }).click();
  await page.getByRole('textbox', { name: 'Job name', exact: true }).fill('S5 created reminder');
  await page.getByRole('textbox', { name: 'Scheduled job prompt', exact: true }).fill('Synthetic schedule editor prompt');
  await page.getByRole('radio', { name: 'One time', exact: true }).click();
  await page.getByRole('textbox', { name: 'Schedule value', exact: true }).fill('2030-01-01T01:00:00+01:00');
  await page.getByRole('textbox', { name: 'Scheduled job tags', exact: true }).fill('qa, s5');
  await page.getByRole('checkbox', { name: 'Enable failure alert', exact: true }).click();
  await page.getByRole('textbox', { name: 'Failure threshold', exact: true }).fill('3');
  await page.getByRole('textbox', { name: 'Failure alert cooldown', exact: true }).fill('90000');
  await page.getByRole('textbox', { name: 'Failure alert channel', exact: true }).fill('qa-channel');
  await page.getByRole('textbox', { name: 'Failure alert conversation', exact: true }).fill('qa-conversation');
  await page.getByText('Create scheduled job', { exact: true }).click();
  await page.getByText('Scheduled job created.', { exact: true }).waitFor();
  const createFrame = frames.find(({ request }) => request.method === 'cron.create');
  assert.deepEqual(createFrame.request.params.schedule_kind, { kind: 'at', at: 1893456000000, delete_after_run: true });
  const alert = createFrame.request.params.failure_alert;
  assert.deepEqual(alert, { after: 3, cooldown_ms: 90000,
    target: { kind: 'Gateway', channel: 'qa-channel', chat_id: 'qa-conversation' } });
  const savedAlert = createFrame.response.result.job.failure_alert;
  assert.deepEqual(savedAlert, { ...alert, target: { ...alert.target, format: null } });
  const id = createFrame.response.result.job.id;
  assert.ok(id);
  await page.getByRole('button', { name: 'Open scheduled job S5 created reminder', exact: true }).click();
  await page.getByText('Failure alert · After 3 consecutive failures', { exact: true }).waitFor();
  await page.getByText('No recorded runs.', { exact: true }).waitFor();
  await page.getByText('Edit scheduled job', { exact: true }).click();
  async function saveChanges() {
    const before = frames.length;
    await page.getByText('Save job changes', { exact: true }).click();
    try {
      await page.getByText('Save job changes', { exact: true }).waitFor({ state: 'hidden' });
      await page.getByText('Scheduled job updated.', { exact: true }).waitFor();
    } catch (cause) {
      const replies = frames.slice(before).map(({ request, response }) => ({ method: request.method, error: response.error }));
      throw new Error(`Scheduled job update did not appear: ${JSON.stringify(replies)}`, { cause });
    }
  }
  await page.getByRole('textbox', { name: 'Job name', exact: true }).fill('S5 created reminder revised');
  await saveChanges();
  await page.getByText('S5 created reminder revised', { exact: true }).waitFor();
  const updateFrame = frames.find(({ request }) => request.method === 'cron.update');
  assert.deepEqual(updateFrame.request.params, { job_id: id, name: 'S5 created reminder revised' });
  assert.deepEqual(updateFrame.response.result.job.schedule_kind, createFrame.request.params.schedule_kind);
  assert.deepEqual(updateFrame.response.result.job.failure_alert, savedAlert);
  await page.screenshot({ path: shot('scheduled-job-edited-narrow') });
  for (const target of [
    { kind: 'Memory', saved: { kind: 'Memory', tags: [], importance: null } },
    { kind: 'Webhook', url: 'https://cron-alert.invalid/s5',
      saved: { kind: 'Webhook', url: 'https://cron-alert.invalid/s5', method: null, headers: null } },
  ]) {
    const firstFrame = frames.length;
    await page.getByText('Edit scheduled job', { exact: true }).click();
    await page.getByRole('radio', { name: `Alert via ${target.kind}`, exact: true }).click();
    if (target.url) await page.getByRole('textbox', { name: 'Failure alert webhook URL', exact: true }).fill(target.url);
    await saveChanges();
    const update = frames.slice(firstFrame).find(({ request }) => request.method === 'cron.update');
    const requestedTarget = target.url ? { kind: target.kind, url: target.url } : { kind: target.kind };
    assert.deepEqual(update.request.params, { job_id: id, failure_alert: { ...alert, target: requestedTarget } });
    assert.deepEqual(update.response.result.job.failure_alert, { ...alert, target: target.saved });
    await page.getByText(`Alert target · ${target.kind}`, { exact: true }).waitFor();
    const readback = frames.slice(firstFrame).find(({ request, response }) =>
      request.method === 'cron.list' && response.result?.jobs.some((job) =>
        job.id === id && job.failure_alert?.target.kind === target.kind));
    assert.ok(readback, `missing confirmed ${target.kind} alert inventory`);
    const found = readback.response.result.jobs.find((job) => job.id === id);
    assert.equal(found.enabled, false);
    assert.deepEqual(found.failure_alert, update.response.result.job.failure_alert);
  }
  const beforeClear = frames.length;
  await page.getByText('Edit scheduled job', { exact: true }).click();
  await page.getByRole('checkbox', { name: 'Enable failure alert', exact: true }).click();
  await saveChanges();
  await page.getByText('Failure alert · After 3 consecutive failures', { exact: true }).waitFor({ state: 'hidden' });
  const clearFrame = frames.slice(beforeClear).find(({ request }) => request.method === 'cron.update');
  assert.deepEqual(clearFrame.request.params, { job_id: id, failure_alert: null });
  assert.equal(clearFrame.response.result.job.failure_alert ?? null, null);
  await page.getByText('No recorded runs.', { exact: true }).waitFor();
  assert.equal(await page.getByText('Failure alert · After 3 consecutive failures', { exact: true }).count(), 0);
  assert.equal(await page.evaluate(() => window.innerWidth), width);
  if (width === 390) await page.getByText('Back to task list', { exact: true }).click();
  await openDashboardHome(page);
  await page.setViewportSize({ width: 1100, height: 720 });
  step('scheduled_job_edited', { width, jobId: id, presetDraft: true,
    failureAlert: { targets: ['Gateway', 'Memory', 'Webhook'], added: true, preserved: true, cleared: true } });
}

async function verifyScheduledHeartbeat(page, frames, events, step, shot, width = 390) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  const origin = new URL(page.url()).origin;
  await page.goto(`${origin}${PANEL_PATH}#/dashboard/heartbeat`);
  await page.getByText('No Heartbeat tasks.', { exact: true }).waitFor();
  await page.getByText('New task', { exact: true }).click();
  await page.getByRole('textbox', { name: 'Heartbeat task name', exact: true }).fill('QA Heartbeat');
  assert.equal(await page.getByRole('textbox', { name: 'Heartbeat agent ID', exact: true }).inputValue(), 'main');
  await page.getByRole('textbox', { name: 'Heartbeat interval', exact: true }).fill('5m');
  await page.getByRole('textbox', { name: 'Heartbeat probe tool', exact: true }).fill('qa.unavailable_probe');
  await page.getByText('Save task', { exact: true }).click();
  await page.getByText('Agent main · Enabled', { exact: true }).waitFor();
  const task = frames.find(({ request }) => request.method === 'heartbeat.create')?.response.result.task;
  assert.equal(task.interval_ms, 300000);
  assert.equal(task.probe.tool_name, 'qa.unavailable_probe');

  const changed = await projectRoomRpc(page, 'heartbeat.update', { task_id: task.id, name: 'QA Heartbeat renamed' });
  assert.equal(changed.result.task.id, task.id);
  await page.getByText('QA Heartbeat renamed', { exact: true }).waitFor();
  assert.ok(events.some((event) => event.task_id === task.id && event.change === 'updated'));

  await page.getByText('Disable task', { exact: true }).click();
  await page.getByText('Agent main · Disabled', { exact: true }).waitFor();
  await page.getByText('Enable task', { exact: true }).click();
  await page.getByText('Agent main · Enabled', { exact: true }).waitFor();
  await page.getByText('Run now', { exact: true }).click();
  await page.getByText('Run requested.', { exact: true }).waitFor();
  assert.equal(frames.find(({ request }) => request.method === 'heartbeat.wake')?.response.result.status, 'queued');
  await page.getByText(/^L1 probe · /).waitFor({ timeout: 30000 });
  const history = frames.filter(({ request }) => request.method === 'heartbeat.runs').at(-1);
  assert.equal(history.request.params.task_id, task.id);
  assert.ok(history.response.result.runs.length > 0);
  await page.screenshot({ path: shot('scheduled-heartbeat-history') });
  await page.getByText('Delete task', { exact: true }).click();
  await page.getByText('Confirm delete', { exact: true }).click();
  await page.getByText('No Heartbeat tasks.', { exact: true }).waitFor();
  assert.equal(frames.find(({ request }) => request.method === 'heartbeat.delete')?.response.result.deleted, task.id);
  step('scheduled_heartbeat_lifecycle', { width, liveUpdate: true, runCount: history.response.result.runs.length });
}

async function verifyScheduledMember(owner, browser, fixture, step, width) {
  const context = await browser.newContext({ locale: 'en-US', viewport: { width, height: 844 } });
  try {
    const member = await context.newPage();
    const cron = recordRpcFrames(member, 'cron.list');
    const heartbeatEvents = recordTopicFrames(member, 'heartbeat.task.changed');
    await member.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/tasks`);
    await member.getByPlaceholder('Pairing ticket or device token').fill(fixture.scheduled_member_ticket);
    await member.getByText('Pair with ticket').click();
    await member.getByText('Scheduled jobs require administrator permission.', { exact: true }).waitFor();
    assert.equal(cron.at(-1)?.response.error?.code, -32000);
    await member.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/heartbeat`);
    await member.getByText('No Heartbeat tasks.', { exact: true }).waitFor();
    const write = await projectRoomRpc(member, 'heartbeat.create', { name: 'Denied Heartbeat' });
    assert.equal(write.error?.code, -32000);
    const read = await projectRoomRpc(member, 'heartbeat.list', {});
    assert.deepEqual(read.result.tasks, []);

    const created = await projectRoomRpc(owner, 'heartbeat.create', {
      name: 'Member-visible Heartbeat', interval_ms: 300000, probe: { tool_name: 'qa.unavailable_probe' },
    });
    const taskId = created.result.task.id;
    try {
      await member.getByRole('button', { name: 'Open Heartbeat task Member-visible Heartbeat', exact: true }).waitFor();
      assert.ok(heartbeatEvents.some((event) => event.task_id === taskId && event.change === 'created'));
    } finally {
      const deleted = await projectRoomRpc(owner, 'heartbeat.delete', { task_id: taskId });
      assert.equal(deleted.result.deleted, taskId);
    }
    await member.getByText('No Heartbeat tasks.', { exact: true }).waitFor();
    step('scheduled_member_permissions', { cronList: -32000, heartbeatList: true, heartbeatCreate: -32000, heartbeatEvents: true });
  } finally {
    await context.close();
  }
}

async function verifyRuntimeBookmark(page, frames, step) {
  const overview = page.url();
  const entry = new URL('/dashboard/runtimes', overview);
  const destination = new URL('/v1/panel/#/dashboard/runtimes', overview);
  const response = await page.goto(entry.href);
  assert.equal(response?.request().redirectedFrom()?.url(), entry.href);
  await page.waitForURL(destination.href);
  await page.getByText('Install git', { exact: true }).click();
  const path = page.getByText(/\/git$/);
  await path.waitFor();
  const ready = frames.findLast(({ request }) => request.method === 'runtimes.list')?.response.result;
  const git = ready?.runtimes.find(runtime => runtime.name === 'git');
  assert.equal(git?.status, 'ready');
  const renderedPath = await path.evaluate((line, expected) => {
    const compact = (text) => text.replace(/\s/g, '');
    for (let element = line; element && element !== document.body; element = element.parentElement) {
      if (compact(element.textContent).includes(compact(expected))) return true;
    }
    return false;
  }, git.bin_path);
  assert.ok(renderedPath, 'expected the path reported by the Gateway in the runtime view');
  await page.reload();
  await page.getByText(/\/git$/).waitFor();
  await page.goBack();
  await page.waitForURL(overview);
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  await page.goForward();
  await page.waitForURL(destination.href);
  await page.getByText(/\/git$/).waitFor();
  step('legacy_dashboard_runtimes_bookmark', { width: await page.evaluate(() => innerWidth),
    path: entry.pathname, history: true, status: git.status });
}

async function verifyUsageBookmark(page, step) {
  const overview = page.url();
  const entry = new URL('/dashboard/usage', overview);
  const destination = new URL('/v1/panel/#/dashboard/usage', overview);
  const frames = recordRpcFrames(page, 'teams.usage');
  const response = await page.goto(entry.href);
  assert.equal(response?.request().redirectedFrom()?.url(), entry.href, 'expected the legacy Usage redirect');
  await page.waitForURL(destination.href);
  const agent = page.getByText('main', { exact: true });
  const team = page.getByRole('button', { name: 'S5 Agent team', exact: true });
  async function checkTeam() {
    await team.waitFor();
    if (await team.isEnabled()) await team.click();
    await agent.waitFor();
    await page.getByText('1 calls · 382 input · 176 output', { exact: true }).first().waitFor();
    const result = frames.findLast(({ response }) => response.result?.team_id === 's5-agent-team')?.response.result;
    assert.ok(result, 'expected team usage from the paired Gateway');
    assert.equal(result.total.reasoning_tokens, 19);
    assert.equal(result.per_agent[0].agent_id, 'main');
  }
  await checkTeam();
  await page.reload();
  await checkTeam();
  await page.goBack();
  await page.waitForURL(overview);
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  await page.goForward();
  await page.waitForURL(destination.href);
  await checkTeam();
  step('legacy_dashboard_usage_bookmark', { width: await page.evaluate(() => innerWidth),
    path: entry.pathname, history: true, teamId: 's5-agent-team' });
}

async function verifyUsage(page, frames, step, shot, width = 390) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  await openDashboardSection(page, 'Open usage');
  await page.getByText('Run slots', { exact: true }).waitFor();
  await page.getByText(/^Queued messages · \d+$/).waitFor();
  const firstRun = frames.find(({ request }) => request.method === 'gateway.metrics.run_concurrency');
  const firstLanes = frames.find(({ request }) => request.method === 'gateway.metrics.lanes');
  const counters = firstRun.response.result.run_concurrency;
  const lanes = firstLanes.response.result.lanes;
  assert.ok(Number.isSafeInteger(counters.global_total) && counters.global_total >= 0);
  assert.ok(lanes.length > 0);
  const runSlots = counters.global_total === 0
    ? 'This Gateway does not report run-slot limits.'
    : `${counters.global_in_use} / ${counters.global_total} slots in use`;
  await page.getByText(runSlots, { exact: true }).waitFor();
  await page.getByText(`Queued messages · ${firstRun.response.result.busy_queue.total_waiting}`, { exact: true }).waitFor();
  await page.getByText(lanes[0].lane, { exact: true }).first().waitFor();
  await page.getByText('Refresh usage', { exact: true }).click();
  for (let attempt = 0; attempt < 100 && frames.length < 4; attempt++) await page.waitForTimeout(100);
  assert.equal(frames.filter(({ request }) => request.method === 'gateway.metrics.run_concurrency').length, 2);
  assert.equal(frames.filter(({ request }) => request.method === 'gateway.metrics.lanes').length, 2);
  await page.screenshot({ path: shot('dashboard-usage') });
  await openDashboardHome(page);
  step('dashboard_runtime_usage', { width, slots: counters.global_total, lanes: lanes.length });
}

async function verifyProjectWorkspace(page, frames, step, shot) {
  await page.getByText('Open workspace', { exact: true }).click();
  await page.getByLabel('Open folder empty', { exact: true }).click();
  await page.getByText('This folder is empty.', { exact: true }).waitFor();
  await page.getByText('Parent folder', { exact: true }).click();
  await page.getByLabel('Open folder docs', { exact: true }).click();
  await page.getByLabel('Open file sample.txt', { exact: true }).click();
  await page.getByText('S5 scoped workspace preview', { exact: true }).waitFor();

  const reads = frames.filter(({ request }) => request.method.startsWith('projects.workspace.'));
  assert.deepEqual(reads.map(({ request }) => [request.method, request.params.rel_path]), [
    ['projects.workspace.list', undefined],
    ['projects.workspace.list', 'empty'],
    ['projects.workspace.list', undefined],
    ['projects.workspace.list', 'docs'],
    ['projects.workspace.read', 'docs/sample.txt'],
  ]);
  assert(reads.every(({ request }) => request.params.project_id === 'p-s5-visible'));
  assert.deepEqual(reads[0].response.result.entries.map(({ name }) => name), ['docs', 'empty']);
  const { workspace_path } = frames.find(({ request }) => request.method === 'projects.get').response.result.project;
  assert.ok(workspace_path);
  assert.deepEqual(reads[1].response.result, { root_bound: true, entries: [], workspace_path });
  assert.deepEqual(reads[4].response.result, { content: 'S5 scoped workspace preview\n', truncated: false });
  await page.screenshot({ path: shot('project-workspace-narrow') });
  await page.getByText('Project overview', { exact: true }).click();
  await page.getByText('Members · 1', { exact: true }).waitFor();
  assert.equal(await page.getByText('S5 scoped workspace preview', { exact: true }).count(), 0);
  step('project_workspace', { narrowWidth: 390, preview: 'docs/sample.txt', reads: reads.length });
}

async function verifyProjectMembers(page, frames, step, shot) {
  const roomId = 'p-s5-visible';
  const member = 'u-s5-active';
  const add = page.getByText('Add S5 active colleague', { exact: true });
  await page.getByText('Open project members', { exact: true }).click();
  await add.waitFor();
  assert.equal(await page.getByText('Add S5 inactive colleague', { exact: true }).count(), 0);
  await add.click();
  const confirm = page.getByText('Confirm membership change', { exact: true });
  await confirm.click();
  const remove = page.getByText('Remove S5 active colleague', { exact: true });
  await remove.waitFor();
  await page.screenshot({ path: shot('project-members-narrow') });
  await remove.click();
  await confirm.click();
  await add.waitFor();
  const writes = frames.filter(({ request }) => ['projects.member.add', 'projects.member.remove'].includes(request.method));
  assert.deepEqual(writes.map(({ request }) => request.method), ['projects.member.add', 'projects.member.remove']);
  for (const { request } of writes) assert.deepEqual(request.params, { id: roomId, user_id: member });
  assert.deepEqual(writes[0].response.result.member_ids.slice().sort(), [member, 'u-owner'].sort());
  assert.deepEqual(writes[1].response.result.member_ids, ['u-owner']);
  await page.getByText('Project overview', { exact: true }).click();
  await page.getByText('Members · 1', { exact: true }).waitFor();
  step('project_members', { narrowWidth: 390, projectId: roomId });
}

async function verifyProjectBinding(page, frames, step, shot, folder) {
  const id = 'p-s5-visible';
  const settings = page.getByText('Workspace settings', { exact: true });
  const requested = `${folder}/.`;
  await settings.click();
  await page.getByRole('textbox', { name: 'Gateway folder path', exact: true }).fill(requested);
  await page.getByText('Save workspace folder', { exact: true }).click();
  await page.getByText('Workspace folder saved.', { exact: true }).waitFor();
  await page.getByText(folder, { exact: true }).waitFor();
  await page.screenshot({ path: shot('project-workspace-bound-narrow') });
  await settings.click();
  await page.getByText('Unbind workspace folder', { exact: true }).click();
  await page.getByText('Cancel unbind', { exact: true }).click();
  await page.getByText('Unbind workspace folder', { exact: true }).click();
  await page.getByText('Confirm unbind', { exact: true }).click();
  await page.getByText('Workspace folder unbound.', { exact: true }).waitFor();
  await page.getByText('No workspace bound', { exact: true }).waitFor();
  const writes = frames.filter(({ request }) => request.method === 'projects.bind_workspace');
  assert.deepEqual(writes.map(({ request }) => request.params), [{ id, path: requested }, { id, path: null }]);
  assert.deepEqual(writes.map(({ response }) => response.result.project.workspace_path), [folder, null]);
  step('project_workspace_bind', { narrowWidth: 390, projectId: id });
}

async function verifyProjectChannels(page, frames, step, shot, write) {
  const projectId = 'p-s5-visible';
  await page.getByText('Open project channels', { exact: true }).click();
  await page.getByText('S5 release channel', { exact: true }).waitFor();
  await page.getByText('s5-channel-fixture · Group · C-S5-ROOM', { exact: true }).waitFor();
  assert.equal(await page.getByText('S5 private channel', { exact: true }).count(), 0);
  const reads = frames.filter(({ request }) => request.method === 'projects.channel.list');
  assert.deepEqual(reads.map(({ request }) => request.params), [{ project_id: projectId }]);
  assert.deepEqual(reads[0].response.result.bindings.map(({ project_id, peer_id }) => [project_id, peer_id]),
    [[projectId, 'C-S5-ROOM']]);
  await page.screenshot({ path: shot('project-channels-narrow') });
  if (write) {
    const label = 'S5 newly bound conversation';
    const method = (name) => frames.filter(({ request }) => request.method === `projects.channel.${name}`);
    const click = (name) => page.getByRole('button', { name, exact: true }).click();
    await click('Bind conversation');
    await click('Cancel binding');
    assert.equal(method('bind').length, 0);
    await click('Bind conversation');
    await page.getByRole('textbox', { name: 'Channel ID', exact: true }).fill('s5-channel-fixture');
    await page.getByRole('textbox', { name: 'Conversation ID', exact: true }).fill('C-S5-NEW');
    await page.getByRole('textbox', { name: 'Channel label', exact: true }).fill(label);
    await click('Confirm binding');
    await page.getByText(label, { exact: true }).waitFor();
    await page.getByText('The Gateway found no conversation history to move.', { exact: true }).waitFor();
    assert.equal(method('bind').length, 1);
    const [binding] = method('bind');
    assert.equal(binding.response.result.binding.project_id, projectId);
    assert.equal(binding.response.result.binding.peer_id, 'c-s5-new');
    await click(`Unbind ${label}`);
    await click('Cancel unbinding');
    assert.equal(method('unbind').length, 0);
    await click(`Unbind ${label}`);
    await click('Confirm unbinding');
    await page.getByText(label, { exact: true }).waitFor({ state: 'hidden' });
    await page.getByText('S5 release channel', { exact: true }).waitFor();
    assert.equal(method('unbind').length, 1);
    const [unbinding] = method('unbind');
    assert.equal(unbinding.request.params.expected_project_id, projectId);
    assert.equal(unbinding.response.result.unbound, true);
    await page.screenshot({ path: shot('project-channel-write-narrow') });
    step('project_channel_write', { narrowWidth: 390, projectId });
  }
  await page.getByText('Project overview', { exact: true }).click();
  step('project_channels', { narrowWidth: 390, projectId });
}

async function verifyProjectBoard(page, fixture, frames, step, shot) {
  const scope = { scope_id: 'project:p-s5-visible' };
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Projects');
  await page.getByLabel('Open project S5 shared project room', { exact: true }).click();
  await page.getByText('Open project chat', { exact: true }).click();
  await page.getByText('No messages yet', { exact: true }).waitFor();
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill(fixture.prompt);
  await composer.press('Enter');
  await page.getByText(fixture.reply, { exact: true }).first().waitFor();
  await openPanelModule(page, 'Projects');
  await page.getByLabel('Open project S5 shared project room', { exact: true }).click();
  await page.getByText('Open project board', { exact: true }).click();
  await page.getByText(fixture.goal, { exact: true }).waitFor();
  await page.getByText(fixture.loop, { exact: true }).waitFor();
  await page.getByLabel('Open project team S5 Room team', { exact: true }).click();
  await page.getByText('S5 Room release notes', { exact: true }).waitFor();
  for (const method of ['goal', 'loop']) {
    assert.equal(frames[method].length, 1);
    assert.equal(frames[method][0].request.method, `${method}.list`);
    assert.deepEqual(frames[method][0].request.params, scope);
    const rows = frames[method][0].response.result[`${method}s`];
    assert.equal(rows.length, 1);
    assert.equal(rows[0].scope_id, scope.scope_id);
    assert.equal(rows[0][method === 'goal' ? 'objective' : 'prompt'], fixture[method]);
  }
  assert.equal(frames.goal[0].response.result.goals[0].session_id, frames.loop[0].response.result.loops[0].session_id);
  const directory = frames.teams.filter(({ request }) => request.method === 'teams.list');
  assert.equal(directory.length, 1);
  assert.deepEqual(directory[0].request.params, scope);
  assert.deepEqual(directory[0].response.result.teams.map(({ id }) => id), ['s5-room-team']);
  const board = frames.teams.filter(({ request }) => request.method === 'teams.list_tasks');
  assert.equal(board.length, 1);
  assert.deepEqual(board[0].request.params, { team_id: 's5-room-team', observation: {} });
  assert.deepEqual(board[0].response.result.observation.tasks.map(({ id }) => id), ['s5-room-task']);
  assert.equal(await page.getByText(/S5 Foreign room team|S5 Personal team|S5 Foreign release notes/).count(), 0);
  await page.screenshot({ path: shot('project-board-narrow') });
  await page.getByText('All projects', { exact: true }).click();
  await page.getByLabel('Open project S5 empty project room', { exact: true }).click();
  await page.getByText('Open project board', { exact: true }).click();
  await page.getByText('No project goals.', { exact: true }).waitFor();
  await page.getByText('No project loops.', { exact: true }).waitFor();
  assert.equal(await page.getByText(fixture.goal, { exact: true }).count(), 0);
  assert.equal(await page.getByText(fixture.loop, { exact: true }).count(), 0);
  for (const method of ['goal', 'loop']) {
    assert.equal(frames[method].length, 2);
    assert.deepEqual(frames[method][1].request.params, { scope_id: 'project:p-s5-board-empty' });
    assert.deepEqual(frames[method][1].response.result[`${method}s`], []);
  }
  await page.setViewportSize({ width: 1100, height: 720 });
  step('project_board', { narrowWidth: 390, team: 's5-room-team', task: 's5-room-task',
    goals: 1, loops: 1, clearedOnSwitch: true });
}

async function verifyProjectMemory(page, frames, step, shot) {
  const projectId = 'p-s5-visible';
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${new URL(page.url()).origin}${PANEL_PATH}#/projects`);
  await page.getByLabel('Open project S5 shared project room', { exact: true }).waitFor();
  await page.getByLabel('Open project S5 shared project room', { exact: true }).click();
  step('project_route', { hash: new URL(page.url()).hash, projectId });
  await page.getByText('Open project memory', { exact: true }).click();
  await page.getByText(/^(\d+ of \d+ notes|Could not load project notes\.)$/).waitFor();
  const reads = frames.filter(({ request }) => request.method === 'projects.memory.list');
  assert.equal(reads.length, 1);
  assert.deepEqual(reads[0].request.params, { project_id: projectId, default_agent_id: 'main' });
  assert.ok(reads[0].response?.result, JSON.stringify(reads[0].response));
  const notes = reads[0].response.result.facts;
  assert.deepEqual(notes.map(({ agent_id }) => agent_id), ['main__p-s5-visible']);
  await page.getByText('1 of 1 notes', { exact: true }).waitFor();
  assert.match(notes[0].path, /s5-room-note/);
  await page.getByText(notes[0].content, { exact: true }).waitFor();
  assert.equal(await page.getByText(/s5-foreign-note|s5-organization-note/).count(), 0);
  await page.screenshot({ path: shot('project-notes-narrow') });
  await page.getByText('Project overview', { exact: true }).click();
  await page.getByText('All projects', { exact: true }).click();
  const more = page.getByRole('button', { name: 'More', exact: true });
  await more.focus();
  await page.keyboard.press('Enter');
  await page.getByText('More modules', { exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, '#/more');
  await page.keyboard.press('Escape');
  await page.getByText('More modules', { exact: true }).waitFor({ state: 'hidden' });
  assert.equal(new URL(page.url()).hash, '');
  await more.click();
  await page.getByText('More modules', { exact: true }).waitFor();
  await page.screenshot({ path: shot('phone-more') });
  await page.goBack();
  await page.getByText('More modules', { exact: true }).waitFor({ state: 'hidden' });
  await page.goForward();
  await page.getByText('More modules', { exact: true }).waitFor();
  await page.reload();
  await page.getByText('More modules', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'More: Memory Nebula', exact: true }).click();
  await page.getByText('Browse notes', { exact: true }).waitFor();
  await page.getByText('More modules', { exact: true }).waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: 'More', exact: true }).click();
  await page.getByRole('button', { name: 'More: Projects', exact: true }).click();
  await page.getByLabel('Open project S5 shared project room', { exact: true }).waitFor();
  await page.getByText('More modules', { exact: true }).waitFor({ state: 'hidden' });
  await page.setViewportSize({ width: 1100, height: 720 });
  await page.getByRole('button', { name: 'More', exact: true }).waitFor({ state: 'hidden' });
  assert.equal(new URL(page.url()).hash, '');
  step('phone_more', { narrowWidth: 390, route: '#/more', history: true, reload: true, keyboard: true, opened: ['Memory Nebula', 'Projects'] });
  step('project_memory', { narrowWidth: 390, projectId, notes: notes.length });
}

async function verifyChatApproval(page, chat, approvals, step, shot, root, file, phoneAlerts, width = 390, expected = 'allow-once') {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  await openPanelModule(page, 'Chat');
  const newConversation = page.getByRole('button', { name: 'Start new conversation', exact: true });
  if (await newConversation.isVisible()) await newConversation.click();
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Approve fixture write');
  if (width === 390) {
    assert.notEqual(new URL(page.url()).hash, '#/more', 'The phone menu must yield the route to Chat');
    assert.equal(await page.getByText('More modules', { exact: true }).isVisible(), false,
      'The phone menu reopened over the composer');
  }
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const approval = page.getByText('Execution approval', { exact: true });
  const opener = page.getByRole('button', { name: 'Waiting for approval', exact: true });
  try {
    await approval.or(opener).first().waitFor();
    if (!(await approval.isVisible())) await opener.first().click();
    await approval.waitFor();
  } catch (error) {
    await page.screenshot({ path: shot('approval-missing') });
    throw error;
  }
  const send = chat.find(({ request }) => request.method === 'chat.send' && request.params.message === 'Approve fixture write');
  const sessionKey = send?.response?.result?.session_key;
  assert.ok(sessionKey);
  const record = approvals.filter(({ request }) => request.method === 'exec.approvals.pending')
    .flatMap(({ response }) => response?.result?.pending ?? [])
    .map(({ record }) => record).find(({ session_key }) => session_key === sessionKey);
  assert.ok(record && (expected === 'cancel' || record.allowed_decisions?.includes(expected)));
  const action = { name: { deny: 'Deny', 'allow-session': 'Allow for this conversation', 'allow-once': 'Allow once' }[expected], exact: true };
  await page.screenshot({ path: shot(width === 390 ? 'chat-approval-narrow' : 'chat-approval-wide') });
  const assertPending = async () => {
    assert.equal(approvals.filter(({ request }) => request.method === 'exec.approval.resolve').length, 0);
    const entries = await fs.readdir(root, { recursive: true, withFileTypes: true });
    assert.ok(!entries.some(entry => entry.name === file), 'fixture effect happened before approval');
  };
  const reason = 'Fixture objection';
  const decide = async surface => {
    const button = surface.getByRole('button', action);
    await button.focus();
    await assertPending();
    await page.keyboard.press('Enter');
    if (expected === 'deny') {
      await surface.getByRole('textbox', { name: 'Reason for denial', exact: true }).fill('  ' + reason + '  ');
      await surface.getByRole('button', { name: 'Confirm denial', exact: true }).focus();
      await assertPending();
      await page.keyboard.press('Enter');
    }
  };
  if (phoneAlerts) {
    await page.getByRole('button', { name: 'More, 1 execution approval pending', exact: true }).click();
    await page.getByText('1 pending', { exact: true }).waitFor();
    await page.getByLabel('More: Alerts', { exact: true }).focus();
    await page.keyboard.press('Enter');
    await page.waitForURL('**/#/more/alerts');
    await page.getByLabel('Close alerts', { exact: true }).waitFor();
    const alerts = page.getByLabel('Phone execution approvals', { exact: true });
    await alerts.getByRole('button', action).waitFor();
    await page.goBack();
    await page.getByText('More modules', { exact: true }).waitFor();
    await page.goForward();
    await page.getByLabel('Close alerts', { exact: true }).waitFor();
    await decide(alerts);
    await page.getByText('No execution approvals waiting.', { exact: true }).waitFor();
    await page.screenshot({ path: shot('phone-alerts-narrow') });
    await page.keyboard.press('Escape');
    await page.getByLabel('Close alerts', { exact: true }).waitFor({ state: 'hidden' });
    assert.equal(new URL(page.url()).hash, '');
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByText('More modules', { exact: true }).waitFor();
    assert.equal(await page.getByText('1 pending', { exact: true }).count(), 0);
    await page.getByLabel('Close more', { exact: true }).click();
  } else if (expected === 'cancel') {
    await assertPending();
    await page.getByRole('button', { name: 'Stop', exact: true }).click();
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor();
    await approval.waitFor({ state: 'hidden' });
    await assertPending();
    step('chat_execution_approval', { width, sessionKey, file, decision: expected, absentBeforeApproval: true });
    return;
  } else {
    await decide(page);
  }
  await page.getByText('Execution approval', { exact: true }).waitFor({ state: 'hidden' });
  const resolves = approvals.filter(({ request }) => request.method === 'exec.approval.resolve');
  assert.equal(resolves.length, 1);
  const { idempotency_key, ...decision } = resolves[0].request.params;
  assert.match(idempotency_key, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.notEqual(idempotency_key, record.id);
  assert.deepEqual(decision, { id: record.id, decision: expected, ...(expected === 'deny' ? { reason } : {}) });
  assert.equal(resolves[0].response.result.ok, true);
  await page.getByRole('button', { name: 'Send', exact: true }).waitFor();
  if (expected === 'allow-session') {
    await page.goto(new URL('/v1/panel/#/settings/policies', page.url()).href);
    await page.getByRole('button', { name: /^Revoke grant for / }).click();
    await page.getByRole('button', { name: 'Confirm grant revocation', exact: true }).click();
    await page.getByText('Standing grant revoked.', { exact: true }).waitFor();
    assert.equal(await page.getByRole('button', { name: /^Revoke grant for / }).count(), 0);
    await page.screenshot({ path: shot('grant-revoked') });
  }
  step(phoneAlerts ? 'phone_alerts_execution_approval' : 'chat_execution_approval', {
    width, ...(width === 390 ? { narrowWidth: width } : {}), sessionKey, file, decision: expected, absentBeforeApproval: true,
    ...(phoneAlerts ? { route: '#/more/alerts', pendingBadge: [1, 0], keyboard: true } : {}),
  });
  if (expected !== 'allow-session') await openPanelModule(page, 'Dashboard');
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifyChatAttachments(page, chat, artifactFrames, step, shot, fixture, certificate) {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Chat');
  const newConversation = page.getByRole('button', { name: 'Start new conversation', exact: true });
  if (await newConversation.isVisible()) await newConversation.click();
  const attach = page.getByRole('button', { name: 'Attach files', exact: true });
  async function pick(files) {
    const chooser = page.waitForEvent('filechooser');
    await attach.click();
    await (await chooser).setFiles(files);
  }
  const bytes = Buffer.from(fixture.text, 'utf8');
  const attachments = [
    { name: fixture.name, mimeType: 'text/plain', buffer: bytes },
    { name: fixture.image, mimeType: 'image/png', buffer: Buffer.from(fixture.image_base64, 'base64') },
  ];
  if (fixture.markdown) {
    attachments.push({ name: fixture.markdown.name, mimeType: 'text/markdown', buffer: Buffer.from(fixture.markdown.text) });
  }
  if (fixture.jpeg) {
    attachments.push({ name: fixture.jpeg.name, mimeType: 'image/jpeg', buffer: Buffer.from(fixture.jpeg.data, 'base64') });
  }
  await pick([...attachments, { name: 'remove-before-send.txt', mimeType: 'text/plain', buffer: Buffer.from('Remove me') }]);
  const remove = page.getByRole('button', { name: 'Remove remove-before-send.txt', exact: true });
  await remove.click();
  await remove.waitFor({ state: 'hidden' });
  await pick({ name: 'too-large.txt', mimeType: 'text/plain', buffer: Buffer.alloc(512 * 1024 + 1) });
  await page.getByText('Some files exceed the limit of 10 attachments and 512 KiB per message.', { exact: true }).waitFor();
  await page.screenshot({ path: shot('chat-attachment-narrow') });
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Read the fixture attachment');
  await composer.press('Enter');
  await page.getByText(fixture.reply, { exact: true }).first().waitFor();
  const sends = chat.filter(({ request }) => request.method === 'chat.send' && request.params.message === 'Read the fixture attachment');
  assert.equal(sends.length, 1);
  const [frame] = sends;
  assert.deepEqual(frame.request.params.attachments.toSorted((a, b) => a.name.localeCompare(b.name)),
    attachments.map(({ name, mimeType, buffer }) => ({ name, mime_type: mimeType, data: buffer.toString('base64') }))
      .toSorted((a, b) => a.name.localeCompare(b.name)));
  const sessionKey = frame.response?.result?.session_key;
  assert.ok(sessionKey);
  await page.getByRole('button', { name: `Remove ${fixture.name}`, exact: true }).waitFor({ state: 'hidden' });
  step('chat_attachments', { narrowWidth: 390, sessionKey, filename: fixture.name, bytes: bytes.length });
  let artifactAddress;
  if (artifactFrames) {
    if (process.env.ALEPH_WORKSPACE_BENCHMARK === '1') {
      step('workspace_benchmark', await measureFiles(page, artifactFrames, fixture));
    }
    await openChatView(page, 'Files');
    await page.getByRole('button', { name: `Preview ${fixture.name}`, exact: true }).click();
    await page.getByText(fixture.text.trim(), { exact: true }).first().waitFor();
    const list = artifactFrames.findLast(({ request, response }) =>
      request.method === 'artifacts.summary' && request.params.session_key === sessionKey &&
      response?.result?.items?.some((item) => item.filename === fixture.name));
    assert.deepEqual(list?.request.params, { session_key: sessionKey });
    const rows = list?.response?.result?.items;
    assert.deepEqual(rows.map(({ filename }) => filename).sort(), attachments.map(({ name }) => name).sort());
    assert.ok(rows.every(row => !('url' in row)));
    const row = rows.find(({ filename }) => filename === fixture.name);
    const preview = artifactFrames.find(({ request }) => request.method === 'artifacts.read_text');
    assert.deepEqual(preview?.request.params, { session_key: sessionKey, id: row.id });
    assert.equal(preview?.response?.result?.content, fixture.text);
    const closeWorkspace = page.getByRole('button', { name: 'Back to Chat', exact: true });
    const composer = page.getByRole('textbox', { name: 'Message', exact: true });
    const pane = page.getByRole('region', { name: 'Conversation files', exact: true });
    const openWorkspace = page.getByRole('button', { name: 'Open workspace', exact: true });
    assert.equal(await composer.isVisible(), false);
    await page.setViewportSize({ width: 1320, height: 844 });
    await composer.waitFor();
    await page.getByText(fixture.text.trim(), { exact: true }).first().waitFor();
    const resetWidth = page.getByRole('button', { name: 'Reset workspace width', exact: true });
    const more = page.getByRole('button', { name: 'More workspace actions', exact: true });
    await more.waitFor();
    const beforeResize = (await pane.boundingBox()).width;
    assert.equal(await resetWidth.isVisible(), false, 'Reset width must be inside More workspace actions');
    await more.focus();
    await more.press('ArrowLeft');
    await page.waitForFunction(({ selector, width }) =>
      document.querySelector(selector)?.getBoundingClientRect().width > width,
      { selector: '[role="region"][aria-label="Conversation files"]', width: beforeResize });
    const afterResize = (await pane.boundingBox()).width;
    await more.click();
    await resetWidth.click();
    await page.waitForFunction(({ selector, width }) =>
      Math.abs(document.querySelector(selector)?.getBoundingClientRect().width - width) < 1,
      { selector: '[role="region"][aria-label="Conversation files"]', width: beforeResize });
    const dragHandle = page.getByLabel('Resize workspace', { exact: true });
    const handleBox = await dragHandle.boundingBox();
    assert.ok(handleBox, 'expected a visible workspace resize handle');
    const handleX = handleBox.x + handleBox.width / 2;
    const handleY = handleBox.y + handleBox.height / 2;
    await page.mouse.move(handleX, handleY);
    await page.mouse.down();
    await page.mouse.move(handleX - 48, handleY, { steps: 6 });
    await page.mouse.up();
    await page.waitForFunction(({ selector, width }) =>
      document.querySelector(selector)?.getBoundingClientRect().width >= width + 24,
      { selector: '[role="region"][aria-label="Conversation files"]', width: beforeResize });
    const afterDrag = (await pane.boundingBox()).width;
    await more.click();
    await resetWidth.click();
    await page.setViewportSize({ width: 390, height: 844 });
    await composer.waitFor({ state: 'hidden' });
    await page.getByText(fixture.text.trim(), { exact: true }).first().waitFor();
    await page.screenshot({ path: shot('chat-conversation-file-preview') });
    await page.getByText('Back to files', { exact: true }).click();
    const [download, response] = await Promise.all([
      page.waitForEvent('download'),
      page.waitForResponse((reply) => new URL(reply.url()).pathname === '/v1/artifacts/download'),
      page.getByRole('button', { name: `Download ${fixture.name}`, exact: true }).click(),
    ]);
    assert.deepEqual(response.request().postDataJSON(), { session_key: sessionKey, id: row.id });
    assert.equal(response.status(), 200);
    assert.equal(response.headers()['content-type'], 'application/octet-stream');
    assert.equal(response.headers()['cache-control'], 'no-store');
    assert.equal(download.suggestedFilename(), fixture.name);
    const chunks = [];
    for await (const chunk of await download.createReadStream()) chunks.push(chunk);
    assert.deepEqual(Buffer.concat(chunks), bytes);
    await download.delete();
    const denied = await page.evaluate(async (params) => {
      const request = (credentials, body) => fetch('/v1/artifacts/download', {
        method: 'POST', credentials, headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      }).then(response => response.status);
      return [
        await request('omit', params),
        await request('same-origin', { ...params, id: 'absent' }),
      ];
    }, { session_key: sessionKey, id: row.id });
    assert.deepEqual(denied, [401, 404]);
    const url = new URL('/v1/artifacts/download', page.url());
    const cookies = await page.context().cookies(url.href);
    const cookie = cookies.find(({ name }) => name === '__Host-aleph-v1');
    assert.ok(cookie, 'expected an authenticated browser');
    const body = JSON.stringify({ session_key: sessionKey, id: row.id });
    const crossOriginStatus = await new Promise((resolve, reject) => {
      const expectedFingerprint = new X509Certificate(certificate).fingerprint256;
      const request = https.request(url, {
        method: 'POST', ca: certificate,
        checkServerIdentity: (_hostname, peer) => peer.fingerprint256 === expectedFingerprint
          ? undefined : new Error('Unexpected QA TLS certificate'),
        headers: { Origin: 'https://unrelated.example', Cookie: `${cookie.name}=${cookie.value}`,
          'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) },
      }, (reply) => {
        reply.resume();
        resolve(reply.statusCode);
      });
      request.on('error', reject);
      request.setTimeout(5_000, () => request.destroy(new Error('cross-origin request timed out')));
      request.end(body);
    });
    assert.equal(crossOriginStatus, 403);
    step('chat_conversation_download', { narrowWidth: 390, filename: fixture.name, bytes: bytes.length, refusals: [...denied, 403] });
    await page.getByRole('button', { name: `Preview ${fixture.markdown.name}`, exact: true }).click();
    const heading = page.getByText('Review notes', { exact: true });
    await heading.waitFor();
    await page.getByText('Approved for the fixture.', { exact: true }).waitFor();
    const markdownRow = rows.find(({ filename }) => filename === fixture.markdown.name);
    const markdown = artifactFrames.find(({ request }) => request.method === 'artifacts.read_text' && request.params.id === markdownRow.id);
    assert.deepEqual(markdown?.request.params, { session_key: sessionKey, id: markdownRow.id });
    assert.equal(markdown?.response?.result?.mime_type, 'text/markdown');
    assert.equal(markdown?.response?.result?.content, fixture.markdown.text);
    await page.screenshot({ path: shot('chat-conversation-markdown-preview') });
    await page.getByText('Back to files', { exact: true }).click();
    async function verifyRaster(name, mime, data) {
      const row = rows.find(({ filename }) => filename === name);
      assert.equal(row.image_preview, true);
      await page.getByRole('button', { name: `Preview ${name}`, exact: true }).click();
      const image = page.getByLabel(`Image preview for ${name}`, { exact: true }).locator('img');
      await image.waitFor();
      assert.deepEqual(await image.evaluate(async element => {
        await element.decode();
        return [element.naturalWidth, element.naturalHeight];
      }), [1, 1]);
      const raster = artifactFrames.find(({ request }) => request.method === 'artifacts.read_image' && request.params.id === row.id);
      assert.deepEqual(raster?.request.params, { session_key: sessionKey, id: row.id });
      assert.equal(raster?.response?.result?.mime_type, mime);
      assert.equal(raster?.response?.result?.data, data);
      assert.equal('url' in raster.response.result, false);
      return image;
    }
    const png = await verifyRaster(fixture.image, 'image/png', fixture.image_base64);
    await page.screenshot({ path: shot('chat-conversation-image-preview') });
    await page.getByText('Back to files', { exact: true }).click();
    await png.waitFor({ state: 'hidden' });
    const jpeg = await verifyRaster(fixture.jpeg.name, 'image/jpeg', fixture.jpeg.data);
    await page.screenshot({ path: shot('chat-conversation-jpeg-preview') });
    await closeWorkspace.click();
    await jpeg.waitFor({ state: 'hidden' });
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Open workspace');
    await openWorkspace.waitFor();
    if (process.env.ALEPH_WORKSPACE_TOGGLE === '1') {
      const collapse = page.getByRole('button', { name: 'Collapse workspace', exact: true });
      // The region loses its view title before the closing animation finishes.
      const host = page.getByTestId('panel-workspace-pane');
      await openChatView(page, 'Files');
      await pane.waitFor();
      await closeWorkspace.click();
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Open workspace');
      await page.setViewportSize({ width: 1320, height: 844 });
      await openChatView(page, 'Files');
      await pane.waitFor();
      await collapse.click();
      await host.waitFor({ state: 'hidden' });
      step('chat_workspace_toggle', { compactBackRestoredFocus: true, wideCollapse: true });

      const canvasTitle = 'S5 workspace acceptance canvas';
      const backToCanvases = page.getByRole('button', { name: 'Back to canvases', exact: true });
      const addRectangle = page.getByRole('button', { name: 'Add rectangle', exact: true });
      await openChatView(page, 'Canvas');
      await page.getByRole('button', { name: 'New canvas', exact: true }).click();
      await page.getByRole('textbox', { name: 'Canvas title', exact: true }).fill(canvasTitle);
      await page.getByRole('button', { name: 'Save canvas title', exact: true }).click();
      await page.getByRole('button', { name: `Open canvas ${canvasTitle}`, exact: true }).click();
      await addRectangle.click();
      const created = artifactFrames.find(({ request }) => request.method === 'canvas.create')?.response?.result?.canvas;
      assert.equal(created?.title, canvasTitle);
      for (let attempt = 0; attempt < 100 && !artifactFrames.some(({ request }) => request.method === 'canvas.apply'); attempt++) {
        await page.waitForTimeout(50);
      }
      const applied = artifactFrames.find(({ request }) => request.method === 'canvas.apply');
      assert.equal(applied?.request.params.canvas_id, created.id);
      assert.ok(applied?.response?.result?.revision > created.revision);
      await collapse.click();
      await backToCanvases.waitFor({ state: 'hidden' });
      await host.waitFor({ state: 'hidden' });
      await openWorkspace.click();
      await backToCanvases.waitFor();
      await backToCanvases.click();
      await page.getByText('1 shapes', { exact: true }).waitFor();
      await page.screenshot({ path: shot('chat-workspace-canvas') });
      step('chat_workspace_canvas', { canvasId: created.id, savedRevision: applied.response.result.revision });
      await collapse.click();
      await host.waitFor({ state: 'hidden' });
      await page.setViewportSize({ width: 390, height: 844 });
    }
    step('chat_conversation_files', { narrowWidth: 390, wideWidth: 1320, sessionKey, rows: rows.length,
      workspaceWidth: { beforeResize, afterResize, afterDrag },
      markdownPreview: fixture.markdown.name, imagePreviews: [fixture.image, fixture.jpeg.name] });
    if (process.env.ALEPH_WORKSPACE_BENCHMARK !== '1') {
      await openChatView(page, 'Files');
      await page.getByRole('button', { name: `Pin ${fixture.name}`, exact: true }).click();
      const save = page.getByRole('button', { name: `Save ${fixture.name}`, exact: true });
      await save.waitFor();
      const [saved] = await Promise.all([page.waitForEvent('download'), save.click()]);
      const retained = [];
      for await (const chunk of await saved.createReadStream()) retained.push(chunk);
      await saved.delete();
      assert.deepEqual(Buffer.concat(retained), bytes);
      await page.getByRole('button', { name: `Attach ${fixture.name}`, exact: true }).click();
      await page.getByRole('button', { name: `Remove ${fixture.name}`, exact: true }).click();
      await openChatView(page, 'Tray');
      await page.getByRole('button', { name: `Unpin ${fixture.name}`, exact: true }).click();
      await page.getByText('No pinned files', { exact: true }).waitFor();
      const picked = { name: 'tray-two-chunks.txt', mimeType: 'text/plain', buffer: Buffer.alloc(700 * 1024 + 11, 't') };
      const [trayChooser] = await Promise.all([
        page.waitForEvent('filechooser'), page.getByRole('button', { name: 'Pin a file', exact: true }).click(),
      ]);
      await trayChooser.setFiles(picked);
      await page.waitForFunction(() => !document.querySelector('input[type=file]'));
      const multiChunkSave = page.getByRole('button', { name: `Save ${picked.name}`, exact: true });
      try {
        await multiChunkSave.waitFor();
      } catch (error) {
        const uploads = artifactFrames.filter(({ request }) => request.params?.op === 'upload')
          .map(({ request, response }) => ({ offset: request.params.offset, error: response.error }));
        const failed = await page.getByText('Could not pin this file.', { exact: true }).isVisible();
        const controls = await page.getByRole('button').allTextContents();
        throw new Error(`Tray picker did not publish the file. Uploads ${JSON.stringify(uploads)}. UI failure ${failed}. Controls ${JSON.stringify(controls)}.`, { cause: error });
      }
      const [multiChunkDownload] = await Promise.all([page.waitForEvent('download'), multiChunkSave.click()]);
      const retainedChunks = [];
      for await (const chunk of await multiChunkDownload.createReadStream()) retainedChunks.push(chunk);
      await multiChunkDownload.delete();
      assert.deepEqual(Buffer.concat(retainedChunks), picked.buffer);
      await page.getByRole('button', { name: `Unpin ${picked.name}`, exact: true }).click();
      await page.getByText('No pinned files', { exact: true }).waitFor();
      await closeWorkspace.click();
      const fromDraft = { name: 'tray-draft.txt', mimeType: 'text/plain', buffer: Buffer.from('draft bytes') };
      await pick(fromDraft);
      await page.getByRole('button', { name: `Pin ${fromDraft.name}`, exact: true }).click();
      const draftSave = page.getByRole('button', { name: `Save ${fromDraft.name}`, exact: true });
      await draftSave.waitFor();
      const [draftDownload] = await Promise.all([page.waitForEvent('download'), draftSave.click()]);
      const draftChunks = [];
      for await (const chunk of await draftDownload.createReadStream()) draftChunks.push(chunk);
      await draftDownload.delete();
      assert.deepEqual(Buffer.concat(draftChunks), fromDraft.buffer);
      await page.getByRole('button', { name: `Unpin ${fromDraft.name}`, exact: true }).click();
      await closeWorkspace.click();
      await page.getByRole('button', { name: `Remove ${fromDraft.name}`, exact: true }).click();
      step('chat_workspace_tray', { filename: fixture.name, bytes: bytes.length, reattached: true, removed: true,
        pickerBytes: picked.buffer.length, draftBytes: fromDraft.buffer.length });
    }
    artifactAddress = { session_key: sessionKey, id: row.id };
  }
  await openPanelModule(page, 'Dashboard');
  await page.setViewportSize({ width: 1100, height: 720 });
  return artifactAddress;
}

async function verifyChatReasoning(page, chat, presets, sessions, step, shot, reply) {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Chat');
  const newConversation = page.getByRole('button', { name: 'Start new conversation', exact: true });
  if (await newConversation.isVisible()) await newConversation.click();
  const start = chat.length;
  await page.getByRole('button', { name: 'Choose reasoning depth', exact: true }).click();
  await page.getByRole('button', { name: 'Reasoning High', exact: true }).click();
  await page.getByText('Reasoning · High', { exact: true }).waitFor();
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Test first-turn reasoning');
  await composer.press('Enter');
  await page.getByText(reply, { exact: true }).first().waitFor();
  const sends = chat.slice(start).filter(({ request }) => request.method === 'chat.send');
  assert.equal(sends.length, 1);
  assert.equal(sends[0].request.params.thinking, 'high');
  assert.equal(sessions.filter(({ request }) => request.method === 'sessions.patch').length, 0);
  const key = sends[0].response.result.session_key;
  await page.getByRole('button', { name: 'Choose reasoning depth', exact: true }).click();
  assert.ok(chat.some(({ request, response }) => request.method === 'chat.history' &&
    response?.result?.session_key === key && response.result.session?.think_level === 'high'));
  await page.getByRole('button', { name: 'Reasoning Low', exact: true }).click();
  await page.getByText('Reasoning · Low', { exact: true }).waitFor();
  const patches = () => sessions.filter(({ request }) => request.method === 'sessions.patch');
  assert.equal(patches().length, 1);
  assert.deepEqual(patches()[0].request.params, { session_key: key, metadata: { think_level: 'low' } });
  assert.equal(patches()[0].response.result.updated, true);
  await openPanelModule(page, 'Dashboard');
  await openPanelModule(page, 'Chat');
  await page.getByText('Reasoning · Low', { exact: true }).waitFor();
  assert.ok(chat.some(({ request, response }) => request.method === 'chat.history' &&
    response?.result?.session_key === key && response.result.session?.think_level === 'low'));
  await page.screenshot({ path: shot('chat-reasoning-narrow') });
  await page.getByRole('button', { name: 'Choose reasoning depth', exact: true }).click();
  await page.getByRole('button', { name: 'Default reasoning', exact: true }).click();
  await page.getByText('Reasoning · Default', { exact: true }).waitFor();
  assert.equal(patches().length, 2);
  assert.deepEqual(patches()[1].request.params, { session_key: key, metadata: { think_level: null } });
  assert.ok(presets.some(({ request, response }) => request.method === 'config.get_tool_permissions' &&
    response?.result?.think_levels?.some(({ id }) => id === 'high')));
  step('chat_reasoning', { narrowWidth: 390, firstTurn: 'high', saved: 'low', cleared: true });
  await openPanelModule(page, 'Dashboard');
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifySettledThoughts(page, trace, translation, raw, reply, step) {
  await openPanelModule(page, 'Chat');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Read the settled fixture thought');
  await composer.press('Enter');
  await page.getByText(reply, { exact: true }).filter({ visible: true }).first().waitFor();
  assert.equal(await page.getByText('Settled reasoning fixture.', { exact: true }).count(), 0);
  assert.equal(trace.length, 0);
  await page.getByRole('button', { name: 'Thought blocks', exact: true }).click();
  await page.getByText('Settled reasoning fixture.', { exact: true }).waitFor();
  assert.equal(trace.length, 1);
  const { request, response } = trace[0];
  assert.equal(request.params.thoughts_only, true);
  const [run] = request.params.run_ids;
  const [block] = response.result.runs[run];
  assert.deepEqual(Object.keys(block).sort(), ['text', 'thought_block_ref']);
  assert.equal(block.thought_block_ref.run_id, run);
  await page.getByRole('button', { name: '中文', exact: true }).click();
  await page.getByRole('button', { name: 'Translate with qa-s3/qa-s3-model', exact: true }).click();
  await page.getByText('已验证的夹具译文', { exact: true }).waitFor();
  const started = translation.find(({ request }) => request.method === 'thought.translation.start');
  assert.deepEqual(started.request.params.block, block.thought_block_ref);
  assert.equal(started.request.params.target, 'zh');
  assert.deepEqual(raw, []);
  await page.getByRole('button', { name: 'Back to conversation', exact: true }).click();
  await page.getByText(reply, { exact: true }).filter({ visible: true }).first().waitFor();
  assert.equal(await page.getByText('Settled reasoning fixture.', { exact: true }).filter({ visible: true }).count(), 0);
  step('settled_thoughts', { singleRun: true, translation: true, noLiveReasoning: true });
}

async function verifyConversationExports(page, reply, exports, step) {
  await openPanelModule(page, 'Chat');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const prompt = 'Export this complete fixture transcript';
  await composer.fill(prompt);
  await composer.press('Enter');
  await page.getByText(reply, { exact: true }).filter({ visible: true }).first().waitFor();
  await openChatView(page, 'Files');
  for (const [label, extension, content] of [
    ['HTML', 'html', /<!DOCTYPE html>/i],
    ['Markdown', 'md', /^# .+\n\n## 🧑 User\n\n/m],
  ]) {
    const filename = 'aleph-session-\\d{8}-\\d{6}\\.' + extension;
    await page.getByRole('button', { name: 'Export ' + label, exact: true }).click();
    await page.getByText(new RegExp('^Exported ' + filename + '$')).waitFor();
    const exportButton = page.getByRole('button', { name: new RegExp('^Download ' + filename + '$') });
    const [download] = await Promise.all([page.waitForEvent('download'), exportButton.click()]);
    assert.match(download.suggestedFilename(), new RegExp('^' + filename + '$'));
    const chunks = [];
    for await (const chunk of await download.createReadStream()) chunks.push(chunk);
    const document = Buffer.concat(chunks).toString('utf8');
    assert.match(document, content);
    assert.ok(document.includes(prompt));
    assert.ok(document.includes(reply));
    if (extension === 'md') assert.match(document, /^## 🤖 Aleph$/m);
    await download.delete();
    step('chat_conversation_export', { filename: download.suggestedFilename(), bytes: Buffer.byteLength(document) });
  }
  assert.deepEqual(exports.map(({ request }) => request.params.format), ['html', 'markdown']);
  assert.equal(new Set(exports.map(({ request }) => request.params.session_key)).size, 1);
  assert.ok(exports.every(({ request, response }) => request.params.idempotency_key && response.result?.filename));
}

async function verifyChatHalt(page, prompt, completed, step) {
  await openPanelModule(page, 'Chat');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill(prompt);
  await composer.press('Enter');
  const halt = page.getByText('Run ended: hit max iterations', { exact: true });
  await halt.waitFor();
  const summary = completed.at(-1)?.summary;
  assert.equal(summary?.terminate_detail || summary?.terminate_reason, 'hit_max_iterations');
  await page.getByRole('button', { name: 'Start new conversation', exact: true }).click();
  await halt.waitFor({ state: 'detached' });
  step('chat_run_halt', { reason: summary.terminate_reason, detail: summary.terminate_detail });
}

async function verifyChatCache(page, reply, step) {
  await openPanelModule(page, 'Chat');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Show cache usage from this provider call');
  await composer.press('Enter');
  await page.getByTestId('chat-transcript').getByText(reply, { exact: true }).waitFor();
  const contextButton = page.getByRole('button', { name: 'Context', exact: true });
  if (await contextButton.isVisible()) await contextButton.click();
  else await openChatView(page, 'Context');
  const cache = page.getByText('Cache 75%', { exact: true });
  await cache.waitFor();
  await page.getByRole('button', { name: 'Start new conversation', exact: true }).click();
  await cache.waitFor({ state: 'detached' });
  step('chat_cache', { percentage: 75, reset: true });
}

async function verifyChatModel(page, chat, context, step, shot, reply) {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Chat');
  const newConversation = page.getByRole('button', { name: 'Start new conversation', exact: true });
  if (await newConversation.isVisible()) await newConversation.click();
  const start = chat.length;
  await page.getByRole('button', { name: 'Choose chat model', exact: true }).click();
  await page.getByRole('button', { name: /Choose .*qa-s5-alternate$/i }).waitFor();
  const catalog = chat.find(({ request }) => request.method === 'chat.models.list');
  const choice = catalog?.response?.result?.items?.find(({ model }) => model === 'qa-s5-alternate');
  assert.ok(choice, 'Core did not publish the fixture model');
  await page.getByRole('button', { name: `Choose ${choice.provider_label} ${choice.model_label}`, exact: true }).click();
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const prompt = 'Test the selected Chat model';
  await composer.fill(prompt);
  await composer.press('Enter');
  await page.getByTestId('chat-transcript').getByText(reply, { exact: true }).waitFor();
  const sends = chat.slice(start).filter(({ request }) => request.method === 'chat.send');
  assert.equal(sends.length, 1);
  assert.deepEqual(sends[0].request.params.model_override, {
    kind: 'qualified', provider: choice.provider, model: choice.model,
  });
  assert.ok(sends[0].response.result.run_id);
  // The fixture provider bills 100 prompt and 12 output tokens for this turn.
  const occupancy = page.getByText('112 / 512,000 tokens (0%)', { exact: true });
  const contextButton = page.getByRole('button', { name: 'Context', exact: true });
  assert.equal(context.length, 0, 'Context must be read on demand');
  await page.screenshot({ path: shot('chat-context-vial') });
  const contextStarted = performance.now();
  await contextButton.click();
  try {
    await occupancy.waitFor();
    await page.getByText(/^Last measured request · turn \d+$/).waitFor();
  } catch (error) {
    await page.screenshot({ path: shot('chat-context-failure') });
    const status = await contextButton.getAttribute('aria-description');
    throw new Error(`Context status ${status}; Core reads ${context.length}`, { cause: error });
  }
  const contextReadyMs = Math.round(performance.now() - contextStarted);
  assert.equal(context.length, 1);
  await page.screenshot({ path: shot('chat-model-narrow') });
  step('chat_model', { narrowWidth: 390, model: choice.model, provider: choice.provider });

  const historyStart = chat.length;
  const sessionKey = sends[0].response.result.session_key;
  const sessions = recordRpcFrames(page, 'sessions.');
  await page.reload();
  await openPanelModule(page, 'Sessions');
  await page.getByRole('button', { name: /^Open chat / }).filter({ visible: true }).first().waitFor();
  const saved = sessions.flatMap(({ response }) => response.result?.sessions ?? []).find((row) => row.key === sessionKey);
  assert.ok(saved, 'Sessions did not list the original conversation');
  await page.getByRole('button', { name: `Open chat ${saved.topic || saved.label || saved.key}`, exact: true }).click();
  await contextButton.waitFor();
  assert.ok(chat.slice(historyStart).some(({ request, response }) => request.method === 'chat.history' &&
    request.params?.session_key === sessionKey && response.result?.messages?.some((row) =>
      row.role === 'assistant' && row.context_tokens === 112 && row.context_window === 512000)),
  'Expected the original session and persisted measurement after reopening');
  assert.equal(context.length, 1, 'Reopening a conversation must not fetch Context');
  await contextButton.click();
  await occupancy.waitFor();
  await page.getByText(/^Last measured request · turn \d+$/).waitFor();
  function verifyCounts(index, sessionKey) {
    const { request, response } = context[index];
    assert.deepEqual(request.params, { session_key: sessionKey });
    const measured = response.result;
    assert.equal(measured.session_key, sessionKey);
    assert.ok(Number.isSafeInteger(measured.turn));
    const stable = measured.layers.filter(({ zone }) => zone === 'stable').reduce((bytes, layer) => bytes + layer.bytes, 0);
    assert.ok(Number.isSafeInteger(measured.dynamic_bytes_sent));
    const promptBytes = stable + measured.dynamic_bytes_sent;
    const schemaBytes = measured.tools.reduce((bytes, tool) => bytes + tool.schema_bytes + tool.description_bytes, 0);
    return { turn: measured.turn, promptBytes, schemaBytes };
  }
  const counts = verifyCounts(1, sessionKey);
  assert.deepEqual(verifyCounts(0, sessionKey), counts);
  await page.getByText(`System Prompt · ${counts.promptBytes} bytes sent`, { exact: true }).waitFor();
  await page.getByText(`Tool schemas · ${counts.schemaBytes} bytes`, { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Refresh Context', exact: true }).click();
  await page.getByText(`Last measured request · turn ${counts.turn}`, { exact: true }).waitFor();
  assert.deepEqual(verifyCounts(2, sessionKey), counts);
  await page.screenshot({ path: shot('chat-context-narrow') });
  await newConversation.click();
  await page.getByText('New conversation', { exact: true }).waitFor();
  assert.equal(await page.getByText(/^Last measured request/).count(), 0);
  assert.equal(await occupancy.count(), 0);
  assert.equal(await page.getByRole('button', { name: 'Refresh Context', exact: true }).count(), 0);
  assert.equal(context.length, 3);
  step('chat_context', { narrowWidth: 390, sessionKey, ...counts, usedTokens: 112, windowTokens: 512000,
    reads: context.length, contextReadyMs, removedOnNewConversation: true });
  await openPanelModule(page, 'Dashboard');
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifyProjectChat(page, projects, chat, step, shot, reply) {
  const projectId = 'p-s5-visible';
  const prompt = 'S5 first project message';
  await openPanelModule(page, 'Projects');
  await page.getByLabel('Open project S5 shared project room', { exact: true }).click();
  await page.getByText('Open project chat', { exact: true }).click();
  await page.getByText('No messages yet', { exact: true }).waitFor();
  await page.getByText('S5 shared project room', { exact: true }).waitFor();
  assert.equal(await page.getByLabel('Start new conversation', { exact: true }).count(), 0);
  const claims = () => projects.filter(({ request }) => request.method === 'projects.room_session');
  assert.equal(claims().length, 1);
  const sessionKey = claims()[0].response.result.session_key;
  assert.equal(claims()[0].response.result.id, projectId);
  const history = () => chat.filter(({ request }) => request.method === 'chat.history'
    && request.params.room_project_id === projectId);
  assert.deepEqual(history()[0].response.result.messages, []);
  assert.equal(history()[0].request.params.room_project_id, projectId);
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const transcript = page.getByTestId('chat-transcript');
  await composer.fill(prompt);
  await composer.press('Enter');
  await transcript.getByText(reply, { exact: true }).waitFor();
  const sends = chat.filter(({ request }) => request.method === 'chat.send' && request.params.project_id === projectId);
  assert.equal(sends.length, 1);
  assert.equal(sends[0].request.params.project_id, projectId);
  assert.equal(sends[0].request.params.session_key, sessionKey);
  assert.equal(sends[0].response.result.session_key, sessionKey);
  const beforeReopen = history().length;
  const draft = 'An unsent project follow-up';
  await composer.fill(draft);
  await page.getByRole('button', { name: 'Back to project', exact: true }).click();
  await composer.waitFor({ state: 'hidden' });
  await page.getByText('Open project chat', { exact: true }).click();
  await transcript.getByText(reply, { exact: true }).waitFor();
  assert.equal(await composer.inputValue(), draft);
  assert.equal(claims().length, 2);
  assert.equal(claims()[1].response.result.session_key, sessionKey);
  const reopened = history().slice(beforeReopen).find(({ response }) =>
    response?.result?.messages.some(({ content }) => content === reply));
  assert.ok(reopened, 'Reopening the project did not read the reply from Core history');
  assert.equal(reopened.request.params.room_project_id, projectId);
  await page.screenshot({ path: shot('project-chat-narrow') });
  step('project_chat', { narrowWidth: 390, projectId, sessionKey, inline: true, draftRestored: true });
  await openPanelModule(page, 'Dashboard');
  await page.setViewportSize({ width: 1100, height: 720 });
  return { projectId, sessionKey };
}

async function projectRoomRpc(page, method, params) {
  return page.evaluate(({ method, params }) => new Promise((resolve, reject) => {
    const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/v1/ws`, 'aleph.protocol.v1');
    socket.binaryType = 'arraybuffer';
    const timer = setTimeout(() => fail(new Error(`${method} timed out`)), 5000);
    function fail(error) {
      clearTimeout(timer);
      socket.close();
      reject(error);
    }
    function send(id, method, params) {
      const payload = new TextEncoder().encode(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
      const frame = new Uint8Array(payload.length + 4);
      new DataView(frame.buffer).setUint32(0, payload.length);
      frame.set(payload, 4);
      socket.send(frame);
    }
    socket.onerror = () => fail(new Error(`${method} socket failed`));
    socket.onopen = () => send(1, 'system.hello', {
      protocol: { major: 1, minor: 0 },
      client: { name: 'aleph-panel', version: '0.1.0', platform: 'web', ui_runtime: 'nsh' },
      features: [],
    });
    socket.onmessage = ({ data }) => {
      const response = JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
      if (response.id === 1) {
        if (response.error) return fail(new Error(`${method} handshake failed`));
        send(2, method, params);
      }
      if (response.id === 2) {
        clearTimeout(timer);
        socket.close();
        resolve(response);
      }
    };
  }), { method, params });
}

async function verifyProjectChatAccess(browser, owner, fixture, room, step) {
  const { projectId, sessionKey } = room;
  const member = { id: projectId, user_id: 'u-s5-room-member' };
  const added = await projectRoomRpc(owner, 'projects.member.add', member);
  assert.equal(added.error, undefined, JSON.stringify(added.error));
  const contexts = [];
  async function pair(ticket) {
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 390, height: 844 }, hasTouch: true });
    contexts.push(context);
    const page = await context.newPage();
    await page.goto(`${fixture.origin}${PANEL_PATH}`);
    await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
    const exchange = page.waitForResponse((response) =>
      response.request().method() === 'POST' && new URL(response.url()).pathname === '/v1/session');
    await page.getByText('Pair with ticket').click();
    assert.equal((await exchange).status(), 204, 'Project room browser pairing');
    return page;
  }
  async function assertDenied(page) {
    const claim = await projectRoomRpc(page, 'projects.room_session', { id: projectId });
    const history = await projectRoomRpc(page, 'chat.history', { session_key: sessionKey, room_project_id: projectId });
    for (const response of [claim, history]) {
      assert.equal(response.error?.code, -32009);
      assert.equal(response.result, undefined);
    }
  }
  try {
    const memberPage = await pair(fixture.project_chat_tickets.member);
    await openPanelModule(memberPage, 'Projects');
    await memberPage.getByLabel('Open project S5 shared project room', { exact: true }).tap();
    await memberPage.getByText('Open project chat', { exact: true }).tap();
    await memberPage.getByTestId('chat-transcript').getByText(fixture.project_chat_reply, { exact: true }).waitFor();
    const claim = await projectRoomRpc(memberPage, 'projects.room_session', { id: projectId });
    assert.equal(claim.result?.session_key, sessionKey);

    const outsider = await pair(fixture.project_chat_tickets.outsider);
    await assertDenied(outsider);
    const removed = await projectRoomRpc(owner, 'projects.member.remove', member);
    assert.equal(removed.error, undefined, JSON.stringify(removed.error));
    await memberPage.getByTestId('chat-transcript').waitFor({ state: 'hidden' });
    await memberPage.getByRole('textbox', { name: 'Message', exact: true }).waitFor({ state: 'hidden' });
    await assertDenied(memberPage);
    step('project_chat_access', { authorizedMember: true, outsiderDenied: true, revokedMemberDenied: true, touch: true });
  } finally {
    await Promise.all(contexts.map(context => context.close()));
  }
}

async function verifyProjects(page, frames, step, shot, fixture) {
  const { project_workspace: withWorkspace, project_rename: rename, project_archive: archive } = fixture;
  const name = rename ? 'S5 shared project revised' : 'S5 shared project room';
  await page.setViewportSize({ width: 390, height: 844 });
  await openPanelModule(page, 'Projects');
  const room = page.getByLabel('Open project S5 shared project room', { exact: true });
  try {
    await room.click();
  } catch (error) {
    await page.screenshot({ path: shot('project-directory-failure') });
    const directory = frames.find(({ request }) => request.method === 'projects.list');
    throw new Error(`Project directory did not render the fixture room. Reply: ${JSON.stringify(directory?.response)}`, { cause: error });
  }
  if (!withWorkspace) await page.getByText('No workspace bound', { exact: true }).waitFor();
  await page.getByText('Members · 1', { exact: true }).waitFor();
  assert.deepEqual(frames.map(({ request }) => request.method), ['projects.list', 'projects.get']);
  const projectIds = fixture.project_board ? ['p-s5-board-empty', 'p-s5-visible'] : ['p-s5-visible'];
  assert.deepEqual(frames[0].response.result.projects.map(({ id }) => id).sort(), projectIds);
  assert.deepEqual(frames[1].request.params, { id: 'p-s5-visible' });
  assert.equal(frames[1].response.result.project.name, 'S5 shared project room');
  await page.screenshot({ path: shot('project-overview-narrow') });
  if (withWorkspace) await verifyProjectWorkspace(page, frames, step, shot);
  if (fixture.project_members) await verifyProjectMembers(page, frames, step, shot);
  if (fixture.project_folder) await verifyProjectBinding(page, frames, step, shot, fixture.project_folder);
  if (fixture.project_channels) await verifyProjectChannels(page, frames, step, shot, fixture.project_channel_write);
  if (rename) {
    const activityPage = await page.context().newPage();
    await activityPage.goto(new URL('/v1/panel/#/dashboard/overview', page.url()).href);
    await activityPage.getByText('No recent activity', { exact: true }).waitFor();
    assert.equal(frames[1].response.result.project.manageable, true);
    const projectReads = () => frames.filter(({ request }) => request.method === 'projects.get');
    const readsBeforeRename = projectReads().length;
    await page.getByText('Rename project', { exact: true }).click();
    await page.getByRole('textbox', { name: 'Project name', exact: true }).fill(name);
    await page.getByText('Save project name', { exact: true }).click();
    await page.getByText('Project name saved.', { exact: true }).waitFor();
    await page.getByText(name, { exact: true }).waitFor();
    const writes = frames.filter(({ request }) => request.method === 'projects.rename');
    assert.equal(writes.length, 1);
    assert.deepEqual(writes[0].request.params, { id: 'p-s5-visible', name });
    assert.equal(writes[0].response.result.project.name, name);
    for (let attempt = 0; attempt < 100 && projectReads().length === readsBeforeRename; attempt++) {
      await page.waitForTimeout(50);
    }
    assert.equal(projectReads().length, readsBeforeRename + 1);
    assert.equal(projectReads().at(-1).response.result.project.name, name);
    await page.screenshot({ path: shot('project-rename-narrow') });
    await activityPage.getByText('Project updated', { exact: true }).waitFor();
    assert.equal(await activityPage.getByText('p-s5-visible', { exact: true }).count(), 0);
    await activityPage.screenshot({ path: shot('overview-recent-activity') });
    await activityPage.close();
    step('project_rename', { narrowWidth: 390, projectId: 'p-s5-visible', eventReadback: true, overviewActivity: true });
  }
  if (archive) {
    await page.getByText('Archive project', { exact: true }).click();
    await page.getByText('Cancel archive', { exact: true }).click();
    assert.equal(frames.filter(({ request }) => request.method === 'projects.archive').length, 0);
    await page.getByText('Archive project', { exact: true }).click();
    await page.getByText('Confirm archive', { exact: true }).click();
    await page.getByText('Project archived.', { exact: true }).waitFor();
    await page.getByText('No visible projects.', { exact: true }).waitFor();
    const writes = frames.filter(({ request }) => request.method === 'projects.archive');
    assert.equal(writes.length, 1);
    assert.deepEqual(writes[0].request.params, { id: 'p-s5-visible' });
    assert.deepEqual(writes[0].response.result, { id: 'p-s5-visible', status: 'archived' });
    await page.screenshot({ path: shot('project-archive-narrow') });
    step('project_archive', { narrowWidth: 390, projectId: 'p-s5-visible' });
  } else {
    await page.getByText('All projects', { exact: true }).click();
    await page.getByLabel(`Open project ${name}`, { exact: true }).waitFor();
  }
  assert.equal(await page.getByText('S5 foreign project room', { exact: true }).count(), 0);
  if (fixture.project_create) {
    const newName = 'S5 new project fixture';
    const methods = () => frames.filter(({ request }) => request.method === 'projects.create');
    await page.getByText('New project', { exact: true }).click();
    await page.getByText('Cancel creation', { exact: true }).click();
    assert.equal(methods().length, 0);
    await page.getByText('New project', { exact: true }).click();
    await page.getByRole('textbox', { name: 'New project name', exact: true }).fill(` ${newName} `);
    await page.getByText('Create project', { exact: true }).click();
    await page.getByText('Project created.', { exact: true }).waitFor();
    await page.getByText(newName, { exact: true }).waitFor();
    await page.getByText('Members · 1', { exact: true }).waitFor();
    assert.equal(methods().length, 1);
    const { request, response } = methods()[0];
    const { project } = response.result;
    assert.deepEqual(request.params, { name: newName });
    assert.deepEqual(project.member_ids, ['u-owner']);
    assert.equal(project.owner_user_id, 'u-owner');
    const last = frames.at(-1);
    assert.equal(last.request.method, 'projects.get');
    assert.deepEqual(last.request.params, { id: project.id });
    await page.screenshot({ path: shot('project-created-narrow') });
    step('project_create', { narrowWidth: 390, projectId: project.id });
  }
  await openDashboardHome(page);
  await page.setViewportSize({ width: 1100, height: 720 });
  step('project_directory', { narrowWidth: 390, projectId: 'p-s5-visible' });
}

async function verifySubagents(page, frames, step, shot, width = 390) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
  await openDashboardSection(page, 'Open subagents');
  const empty = page.getByText('No subagents in visible sessions.', { exact: true });
  await empty.waitFor();
  await page.getByRole('radio', { name: 'Failed', exact: true }).click();
  await page.getByText('No subagents match this filter.', { exact: true }).waitFor();
  await page.getByRole('radio', { name: 'Tool calls', exact: true }).click();
  await page.getByRole('radio', { name: 'All subagents', exact: true }).click();
  await empty.waitFor();
  assert.equal(frames.length, 1);
  await page.getByText('Refresh subagents', { exact: true }).click();
  const deadline = Date.now() + 5000;
  while (frames.length < 2 && Date.now() < deadline) await page.waitForTimeout(50);
  assert.deepEqual(frames.map(({ request }) => request.method), ['subagent.tree', 'subagent.tree']);
  for (const { response } of frames) assert.deepEqual(response.result, { count: 0, nodes: [] });
  await empty.waitFor();
  await page.screenshot({ path: shot('subagents') });
  await openDashboardHome(page);
  step('dashboard_subagents', { width, reads: frames.length, localFilterAndSort: true });
}

async function verifyGatewayBehavior(page, frames, step, shot, legacyWidth) {
  const width = legacyWidth ?? 390;
  await page.setViewportSize({ width, height: 844 });
  const entry = new URL('/v1/panel/', page.url());
  await page.goto(`${entry.href}#/settings/appearance`);
  await page.getByText('Appearance', { exact: true }).waitFor();
  assert.equal(await page.getByText('Shortcuts', { exact: true }).count(), 0);
  const behaviorHash = '#/settings/behavior';
  if (legacyWidth) {
    const bookmark = new URL('/settings/behavior', entry);
    const response = await page.goto(bookmark.href);
    assert.equal(response.request().redirectedFrom()?.url(), bookmark.href);
    assert.equal(page.url(), `${entry.href}${behaviorHash}`);
  } else {
    await page.goto(`${entry.href}${behaviorHash}`);
  }
  await page.getByRole('button', { name: 'Configure reply delivery', exact: true }).waitFor();
  await page.goBack();
  await page.getByText('Appearance', { exact: true }).waitFor();
  await page.goForward();
  await page.reload();
  assert.equal(new URL(page.url()).hash, '#/settings/behavior');
  await page.getByRole('button', { name: 'Configure reply delivery', exact: true }).click();
  await page.getByText('Current mode: Progressive', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Complete reply', exact: true }).click();
  await page.getByText('Reply delivery saved.', { exact: true }).waitFor();
  await page.getByText('Current mode: Complete reply', { exact: true }).waitFor();
  assert.deepEqual(frames.map(({ request }) => request.method), [
    'behavior_config.get', 'behavior_config.update', 'behavior_config.get',
  ]);
  assert.deepEqual(frames[1].request.params, { output_mode: 'instant' });
  assert.equal(frames[1].response.result.success, true);
  assert.equal(frames[2].response.result.output_mode, 'instant');
  await page.screenshot({ path: shot(legacyWidth ? 'legacy-gateway-behavior' : 'gateway-behavior-narrow') });
  if (legacyWidth) {
    step('legacy_behavior_bookmark', { outputMode: 'instant', width, path: '/settings/behavior', restoredByHistory: true });
    return;
  }
  step('gateway_behavior', { outputMode: 'instant', narrowWidth: 390, route: behaviorHash, restoredByHistory: true });
  await page.getByLabel('Settings', { exact: true }).first().click();
  await page.waitForURL(entry.href);
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function openSettingsBookmark(page, section, action, { reload = false, legacyWidth, open = true } = {}) {
  if (legacyWidth === undefined) await page.setViewportSize({ width: 390, height: 844 });
  else await page.setViewportSize({ width: legacyWidth, height: legacyWidth === 390 ? 844 : 720 });
  const entry = new URL('/v1/panel/#/settings', page.url());
  const bookmark = new URL(`#/settings/${section}`, entry);
  const target = typeof action === 'string' ? page.getByRole('button', { name: action, exact: true }) : action;
  const overview = page.getByLabel('Settings overview', { exact: true });
  if (legacyWidth === undefined) {
    await page.goto(bookmark.href);
  } else {
    await page.goto(entry.href);
    await overview.waitFor();
    const oldPath = `/settings/${section}`;
    const response = await page.goto(new URL(oldPath, entry).href);
    assert.equal(new URL(response.request().redirectedFrom().url()).pathname, oldPath);
    assert.equal(page.url(), bookmark.href);
  }
  await target.waitFor();
  assert.equal(await overview.count(), 0, `${section} also rendered the Settings landing page`);
  await page.goBack();
  await page.waitForURL(entry.href);
  try {
    await overview.waitFor();
  } catch (error) {
    throw new Error(`Back from ${section} did not restore Settings overview: ${await page.locator('body').innerText()}`, { cause: error });
  }
  await page.goForward();
  await page.waitForURL(bookmark.href);
  if (reload) await page.reload();
  if (open) await target.click();
  else await target.waitFor();
  assert.equal(new URL(page.url()).hash, bookmark.hash);
  return bookmark.hash;
}

async function verifyEmbeddingSettings(page, frames, step, shot, legacyWidth) {
  const route = await openSettingsBookmark(page, 'embedding-providers', 'Refresh embedding providers', {
    reload: legacyWidth !== undefined, legacyWidth, open: false,
  });
  await page.getByRole('button', { name: 'Primary fixture embedder · Active · Verified', exact: true }).waitFor();
  await page.getByRole('button', { name: 'Secondary fixture embedder · Verified', exact: true }).click();
  const models = page.getByRole('textbox', { name: 'Embedding provider models', exact: true });
  await models.waitFor();
  assert.equal(await models.inputValue(), 's5-secondary-embedding');
  assert.equal(await page.getByRole('textbox', { name: 'Embedding dimensions', exact: true }).inputValue(), '8');
  await page.getByRole('button', { name: 'Set Secondary fixture embedder as active embedding provider' }).click();
  await page.getByText('Active embedding provider saved.', { exact: true }).waitFor();
  const writes = frames.filter(({ request }) => request.method === 'embedding_providers.setActive');
  const inventory = frames.filter(({ request }) => request.method === 'embedding_providers.list');
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0].request.params, { id: 's5-embed-secondary' });
  assert(inventory.length >= 2);
  for (const { response } of inventory) {
    assert.ok(response.result.every(row => !('api_key' in row)));
  }
  assert.deepEqual(inventory.at(-1).response.result.filter(row => row.is_active).map(row => row.id),
    ['s5-embed-secondary']);
  await page.screenshot({ path: shot('embedding-settings-narrow') });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: legacyWidth, legacyBookmark: true };
  step('embedding_settings', { active: 's5-embed-secondary', ...viewport, credentialRedacted: true, route });
}

async function verifyProviderSettings(page, frames, step, shot, legacyWidth) {
  const route = await openSettingsBookmark(page, 'providers', 'Refresh model providers', { reload: true, legacyWidth, open: false });
  await page.getByRole('button', { name: 'anthropic · Default · Verified', exact: true }).waitFor();
  await page.getByRole('button', { name: 's5-secondary · Verified', exact: true }).click();
  const detailModel = page.getByText('s5-secondary-model', { exact: true }).last();
  await detailModel.waitFor();
  await page.getByText('A key is on file.', { exact: true }).waitFor();
  assert.equal(await page.getByLabel('Provider API key', { exact: true }).inputValue(), '');
  await page.getByRole('button', { name: 'Set Default', exact: true }).click();
  await page.getByText('Default provider saved.', { exact: true }).waitFor();
  const inventory = frames.filter(({ request }) => request.method === 'providers.list');
  const detail = frames.filter(({ request }) => request.method === 'providers.get');
  const writes = frames.filter(({ request }) => request.method === 'providers.setDefault');
  assert(inventory.length >= 2);
  assert.equal(detail.length, 2);
  assert.equal(writes.length, 1);
  const [write] = writes;
  assert.deepEqual(write.request.params, { name: 's5-secondary' });
  assert.equal(write.response.result.ok, true);
  assert.equal(detail.at(-1).response.result.provider.is_default, true);
  assert.deepEqual(inventory.at(-1).response.result.providers.filter(row => row.is_default).map(row => row.name), ['s5-secondary']);
  for (const frame of [...inventory, ...detail]) {
    const rows = frame.response.result.providers ?? [frame.response.result.provider];
    assert.ok(rows.every(row => row.api_key === undefined));
  }
  await page.screenshot({ path: shot('provider-settings-narrow') });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: legacyWidth, legacyBookmark: true };
  step('provider_settings', { defaultProvider: 's5-secondary', ...viewport, credentialRedacted: true, route, reloaded: true });
  if (legacyWidth === undefined) await page.setViewportSize({ width: 1100, height: 720 });
}

async function measureExecutionReads(page, frames, field, manual) {
  await page.setViewportSize({ width: 390, height: 844 });
  const entry = new URL('/v1/panel/#/settings', page.url());
  const execution = new URL('#/settings/execution', entry);
  const configure = page.getByRole('button', { name: 'Configure execution limits', exact: true });
  const samples = [];
  for (let trial = 0; trial < 35; trial += 1) {
    await page.goto(entry.href);
    await page.getByLabel('Settings overview', { exact: true }).waitFor();
    // Let the overview settle before timing navigation. Rapid route loops can overlap host work.
    await page.waitForTimeout(1000);
    const frameStart = frames.length;
    const routeStart = performance.now();
    await page.goto(execution.href);
    if (manual) await configure.waitFor();
    const actionStart = manual ? performance.now() : routeStart;
    if (manual) await configure.click();
    await field.waitFor().catch((error) => {
      const methods = frames.slice(frameStart).map(({ request, response }) => [request.method, response.error?.code]);
      throw new Error(`Execution measurement trial ${trial + 1} at ${page.url()}, RPCs ${JSON.stringify(methods)}`, { cause: error });
    });
    const result = frames.at(-1)?.response.result;
    assert.equal(await field.inputValue(), String(result?.default_timeout_secs));
    const displayed = performance.now();
    assert.deepEqual(frames.slice(frameStart).map(({ request }) => request.method), ['execution_config.get']);
    if (trial >= 5) samples.push({ route_ms: displayed - routeStart, read_action_ms: displayed - actionStart, extra_clicks: Number(manual), reads: 1 });
  }
  const idleStart = frames.length;
  const idleMs = 3000;
  await new Promise(resolve => setTimeout(resolve, idleMs));
  const summarize = key => {
    const sorted = samples.map(sample => sample[key]).sort((left, right) => left - right);
    return { median: (sorted[14] + sorted[15]) / 2, p95: sorted[Math.ceil(sorted.length * 0.95) - 1] };
  };
  return {
    browser: page.context().browser().version(), viewport: page.viewportSize(), warmup: 5,
    samples, route_ms: summarize('route_ms'), read_action_ms: summarize('read_action_ms'),
    idle_ms: idleMs, idle_rpcs: frames.length - idleStart,
  };
}

async function verifyExecutionSettings(page, frames, step, shot, legacyWidth) {
  const field = page.getByRole('textbox', { name: 'Timeout in seconds', exact: true });
  const manual = process.env.ALEPH_QA_EXECUTION_LEGACY_CONFIGURE === '1';
  const route = await openSettingsBookmark(page, 'execution', manual ? 'Configure execution limits' : field, {
    reload: legacyWidth !== undefined, legacyWidth, open: manual,
  });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: page.viewportSize().width, legacyBookmark: true };
  await field.waitFor();
  const readbackStart = frames.length - 1;
  const before = frames[readbackStart].response.result;
  const timeout = before.default_timeout_secs === 95 ? 96 : 95;
  await field.fill(String(timeout));
  await page.getByRole('button', { name: 'Save execution limits', exact: true }).click();
  await page.getByText(/^Execution limits saved./).waitFor();
  const observed = frames.slice(readbackStart);
  assert.deepEqual(observed.map(({ request }) => request.method), [
    'execution_config.get', 'execution_config.update', 'execution_config.get',
  ]);
  assert.deepEqual(observed[1].request.params, { default_timeout_secs: timeout });
  assert.equal(observed[1].response.result.success, true);
  assert.deepEqual(observed[2].response.result, { ...before, default_timeout_secs: timeout });
  await page.screenshot({ path: shot('execution-settings-narrow') });
  step('execution_settings', { timeout, ...viewport, impact: observed[1].response.result.reload_impact.kind, route });
  if (process.env.ALEPH_QA_EXECUTION_READ_SAMPLES === '1') {
    step('execution_read_measurement', await measureExecutionReads(page, frames, field, manual));
  }
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifySecuritySettings(page, frames, step, shot) {
  const pattern = '^aleph-round-two-fixture$';
  const rate = 57;
  const field = page.getByRole('textbox', { name: 'Read max requests', exact: true });
  await openSettingsBookmark(page, 'security', field, { open: false });
  const before = frames.at(-1)?.response.result;
  const writeStart = frames.length;
  assert.ok(before, 'Expected a Security read before editing');
  await page.getByRole('button', { name: 'Enable custom shell rules', exact: true }).click();
  await page.getByRole('button', { name: 'Add blocked rule', exact: true }).click();
  await page.getByRole('textbox', { name: 'Blocked rule 1 pattern', exact: true }).fill(pattern);
  await field.fill(String(rate));
  await page.getByRole('button', { name: 'Save security settings', exact: true }).click();
  await page.getByText(/^Security settings saved\./).waitFor();
  const observed = frames.slice(writeStart);
  assert.deepEqual(observed.map(({ request }) => request.method), [
    'security_config.update', 'security_config.get',
  ]);
  const saved = observed[1].response.result;
  assert.equal(saved.shell_security.enable_custom_patterns, true);
  assert.deepEqual(saved.shell_security.custom_blocked, [{ pattern }]);
  assert.equal(saved.sandbox_rate_limit.read.max_requests, rate);
  assert.equal(saved.network_access, before.network_access);
  assert.deepEqual(saved.secrets_protection, before.secrets_protection);
  await page.screenshot({ path: shot('security-typed-settings') });
  step('security_settings', { pattern, rate, width: page.viewportSize().width });
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifySessionHistory(page, frames, step, shot, withPreview, withToolOutputs, legacyWidth) {
  const route = await openSettingsBookmark(page, 'sessions', 'Search session history', {
    reload: legacyWidth !== undefined, legacyWidth, open: false,
  });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: page.viewportSize().width, legacyBookmark: true };
  await page.getByText('21 sessions', { exact: true }).waitFor();
  // Each visit to the bookmark loads the first page. Continue from the last visit.
  assert.ok(frames.length > 0);
  for (const { request } of frames) assert.deepEqual(request.params, { limit: 20, offset: 0 });
  frames.splice(0, frames.length - 1);
  assert.equal(frames[0].response.result.sessions.length, 20);
  await page.getByRole('button', { name: 'Next session history page', exact: true }).click();
  await page.getByText('agent:main:main:s100', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Archived', exact: true }).click();
  await page.getByRole('button', { name: 'Filter session history', exact: true }).click();
  await page.getByText('1 session', { exact: true }).waitFor();
  assert(frames.every(({ request }) => request.method === 'memory.sessions.summary'));
  assert.deepEqual(frames.map(({ request }) => request.params), [
    { limit: 20, offset: 0 },
    { limit: 20, offset: 20 },
    { compression_status: 'archived', limit: 20, offset: 0 },
  ]);
  const rows = frames.slice(0, 2).flatMap(({ response }) => response.result.sessions);
  assert.equal(new Set(rows.map((row) => row.session_id)).size, 21);
  assert(rows.every((row) => row.session_id !== 'agent:main:main:s121'
    && !Object.hasOwn(row, 'transcript_path') && !Object.hasOwn(row, 'tool_outputs_path')));
  assert.deepEqual(frames[2].response.result.sessions.map((row) => row.session_id), ['agent:main:main:s100']);
  await page.screenshot({ path: shot('session-history-narrow') });
  step('session_history', { visibleSessions: rows.length, archivedSessions: 1, ...viewport, route });
  if (withPreview) {
    const key = 'agent:main:main:s100';
    const body = 'Synthetic archived transcript for the paired user.';
    await page.getByRole('button', { name: `Preview archived session ${key}`, exact: true }).click();
    await page.getByText(body, { exact: true }).waitFor();
    const preview = frames[3];
    assert.equal(preview.request.method, 'memory.sessions.preview');
    assert.deepEqual(preview.request.params, { session_id: key });
    assert.deepEqual(preview.response.result, { session_id: key, text: body + '\n', truncated: false });
    await page.screenshot({ path: shot('session-transcript-narrow') });
    const back = page.getByRole('button', { name: 'Back to session history', exact: true });
    if (await back.isVisible()) {
      await back.click();
      await page.getByText(body, { exact: true }).waitFor({ state: 'hidden' });
    } else {
      await page.getByRole('button', { name: 'Search session history', exact: true }).waitFor();
    }
    step('session_transcript_preview', { session: key, ...viewport });
  }
  const from = page.getByRole('textbox', { name: 'Session history start date', exact: true });
  const through = page.getByRole('textbox', { name: 'Session history end date', exact: true });
  await from.fill('2023-11-15');
  await through.fill('2023-11-14');
  await page.getByRole('button', { name: 'Filter session history', exact: true }).click();
  await page.getByText('Enter valid dates in YYYY-MM-DD order.', { exact: true }).waitFor();
  const before = frames.length;
  await from.fill('2023-11-14');
  await page.getByRole('button', { name: 'Filter session history', exact: true }).click();
  await page.getByText('1 session', { exact: true }).waitFor();
  assert.equal(frames.length, before + 1);
  assert.deepEqual(frames.at(-1).request.params, {
    start_date: 1699920000, end_date: 1700006399, compression_status: 'archived', limit: 20, offset: 0,
  });
  assert.equal(frames.at(-1).response.result.sessions[0].session_id, 'agent:main:main:s100');
  step('session_history_dates', { firstDay: '2023-11-14', lastDay: '2023-11-14', ...viewport });
  if (withPreview) {
    await page.getByRole('button', { name: 'Search session history', exact: true }).click();
    await page.getByRole('textbox', { name: 'Archive search query', exact: true }).fill('synthetic');
    await page.getByRole('button', { name: 'Search transcripts', exact: true }).click();
    const key = 'agent:main:main:s100';
    const previewButton = page.getByRole('button', { name: 'Preview search result ' + key, exact: true });
    await previewButton.waitFor();
    const search = frames.at(-1);
    assert.equal(search.request.method, 'memory.sessions.search_summary');
    assert.deepEqual(search.request.params, { query: 'synthetic', limit: 20 });
    assert.deepEqual(search.response.result.results, [{
      session_id: key, agent_id: 'main', started_at: 1700000000,
      excerpt: 'Synthetic archived transcript for the paired user.',
    }]);
    await page.screenshot({ path: shot('session-search-narrow') });
    await previewButton.click();
    await page.getByText('Archived transcript', { exact: true }).waitFor();
    await page.getByText('Synthetic archived transcript for the paired user.', { exact: true }).last().waitFor();
    const last = frames.at(-1);
    if (last === search) {
      assert.equal(await page.getByRole('button', { name: 'Back to session history', exact: true }).count(), 0);
    } else {
      assert.equal(last.request.method, 'memory.sessions.preview');
      assert.deepEqual(last.request.params, { session_id: key });
    }
    step('session_history_search', { results: 1, session: key, ...viewport });
    if (withToolOutputs) {
      await page.getByRole('button', { name: 'Tool outputs', exact: true }).click();
      const body = 'Synthetic archived tool output.';
      await page.getByText(body, { exact: true }).waitFor();
      const output = frames.at(-1);
      assert.equal(output.request.method, 'memory.sessions.preview');
      assert.deepEqual(output.request.params, { session_id: key, section: 'tool_outputs' });
      assert.deepEqual(output.response.result, { session_id: key, text: body + '\n', truncated: false });
      await page.screenshot({ path: shot('session-tool-outputs-narrow') });
      await page.getByRole('button', { name: 'Transcript', exact: true }).click();
      await page.getByText(body, { exact: true }).waitFor({ state: 'hidden' });
      await page.getByText('Synthetic archived transcript for the paired user.', { exact: true }).waitFor();
      step('session_tool_outputs_preview', { session: key, ...viewport });
    }
  }
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifySkillSettings(page, frames, step, shot, legacyWidth) {
  const route = await openSettingsBookmark(page, 'skills', 'Refresh skill status', {
    reload: legacyWidth !== undefined, legacyWidth, open: false,
  });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: page.viewportSize().width, legacyBookmark: true };
  const detail = page.getByRole('button', { name: 'Open skill s5-persona-check', exact: true });
  if (!(await detail.isVisible())) await page.getByRole('button', { name: 'Refresh skill status', exact: true }).click();
  try {
    await detail.click();
  } catch (error) {
    const replies = frames.slice(-4).map(({ request, response }) => ({
      method: request.method, error: response.error, catalog: response.result?.catalog,
      provider: response.result?.provider?.state, providerError: response.result?.provider?.error,
      revision: response.result?.provider?.selected_revision, ids: response.result?.skills?.map(({ id }) => id),
    }));
    throw new Error(`Fixture skill did not appear: ${JSON.stringify(replies)}`, { cause: error });
  }
  await page.getByRole('button', { name: 'Disable skill', exact: true }).click();
  await page.getByRole('button', { name: 'Enable skill', exact: true }).waitFor();
  const activation = frames.find(({ request }) => request.method === 'capabilities.settings.set');
  const item = activation?.response?.result?.item;
  assert.equal(activation?.request.params.id, 'skill:s5-persona-check');
  assert.equal(activation?.request.params.enabled, false);
  assert.ok(activation?.request.params.revision, 'The Panel did not send the current revision');
  assert.equal(item?.configured_enabled, false);
  assert.notEqual(item?.revision, activation.request.params.revision);
  await page.getByRole('button', { name: 'Set skill scope standalone', exact: true }).click();
  await page.getByText('Scope: standalone', { exact: true }).waitFor();
  const updates = frames.filter(({ request }) => request.method === 'skills.update');
  assert.match(activation.request.params.idempotency_key, /^[0-9a-f-]{36}$/i);
  assert.equal(updates.length, 1, 'Scope uses skills.update and activation uses the Capability method');
  const { idempotency_key, ...params } = updates[0].request.params;
  assert.match(idempotency_key, /^[0-9a-f-]{36}$/i);
  assert.deepEqual(params, { skill_id: 's5-persona-check', scope: 'standalone' });
  const saved = updates[0].response.result.skill;
  assert.equal(saved.disabled, true);
  assert.equal(saved.scope, 'standalone');
  await page.screenshot({ path: shot('skill-settings-narrow') });
  const reads = frames.filter(({ request }) => ['skills.status', 'skills.refresh'].includes(request.method));
  step('skill_settings', { skill: saved.id, disabled: saved.disabled, scope: saved.scope,
    activation: activation.response.result.outcome, catalogReads: reads.length, ...viewport, route });
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifyMemorySettings(page, frames, capabilityFrames, step, shot, legacyWidth) {
  const route = await openSettingsBookmark(page, 'memory', 'Save memory settings', {
    reload: legacyWidth !== undefined, legacyWidth, open: false,
  });
  const viewport = legacyWidth === undefined ? { narrowWidth: 390 } : { width: page.viewportSize().width, legacyBookmark: true };
  await page.getByText('sqlite-vec', { exact: true }).waitFor();
  const activation = page.getByRole('checkbox', { name: 'Memory and Nebula', exact: true });
  await activation.waitFor().catch(async (error) => {
    await page.screenshot({ path: shot('memory-settings-failure') });
    const observed = capabilityFrames.map(({ request, response }) => ({
      method: request.method, error: response.error, memory: response.result?.items?.find((item) => item.kind === 'memory'),
    }));
    throw new Error(`Memory activation unavailable: ${JSON.stringify(observed)}`, { cause: error });
  });
  assert.equal(await activation.isChecked(), false);
  await activation.click();
  await page.getByRole('checkbox', { name: 'Memory and Nebula', exact: true, checked: true }).waitFor();
  const threshold = page.getByRole('textbox', { name: 'Compression turn threshold', exact: true });
  const interval = page.getByRole('textbox', { name: 'Compression interval in seconds', exact: true });
  assert.ok((await threshold.boundingBox()).y < (await interval.boundingBox()).y, 'narrow form should stack compression fields');
  await page.screenshot({ path: shot('memory-settings-narrow') });
  await threshold.fill('23');
  await page.getByRole('textbox', { name: 'Protected fact types (comma-separated)', exact: true }).fill('preference, project');
  await page.getByRole('textbox', { name: 'Dream window start (HH:MM)', exact: true }).fill('03:30');
  const save = page.getByRole('button', { name: 'Save memory settings', exact: true });
  const started = performance.now();
  await save.click();
  await page.getByText('Memory settings saved.', { exact: true }).waitFor();
  const saveMilliseconds = performance.now() - started;
  const writes = frames.filter(({ request }) => request.method === 'memory_config.update');
  assert.deepEqual(writes.map(({ request }) => request.params), [{ compression: { turn_threshold: 23 },
    memory_decay: { protected_types: ['preference', 'project'] }, dreaming: { window_start_local: '03:30' } }]);
  assert.equal(frames.at(-1).request.method, 'memory_config.get');
  assert.equal(frames.at(-1).response.result.compression.turn_threshold, 23);
  const { memory_decay, dreaming } = frames.at(-1).response.result;
  assert.deepEqual(memory_decay.protected_types, ['preference', 'project']);
  assert.equal(dreaming.window_start_local, '03:30');
  step('memory_settings', { savedEnabled: true, threshold: 23, protectedTypes: memory_decay.protected_types,
    dreamingStart: dreaming.window_start_local, saveMilliseconds, ...viewport, route });
  await page.setViewportSize({ width: 1100, height: 720 });
  await threshold.scrollIntoViewIfNeeded();
  const first = await threshold.boundingBox();
  const second = await interval.boundingBox();
  assert.equal(first.y, second.y, 'wide form should place compression fields side by side');
  assert.ok(first.x < second.x);
  await page.screenshot({ path: shot('memory-settings-wide') });
}

async function verifyGatewayLogs(page, frames, requests, step, shot) {
  const info = LOG_INFO;
  const warning = LOG_WARNING;
  await page.getByText(info, { exact: true }).waitFor();
  const warningRow = page.getByText(warning, { exact: true });
  await warningRow.waitFor();
  const infoColor = await page.getByText(info, { exact: true }).evaluate((row) => getComputedStyle(row).color);
  const warningColor = await warningRow.evaluate((row) => getComputedStyle(row).color);
  assert.notEqual(infoColor, warningColor, 'Core log severity must change the rendered color');
  await page.getByRole('combobox', { name: 'Log level', exact: true }).click();
  await page.getByRole('option', { name: 'Warn', exact: true }).click();
  await page.getByText(info, { exact: true }).waitFor({ state: 'hidden' });
  await page.getByText(warning, { exact: true }).waitFor();
  await page.getByRole('combobox', { name: 'Log lines', exact: true }).click();
  await page.getByRole('option', { name: '50', exact: true }).click();
  for (let attempt = 0; attempt < 100 && frames.length < 3; attempt++) await page.waitForTimeout(100);
  await page.getByText(warning, { exact: true }).waitFor();
  assert.deepEqual(frames.map(({ request }) => request.params), [
    { lines: 100 }, { lines: 100, level: 'warn' }, { lines: 50, level: 'warn' },
  ]);
  assert.ok(frames.every(({ response }) => response.result.file.replaceAll('\\', '/').endsWith('/aleph-qa-fixture.log')));
  assert.deepEqual(frames.at(-1).response.result.logs, [warning]);
  const width = page.viewportSize().width;
  await page.screenshot({ path: shot('gateway-logs') });

  await page.reload();
  try {
    await page.getByText(info, { exact: true }).waitFor();
  } catch (error) {
    await page.screenshot({ path: shot('gateway-logs-reload-failure') });
    throw new Error(`Gateway Logs reload at ${page.url()} saw ${requests.length} log requests and ${frames.length} responses`, { cause: error });
  }
  await page.getByText(warning, { exact: true }).waitFor();
  assert.equal(requests.length, 4);
  assert.deepEqual(frames[3].request.params, { lines: 100 });
  assert.deepEqual(frames[3].response.result.logs, [info, warning]);
  step('dashboard_gateway_logs', { width, level: 'warn', lines: 50, reopenedOnReload: true, infoColor, warningColor });

  await page.goto(`${new URL(page.url()).origin}${PANEL_PATH}#/unknown`);
  await page.reload();
  await page.getByText('Gateway: healthy', { exact: true }).waitFor();
  assert.equal(await page.getByText(info, { exact: true }).count(), 0);
  assert.equal(requests.length, 4);
  step('gateway_logs_unknown_fragment', { requests: 0 });
  await page.setViewportSize({ width: 1100, height: 720 });
}

async function verifyLegacyCredentials(browser, fixture, step, width) {
  const cookieName = '__Host-aleph-v1';
  const contextOptions = { locale: 'en-US', viewport: { width, height: 844 } };
  const overview = `${PANEL_PATH}#/dashboard/overview`;
  const ticketEntry = new URL('/dashboard/overview', fixture.origin);
  ticketEntry.searchParams.set('bt', fixture.legacy_credentials.ticket);
  const tokenEntry = new URL('/dashboard/logs', fixture.origin);
  tokenEntry.searchParams.set('token', fixture.legacy_credentials.token);

  async function open(page, entry, destination, expectedExchange) {
    const sessionRequests = [];
    page.on('request', (request) => {
      if (request.method() === 'POST' && new URL(request.url()).pathname === '/v1/session') {
        sessionRequests.push(request);
      }
    });
    const navigation = page.waitForURL(`${fixture.origin}${destination}`, { timeout: 30000 });
    const exchange = expectedExchange === null ? null : page.waitForResponse((response) =>
      response.request().method() === 'POST' && response.url() === `${fixture.origin}/v1/session`);
    const [, response] = await Promise.all([
      navigation, exchange, page.goto(entry.href, { waitUntil: 'commit', timeout: 30000 }),
    ]);
    if (response) {
      assert.equal(response.status(), expectedExchange);
      assert.deepEqual(response.request().postDataJSON(), { legacy_bootstrap_ticket: fixture.legacy_credentials.ticket });
      assert.equal(await response.request().headerValue('origin'), fixture.origin);
    }
    assert.equal(sessionRequests.length, expectedExchange === null ? 0 : 1);
    assert.equal(new URL(page.url()).search, '');
    assert.deepEqual(await page.evaluate(() => Object.keys(localStorage).filter((key) =>
      key === 'aleph_gateway_token' || key === 'aleph_device_token')), []);
  }

  const paired = await browser.newContext(contextOptions);
  const fresh = await browser.newContext(contextOptions);
  try {
    const page = await paired.newPage();
    await open(page, ticketEntry, overview, 204);
    await page.getByText('Gateway: healthy').waitFor({ timeout: 30000 });
    const cookie = (await paired.cookies(fixture.origin)).find(({ name }) => name === cookieName);
    assert.ok(cookie?.httpOnly && cookie.secure && cookie.sameSite === 'Strict' && cookie.path === '/');
    await page.close();

    const resumed = await paired.newPage();
    await open(resumed, ticketEntry, overview, 409);
    await resumed.getByText('Gateway: healthy').waitFor({ timeout: 30000 });
    assert.equal((await paired.cookies(fixture.origin)).find(({ name }) => name === cookieName)?.value, cookie.value);

    const replay = await fresh.newPage();
    await open(replay, ticketEntry, overview, 401);
    await replay.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    await replay.close();

    const token = await fresh.newPage();
    await open(token, tokenEntry, LOG_BOOKMARK, null);
    await token.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    assert.ok(!(await fresh.cookies(fixture.origin)).some(({ name }) => name === cookieName));
    step('legacy_url_credential', { width, scrubbed: true, secureHttpOnlyCookie: true,
      returnAuthorized: true, ticketReplayRejected: true, sharedTokenScrubbed: true });
  } finally {
    await Promise.all([paired.close(), fresh.close()]);
  }
}

async function benchmarkOverview(browser, fixture) {
  const { baseline, restored, served } = fixture.overview_benchmark;
  const width = fixture.viewport_width;
  const panel = `${fixture.origin}${PANEL_PATH}`;
  const context = await browser.newContext({
    locale: 'en-US', viewport: { width, height: width === 390 ? 844 : 720 }, serviceWorkers: 'block',
  });
  context.setDefaultTimeout(15000);
  const switchVersion = (version) => fs.copyFile(path.join(version, 'index.html'), path.join(served, 'index.html'));
  const samples = [];
  try {
    await switchVersion(baseline);
    const pairing = await context.newPage();
    const bootstrapErrors = [];
    pairing.on('pageerror', (error) => bootstrapErrors.push(error.message));
    pairing.on('requestfailed', (request) => bootstrapErrors.push(
      `${new URL(request.url()).pathname}: ${request.failure()?.errorText}`));
    try {
      const response = await pairing.goto(`${panel}#/dashboard/overview`);
      assert.equal(response.status(), 200);
      assert.match(response.headers()['content-security-policy'] || '', /script-src 'self' 'wasm-unsafe-eval'/);
      const token = pairing.getByPlaceholder('Pairing ticket or device token');
      const loadError = pairing.locator('#status[role="alert"]');
      await token.or(loadError).first().waitFor({ timeout: 60000 });
      if (await loadError.isVisible()) throw new Error(await loadError.innerText());
      await token.fill(fixture.ticket);
      await pairing.getByText('Pair with ticket').click();
      await pairing.getByText('Gateway: healthy', { exact: true }).waitFor();
    } catch (error) {
      throw new Error(`Benchmark pairing failed: ${bootstrapErrors.join('; ') || 'no browser errors'}`, { cause: error });
    } finally {
      await pairing.close();
    }

    for (let round = 0; round < 15; round++) {
      const versions = round % 2 === 0 ? ['baseline', 'restored'] : ['restored', 'baseline'];
      for (const version of versions) {
        await switchVersion(version === 'baseline' ? baseline : restored);
        const page = await context.newPage();
        const requests = [];
        const frames = recordRpcFrames(page, '', requests);
        const pageErrors = [];
        page.on('pageerror', (error) => pageErrors.push(error.message));
        try {
          const homeStart = performance.now();
          await page.goto(`${panel}#/dashboard/overview`, { waitUntil: 'commit' });
          const trend = page.getByLabel(/^S5 release reminder(?: \d+)?, oldest to newest:/);
          const [homeMs, cronMs] = await Promise.all([
            Promise.all([
              page.getByText(/^\d+ facts · \d+ memories$/).waitFor(),
              page.getByText(/^\d+\.\d%$/).first().waitFor(),
              page.getByText(/^\d+ ms$/).first().waitFor(),
              page.getByText('Gateway: healthy', { exact: true }).waitFor(),
              page.waitForFunction(() => {
                const refresh = [...document.querySelectorAll('button, [role="button"]')]
                  .find((node) => node.textContent.trim() === 'Refresh system overview');
                return refresh && !refresh.disabled && refresh.getAttribute('aria-disabled') !== 'true';
              }),
            ]).then(async () => {
              const activity = frames.find(({ request }) => request.method === 'activity.stats')?.response.result;
              assert.equal(typeof activity?.active_total, 'number');
              await page.getByText(String(activity.active_total), { exact: true }).first().waitFor();
              return performance.now() - homeStart;
            }),
            trend.nth(7).waitFor().then(() => performance.now() - homeStart),
          ]);
          const cronRuns = frames.filter(({ request }) => request.method === 'cron.runs');
          assert.equal(cronRuns.length, 8);
          assert.equal(new Set(cronRuns.map(({ request }) => request.params.job_id)).size, 8);
          const historyLimits = [...new Set(cronRuns.map(({ request }) => request.params.limit))];
          const historyRows = cronRuns.reduce((count, { response }) => count + response.result.runs.length, 0);

          const logsStart = performance.now();
          await page.evaluate(() => { location.hash = '#/dashboard/logs'; });
          await page.getByText(LOG_WARNING, { exact: true }).waitFor();
          const logsMs = performance.now() - logsStart;

          await page.evaluate(() => { location.hash = '#/dashboard/usage'; });
          const refresh = page.getByRole('button', { name: 'Refresh usage', exact: true });
          const runSlots = page.getByText(/^\d+ \/ \d+ slots in use$/);
          const unsupportedSlots = page.getByText('This Gateway does not report run-slot limits.', { exact: true });
          await runSlots.or(unsupportedSlots).waitFor();
          await page.getByText('Lane occupancy', { exact: true }).waitFor();
          await page.getByText('Checking usage…', { exact: true }).waitFor({ state: 'hidden' });
          const beforeRefresh = frames.length;
          const usageStart = performance.now();
          await refresh.click();
          await page.waitForFunction(() => {
            const button = [...document.querySelectorAll('button, [role="button"]')]
              .find((node) => node.textContent.trim() === 'Refresh usage');
            return button && !button.disabled && button.getAttribute('aria-disabled') !== 'true';
          });
          const usageRefreshMs = performance.now() - usageStart;
          const usageMethods = frames.slice(beforeRefresh).map(({ request }) => request.method);
          assert.ok(usageMethods.includes('gateway.metrics.run_concurrency'), 'refresh did not read Core run slots');
          assert.ok(usageMethods.includes('gateway.metrics.lanes'), 'refresh did not read Core lanes');
          assert.deepEqual(pageErrors, []);
          const rpcErrors = frames.filter(({ response }) => response.error).map(({ request, response }) => ({
            method: request.method, code: response.error.code,
          }));
          samples.push({ version, round: round + 1, warmup: round < 3, width, homeMs, cronMs, logsMs, usageRefreshMs,
            requests: requests.length, cronRequests: cronRuns.length, historyLimits, historyRows, usageMethods, rpcErrors });
          await fs.writeFile(path.join(fixture.out, 'overview-benchmark.json'), `${JSON.stringify(samples, null, 2)}\n`);
        } catch (error) {
          const rendered = await page.locator('body').innerText({ timeout: 3000 }).catch(() => '');
          await fs.writeFile(path.join(fixture.out, 'overview-benchmark-failure.json'), JSON.stringify({
            version, round: round + 1, width, path: new URL(page.url()).pathname,
            error: error.message, pageErrors, rendered: rendered.slice(0, 3000),
            frames: frames.map(({ request, response }) => ({ method: request.method, code: response.error?.code })),
          }, null, 2));
          throw error;
        } finally {
          await page.close();
        }
      }
    }
  } finally {
    await context.close();
  }
}

async function run(fixturePath) {
  const fixture = JSON.parse(await fs.readFile(fixturePath, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const publicKey = new X509Certificate(fixture.certificate).publicKey;
  const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`],
  });
  const logRequests = [];
  let logFrames = [];
  const report = { console: [], steps: [] };
  const shot = (name) => path.join(fixture.out, `web-${name}.png`);
  try {
    if (fixture.overview_benchmark) {
      await benchmarkOverview(browser, fixture);
      report.ok = true;
      return;
    }
    const width = fixture.viewport_width ?? (fixture.gateway_logs ? 390 : 1100);
    const context = await browser.newContext({ locale: 'en-US', viewport: { width, height: width === 390 ? 844 : 720 } });
    context.setDefaultTimeout(15000);
    const page = await context.newPage();
    const dashboardFrames = fixture.dashboard ? {
      system: recordRpcFrames(page, 'system.'),
      memory: recordRpcFrames(page, 'memory.stats'),
      runtimes: recordRpcFrames(page, 'runtimes.'),
      activity: recordRpcFrames(page, 'activity.stats'),
      joined: recordTopicFrames(page, 'presence.joined'),
      left: recordTopicFrames(page, 'presence.left'),
    } : null;
    const cronFrames = fixture.scheduled_job ? recordRpcFrames(page, 'cron.') : [];
    const heartbeatFrames = fixture.scheduled_heartbeat ? recordRpcFrames(page, 'heartbeat.') : [];
    const heartbeatEvents = fixture.scheduled_heartbeat ? recordTopicFrames(page, 'heartbeat.task.changed') : [];
    const usageFrames = fixture.usage ? recordRpcFrames(page, 'gateway.metrics.') : [];
    if (fixture.gateway_logs) logFrames = recordRpcFrames(page, 'daemon.logs', logRequests);
    const legacyCoexistenceHello = fixture.legacy_credentials ? recordRpcFrames(page, 'system.hello') : [];
    const logHelloFrames = fixture.gateway_logs ? recordRpcFrames(page, 'system.hello') : [];
    const behaviorFrames = fixture.gateway_behavior ? recordRpcFrames(page, 'behavior_config.') : null;
    const providerSettingsFrames = fixture.provider_settings ? recordRpcFrames(page, 'providers.') : null;
    const embeddingSettingsFrames = fixture.embedding_settings ? recordRpcFrames(page, 'embedding_providers.') : null;
    const executionSettingsFrames = fixture.execution_settings ? recordRpcFrames(page, 'execution_config.') : null;
    const securitySettingsFrames = fixture.security_settings ? recordRpcFrames(page, 'security_config.') : null;
    const skillSettingsFrames = fixture.skill_settings
      ? recordRpcFrames(page, ['skills.', 'capabilities.settings.']) : null;
    const memorySettingsFrames = fixture.memory_settings ? recordRpcFrames(page, 'memory_config.') : null;
    const memoryCapabilityFrames = fixture.memory_settings ? recordRpcFrames(page, 'capabilities.settings.') : null;
    const verifyMemory = (page, frames, step, shot, width) =>
      verifyMemorySettings(page, frames, memoryCapabilityFrames, step, shot, width);
    const sessionHistoryFrames = fixture.session_history ? recordRpcFrames(page, 'memory.sessions.') : null;
    const subagentFrames = fixture.subagents ? recordRpcFrames(page, 'subagent.') : [];
    const projectFrames = fixture.projects ? recordRpcFrames(page, 'projects.') : [];
    const projectBoardFrames = fixture.project_board ? {
      goal: recordRpcFrames(page, 'goal.'), loop: recordRpcFrames(page, 'loop.'),
      teams: recordRpcFrames(page, 'teams.'),
    } : null;
    const modelChatFrames = fixture.chat_model_reply ? recordRpcFrames(page, 'chat.') : null;
    const traceFrames = fixture.settled_thoughts_reply ? recordRpcFrames(page, 'trace.by_runs') : null;
    const translationFrames = fixture.settled_thoughts_reply ? recordRpcFrames(page, 'thought.translation.') : [];
    const rawThoughtFrames = fixture.settled_thoughts_reply ? recordTopicFrames(page, 'stream.reasoning') : [];
    const haltFrames = fixture.chat_halt_prompt ? recordTopicFrames(page, 'stream.run_complete') : [];
    const exportFrames = fixture.conversation_exports_reply ? recordRpcFrames(page, 'session.export_html') : [];
    const contextFrames = fixture.chat_model_reply ? recordRpcFrames(page, 'context.breakdown') : null;
    const approvalChatFrames = fixture.chat_approval_file ? recordRpcFrames(page, 'chat.') : null;
    const approvalFrames = fixture.chat_approval_file ? recordRpcFrames(page, 'exec.approval') : [];
    const attachmentFrames = fixture.chat_attachment ? recordRpcFrames(page, 'chat.') : null;
    const artifactFrames = fixture.conversation_files ? recordRpcFrames(page, ['artifacts.', 'canvas.']) : null;
    const reasoningChatFrames = fixture.chat_reasoning_reply ? recordRpcFrames(page, 'chat.') : null;
    const reasoningPresetFrames = fixture.chat_reasoning_reply ? recordRpcFrames(page, 'config.') : [];
    const reasoningSessionFrames = fixture.chat_reasoning_reply ? recordRpcFrames(page, 'sessions.') : [];
    const roomChatFrames = fixture.project_chat_reply ? recordRpcFrames(page, 'chat.') : [];
    const agentFrames = recordRpcFrames(page, 'agents.');
    const agentSkillFrames = fixture.agent_catalog ? recordRpcFrames(page, 'skills.') : null;
    const sessionListFrames = recordRpcFrames(page, 'sessions.list');
    const providerFrames = recordRpcFrames(page, 'providers.');
    const principalFrames = recordRpcFrames(page, 'users.');
    const observationFrames = fixture.observation_db ? recordRpcFrames(page, 'teams.') : [];
    if (fixture.teams_workspace) await instrumentTeamDirectory(page);
    const teamChanges = fixture.teams_workspace ? recordTopicFrames(page, 'team.changed') : [];
    const graphRequests = [];
    const graphFrames = fixture.nebula ? recordRpcFrames(page, 'graph.', graphRequests) : [];
    const rawCapabilityFrames = fixture.memory_raw ? recordRpcFrames(page, 'panel.capabilities.snapshot') : [];
    const vaultFrames = fixture.nebula === 'normal' || fixture.memory_raw ? recordRpcFrames(page, 'memory.') : [];
    page.on('console', (message) => {
      if (message.type() === 'error' || message.type() === 'warning') {
        report.console.push(`${message.type()}: ${message.text()}`);
      }
    });
    const step = (name, detail = {}) => report.steps.push({ name, ...detail });
    if (fixture.legacy_credentials) await verifyLegacyCredentials(browser, fixture, step, width);

    const bookmark = fixture.preview_bookmarks ? '/dashboard/logs' : LOG_BOOKMARK;
    const entry = fixture.gateway_logs ? bookmark : PANEL_PATH;
    // Capture the runtime's own Wasm response, which can exceed Chromium's default body buffer.
    const network = await context.newCDPSession(page);
    const wasmResource = 32 * 1024 * 1024;
    await network.send('Network.enable', {
      maxResourceBufferSize: wasmResource,
      maxTotalBufferSize: 2 * wasmResource,
    });
    const isPanelWasm = (address) => {
      const url = new URL(address);
      return url.origin === fixture.origin && /^\/v1\/panel\/nsh(?:\.[a-f0-9]+)?\.wasm$/.test(url.pathname);
    };
    const wasmRequests = new Map();
    network.on('Network.responseReceived', ({ requestId, response }) => {
      if (isPanelWasm(response.url)) wasmRequests.set(response.url, requestId);
    });
    const [wasmResponse, response] = await Promise.all([
      page.waitForResponse((candidate) => isPanelWasm(candidate.url()), { timeout: 30000 }),
      page.goto(`${fixture.origin}${entry}`),
    ]);
    if (fixture.preview_bookmarks && fixture.gateway_logs) {
      assert.equal(page.url(), `${fixture.origin}${LOG_BOOKMARK}`);
      assert.equal(new URL(response.request().redirectedFrom().url()).pathname, bookmark);
    }
    const csp = response.headers()['content-security-policy'] || '';
    assert.equal(response.status(), 200);
    assert.match(csp, /script-src 'self' 'wasm-unsafe-eval'/);
    assert.equal(response.headers()['x-content-type-options'], 'nosniff');
    assert.equal(wasmResponse.status(), 200);
    const wasmMime = wasmResponse.headers()['content-type'];
    assert.equal(wasmMime, 'application/wasm');
    await wasmResponse.finished();
    const requestId = wasmRequests.get(wasmResponse.url());
    assert.ok(requestId, 'Chromium did not report the runtime Wasm request');
    const { body, base64Encoded } = await network.send('Network.getResponseBody', { requestId });
    await network.detach();
    assert.equal(base64Encoded, true);
    const wasm = Buffer.from(body, 'base64');
    assert.deepEqual(wasm.subarray(0, 8), Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]));
    step('nsh_wasm', {
      path: new URL(wasmResponse.url()).pathname, width, mime: wasmMime,
      sha256: createHash('sha256').update(wasm).digest('hex'),
    });
    await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    assert.equal(logRequests.length, 0);
    await page.screenshot({ path: shot('pairing') });
    step('served_and_unpaired', { status: response.status(), csp, nosniff: response.headers()['x-content-type-options'] });

    // 2. Pair with a real ticket, then the three shell modules show real data.
    const sessionResponse = fixture.legacy_credentials ? page.waitForResponse((candidate) => {
      const url = new URL(candidate.url());
      return candidate.request().method() === 'POST' && url.origin === fixture.origin && url.pathname === '/v1/session';
    }) : null;
    await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.ticket);
    await page.getByText('Pair with ticket').click();
    if (sessionResponse) {
      const exchange = await sessionResponse;
      assert.ok(exchange.ok(), `Same-origin session exchange returned HTTP ${exchange.status()}`);
      const cookie = (await context.cookies(fixture.origin)).find(({ name }) => name === '__Host-aleph-v1');
      assert.ok(cookie?.httpOnly && cookie.secure);
      for (let attempts = 0; legacyCoexistenceHello.length === 0 && attempts < 150; attempts += 1) {
        await page.waitForTimeout(100);
      }
      assert.ok(legacyCoexistenceHello.at(-1)?.response.result?.subject, 'Web v1 socket did not identify the paired subject');
      step('legacy_coexists_with_v1_pairing', { width, sameOrigin: true, secureHttpOnlyCookie: true, subjectVerified: true });
      report.ok = true;
      return;
    }
    if (!fixture.gateway_logs && width === 390) {
      const menu = page.getByLabel('Dashboard navigation', { exact: true });
      await menu.or(page.getByText('Gateway: healthy', { exact: true })).first().waitFor({ timeout: 30000 });
      if (await menu.isVisible()) await openDashboardHome(page);
    }
    await page.getByText(fixture.gateway_logs ? LOG_INFO : 'Gateway: healthy').waitFor({ timeout: 30000 });
    if (fixture.teams_workspace || fixture.teams_board_profile) {
      if (fixture.teams_board_profile) await profileTeamsBoard(page, observationFrames, step);
      else {
        try {
          await verifyTeamsWorkspace(page, observationFrames, teamChanges, step, shot);
        } catch (error) {
          await page.screenshot({ path: shot('teams-workspace-failure') }).catch(() => {});
          step('teams_workspace_failure', {
            panel: await page.locator('body').ariaSnapshot().catch(() => ''),
            replies: observationFrames.map(({ request, response }) => ({ method: request.method, response })),
          });
          throw error;
        }
      }
      report.ok = true;
      return;
    }
    if (fixture.gateway_logs) await verifyGatewayLogs(page, logFrames, logRequests, step, shot);
    if (fixture.preview_bookmarks && fixture.dashboard) {
      await verifyRuntimeBookmark(page, dashboardFrames.runtimes, step);
      report.ok = true;
      return;
    }
    if (fixture.preview_bookmarks && fixture.usage) {
      await verifyUsageBookmark(page, step);
      report.ok = true;
      return;
    }
    if (fixture.preview_bookmarks && fixture.scheduled_job) {
      await verifyScheduledJobs(page, fixture.scheduled_job, cronFrames, step, shot,
        fixture.scheduled_job_toggle, fixture.scheduled_job_action, width, true);
      if (fixture.scheduled_job_editor) await verifyScheduledJobEditor(page, cronFrames, step, shot, width);
      report.ok = true;
      return;
    }
    if (fixture.preview_bookmarks && fixture.gateway_behavior) {
      await verifyGatewayBehavior(page, behaviorFrames, step, shot, width);
      report.ok = true;
      return;
    }
    if (fixture.preview_bookmarks) {
      const settingsCases = [
        [providerSettingsFrames, verifyProviderSettings], [embeddingSettingsFrames, verifyEmbeddingSettings],
        [executionSettingsFrames, verifyExecutionSettings], [skillSettingsFrames, verifySkillSettings],
        [memorySettingsFrames, verifyMemory],
      ].filter(([frames]) => frames);
      for (const [frames, verify] of settingsCases) {
        await verify(page, frames, step, shot, width);
      }
      if (sessionHistoryFrames) {
        await verifySessionHistory(page, sessionHistoryFrames, step, shot, fixture.session_preview, fixture.session_tool_outputs, width);
      }
      if (settingsCases.length || sessionHistoryFrames) {
        report.ok = true;
        return;
      }
    }
    if (fixture.preview_bookmarks && fixture.agent_files) {
      const readEntry = (path) => new Promise((resolve, reject) => {
        https.get(new URL(path, fixture.origin), { ca: fixture.certificate, timeout: 10000 }, (response) => {
          response.resume();
          response.on('end', () => resolve(response));
          response.on('error', reject);
        }).on('timeout', function () { this.destroy(new Error('Agent bookmark request timed out')); }).on('error', reject);
      });
      const escapes = 'team%2Fblue%20%26%22%23';
      for (const [path, hash] of [
        ['/agents/main', 'main/overview'],
        ['/agents/main/retired-tab', 'main/overview'],
        [`/agents/${escapes}/skills/`, `${escapes}/skills`],
      ]) {
        const entry = await readEntry(path);
        assert.equal(entry.statusCode, 307, path);
        assert.equal(entry.headers.location, `${PANEL_PATH}#/agents/${hash}`);
        assert.equal(entry.headers['cache-control'], 'no-store');
      }
      const malformed = await readEntry('/agents/main%00/files');
      assert.equal(malformed.statusCode, 404);
      assert.equal(malformed.headers.location, undefined);
      await page.setViewportSize({ width: 390, height: 844 });
      const legacy = new URL('/agents/main/files', fixture.origin);
      const response = await page.goto(legacy.href);
      assert.equal(response.status(), 200, `Agent bookmark returned HTTP ${response.status()}`);
      assert.equal(response.request().redirectedFrom()?.url(), legacy.href);
      await page.waitForURL('**/#/agents/main/files');
      await page.getByLabel('Open file S5-QA.md', { exact: true }).click();
      assert.match(await page.getByLabel('Workspace file contents', { exact: true }).inputValue(), /Synthetic S5 persona contents/);
      step('legacy_agent_bookmark', { path: legacy.pathname, tab: 'files', narrowWidth: 390 });
      report.ok = true;
      return;
    }
    if (fixture.preview_bookmarks && !fixture.gateway_logs) {
      const memoryPage = await context.newPage();
      const memoryFrames = recordRpcFrames(memoryPage, 'memory.listFacts');
      const navigation = { waitUntil: 'domcontentloaded', timeout: 30000 };
      const overview = memoryPage.getByText('Gateway: healthy', { exact: true });
      const vaultPage = memoryPage.getByText('1–30 of 102', { exact: true });
      await memoryPage.goto(`${fixture.origin}${PANEL_PATH}#/dashboard/overview`, navigation);
      await overview.waitFor({ timeout: 30000 });
      const memory = await memoryPage.goto(`${fixture.origin}/dashboard/memory`, navigation);
      assert.equal(new URL(memory.request().redirectedFrom().url()).pathname, '/dashboard/memory');
      assert.equal(memoryPage.url(), `${fixture.origin}${PANEL_PATH}#/memory?view=table`);
      await vaultPage.waitFor({ timeout: 30000 });
      await memoryPage.reload(navigation);
      await vaultPage.waitFor({ timeout: 30000 });
      await memoryPage.goBack(navigation);
      await overview.waitFor({ timeout: 30000 });
      await memoryPage.goForward(navigation);
      await vaultPage.waitFor({ timeout: 30000 });
      assert.ok(memoryFrames.some(({ response }) => !!response.result));
      await memoryPage.close();
      step('legacy_dashboard_memory_bookmark', { width, path: '/dashboard/memory', history: true, vaultRead: true });
      report.ok = true;
      return;
    }
    await page.screenshot({ path: shot('overview') });
    const cookies = (await context.cookies()).map((cookie) => ({
      name: cookie.name, httpOnly: cookie.httpOnly, secure: cookie.secure, sameSite: cookie.sameSite,
    }));
    step('paired_overview_healthy', { cookies });
    if (fixture.approval_only) {
      await verifyChatApproval(page, approvalChatFrames, approvalFrames, step, shot,
        path.dirname(fixturePath), fixture.chat_approval_file, fixture.phone_alerts, fixture.viewport_width ?? 390, fixture.approval_decision);
      report.ok = true;
      return;
    }
    async function replayNebula() {
      try {
        await verifyNebula(page, fixture, graphFrames, graphRequests, vaultFrames, step, shot);
      } catch (error) {
        report.graphFrames = graphFrames.map(({ request, response, bytes }) => ({
          method: request.method, params: request.params, bytes,
          error: response.error, returnedAddress: response.result?.node && {
            agent_id: response.result.node.agent_id, node_id: response.result.node.id,
          },
        }));
        await page.screenshot({ path: shot('nebula-failure') }).catch(() => {});
        throw error;
      }
    }
    if (fixture.nebula_only) {
      await replayNebula();
      report.ok = true;
      return;
    }
    if (dashboardFrames) {
      await verifyDashboard(page, dashboardFrames, fixture, browser, step, shot);
      // Count section-specific RPCs from the start of their dedicated checks.
      for (const frames of [cronFrames, usageFrames, subagentFrames]) frames.length = 0;
    }
    if (fixture.scheduled_job) {
      await verifyScheduledJobs(page, fixture.scheduled_job, cronFrames, step, shot,
        fixture.scheduled_job_toggle, fixture.scheduled_job_action, fixture.viewport_width ?? undefined);
    }
    if (fixture.scheduled_job_editor) {
      await verifyScheduledJobEditor(page, cronFrames, step, shot, fixture.viewport_width ?? undefined);
    }
    if (fixture.scheduled_heartbeat) {
      const width = fixture.viewport_width ?? 390;
      await verifyScheduledHeartbeat(page, heartbeatFrames, heartbeatEvents, step, shot, width);
      await verifyScheduledMember(page, browser, fixture, step, width);
    }
    if (fixture.usage) await verifyUsage(page, usageFrames, step, shot, fixture.viewport_width);
    if (fixture.subagents) await verifySubagents(page, subagentFrames, step, shot, fixture.viewport_width);
    if (fixture.projects) await verifyProjects(page, projectFrames, step, shot, fixture);
    await openPanelModule(page, 'Sessions');
    let listedSessions;
    for (let attempt = 0; attempt < 150; attempt++) {
      listedSessions = sessionListFrames.findLast((frame) => frame.response)?.response.result?.sessions;
      if (Array.isArray(listedSessions)) break;
      await page.waitForTimeout(100);
    }
    assert.ok(Array.isArray(listedSessions), 'expected the authorized session list');
    if (fixture.session_history) {
      await page.getByText('agent:main:main:s120', { exact: true }).waitFor({ timeout: 15000 });
    } else if (listedSessions.length) {
      const first = listedSessions[0];
      await page.getByRole('button', { name: `Open chat ${first.label || first.topic || first.key}`, exact: true })
        .first().waitFor({ timeout: 15000 });
    } else {
      await page.getByText('No sessions yet').waitFor({ timeout: 15000 });
    }
    step('sessions_listed', { count: listedSessions.length });
    if (approvalChatFrames) await verifyChatApproval(page, approvalChatFrames, approvalFrames, step, shot,
      path.dirname(fixturePath), fixture.chat_approval_file, fixture.phone_alerts);
    const attachmentAddress = attachmentFrames
      ? await verifyChatAttachments(page, attachmentFrames, artifactFrames, step, shot,
        fixture.chat_attachment, fixture.certificate)
      : undefined;
    if (reasoningChatFrames) await verifyChatReasoning(page, reasoningChatFrames, reasoningPresetFrames,
      reasoningSessionFrames, step, shot, fixture.chat_reasoning_reply);
    if (traceFrames) await verifySettledThoughts(page, traceFrames, translationFrames, rawThoughtFrames, fixture.settled_thoughts_reply, step);
    if (modelChatFrames) await verifyChatModel(page, modelChatFrames, contextFrames, step, shot, fixture.chat_model_reply);
    if (fixture.chat_cache_reply) await verifyChatCache(page, fixture.chat_cache_reply, step);
    if (fixture.chat_halt_prompt) await verifyChatHalt(page, fixture.chat_halt_prompt, haltFrames, step);
    if (fixture.conversation_exports_reply) await verifyConversationExports(page, fixture.conversation_exports_reply, exportFrames, step);
    if (fixture.project_chat_reply) {
      await page.setViewportSize({ width: 390, height: 844 });
      const room = await verifyProjectChat(page, projectFrames, roomChatFrames, step, shot, fixture.project_chat_reply);
      await verifyProjectChatAccess(browser, page, fixture, room, step);
    }
    await page.setViewportSize({ width: 390, height: 844 });
    const directoryStart = agentFrames.length;
    await openPanelModule(page, 'Agents');
    const mainAgentRow = page.getByRole('button', { name: 'Open agent Main Agent', exact: true });
    const agentBack = page.getByRole('button', { name: 'All agents', exact: true });
    const showAgentDirectory = async () => {
      await mainAgentRow.or(agentBack).first().waitFor();
      if (await agentBack.isVisible()) await agentBack.click();
      await agentBack.waitFor({ state: 'hidden' });
      await mainAgentRow.waitFor();
    };
    await mainAgentRow.waitFor({ timeout: 15000 });
    const directoryReads = () => agentFrames.slice(directoryStart).filter(({ request }) => request.method === 'agents.list');
    await page.getByLabel('Refresh agents', { exact: true }).click();
    for (let attempt = 0; attempt < 100 && directoryReads().length < 2; attempt++) {
      await page.waitForTimeout(100);
    }
    assert.equal(directoryReads().length, 2);
    for (const { response } of directoryReads()) {
      assert.equal(response.result.default_id, 'main');
      assert.ok(response.result.agents.some((agent) => agent.id === 'main' && agent.is_default));
    }
    await page.screenshot({ path: shot('agents') });
    await page.setViewportSize({ width: 1200, height: 844 });
    await page.getByLabel('Agent overview', { exact: true }).waitFor({ timeout: 5000 });
    await page.getByText('main', { exact: true }).waitFor();
    await mainAgentRow.click();
    await page.setViewportSize({ width: 390, height: 844 });
    await agentBack.waitFor();
    await showAgentDirectory();
    step('agent_first_wide_selection', { id: 'main', width: 1200 });
    // Give Chromium a paint after the viewport and the NSH layout have resized.
    await page.evaluate(() => new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(resolve));
    }));
    assert.equal(await mainAgentRow.count(), 1);
    assert.equal(await page.locator('#app > .nsh-root').count(), 1);
    await page.screenshot({ path: shot('agents-narrow') });
    step('agent_directory', { defaultAgent: 'main', reads: directoryReads().length, narrowWidth: 390 });
    if (fixture.agents_member_ticket) {
      const memberContext = await browser.newContext({ locale: 'en-US', viewport: { width: 390, height: 844 } });
      try {
        const memberPage = await memberContext.newPage();
        const memberFrames = recordRpcFrames(memberPage, 'agents.');
        await memberPage.goto(`${fixture.origin}/v1/panel/`);
        await memberPage.getByPlaceholder('Pairing ticket or device token').fill(fixture.agents_member_ticket);
        await memberPage.getByText('Pair with ticket').click();
        await openPanelModule(memberPage, 'Agents');
        const memberAgent = memberPage.getByRole('button', { name: 'Open agent Main Agent', exact: true });
        await memberAgent.waitFor();
        for (let attempt = 0; attempt < 100 && memberFrames.length < 2; attempt++) {
          await memberPage.waitForTimeout(100);
        }
        const roster = memberFrames.find(({ request }) => request.method === 'agents.list');
        const directoryBinding = memberFrames.find(({ request }) => request.method === 'agents.bindings');
        assert.ok(roster?.response.result?.agents.some(({ id }) => id === 'main'));
        assert.equal(directoryBinding?.response.error?.code, -32000);
        await memberAgent.click();
        await memberPage.getByLabel('Agent channels', { exact: true }).click();
        await memberPage.getByText('This Agent page requires administrator permission.', { exact: true }).waitFor();
        const bindingReads = memberFrames.filter(({ request }) => request.method === 'agents.bindings');
        assert.deepEqual(bindingReads.map(({ response }) => response.error?.code), [-32000]);
        step('agent_member_directory', { defaultAgent: roster.response.result.default_id, bindingDenial: -32000,
          channelsPermissionShown: true });
        if (fixture.agent_settings) {
          await memberPage.getByLabel('Agent overview', { exact: true }).click();
          const memberName = memberPage.getByRole('textbox', { name: 'Agent name', exact: true });
          await memberName.fill('Denied member edit');
          await memberPage.getByRole('button', { name: 'Save Agent settings', exact: true }).click();
          await memberPage.getByText('Agent settings require administrator permission.', { exact: true }).waitFor();
          const memberWrites = memberFrames.filter(({ request }) => request.method === 'agents.update');
          assert.equal(memberWrites.length, 1);
          assert.deepEqual(memberWrites[0].request.params, { id: 'main', patch: { name: 'Denied member edit' } });
          assert.equal(memberWrites[0].response.error?.code, -32000);
          await memberPage.getByText('★ Default', { exact: true }).waitFor();
          step('agent_member_settings_denied', { id: 'main', writeDenial: -32000 });
        }
      } finally {
        await memberContext.close();
      }
    }
    await mainAgentRow.click();
    const agentNameField = page.getByRole('textbox', { name: 'Agent name', exact: true });
    try {
      await agentNameField.waitFor();
    } catch (error) {
      await page.screenshot({ path: shot('agent-overview-failed') });
      await fs.writeFile(path.join(fixture.out, 'agent-overview-failed.txt'), await page.locator('body').ariaSnapshot());
      throw error;
    }
    assert.equal(await agentNameField.inputValue(), 'Main Agent');
    await mainAgentRow.waitFor({ state: 'hidden' });
    await page.getByText('★ Default', { exact: true }).waitFor();
    assert.equal(await page.getByText('Delete Agent', { exact: true }).count(), 0);
    await page.getByText(/^Workspace files · \d+$/).waitFor();
    const details = agentFrames.filter(({ request }) => request.method === 'agents.get');
    assert.ok(details.length >= 1);
    for (const { request, response } of details) {
      assert.deepEqual(request.params, { id: 'main' });
      assert.equal(response.result.definition.id, 'main');
    }
    await page.screenshot({ path: shot('agent-overview-narrow') });
    if (fixture.agent_files) {
      await page.getByLabel('Agent workspace files', { exact: true }).click();
      await page.waitForURL('**/#/agents/main/files');
      await page.getByLabel('Open file S5-QA.md', { exact: true }).click();
      const fileEditor = page.getByLabel('Workspace file contents', { exact: true });
      assert.match(await fileEditor.inputValue(), /Synthetic S5 persona contents/);
      assert.deepEqual(agentFrames.filter(({ request }) => request.method.startsWith('agents.files.')).map(({ request }) =>
        [request.method, request.params]), [
        ['agents.files.list', { agent_id: 'main', include_missing_identity_files: true }],
        ['agents.files.get', { agent_id: 'main', filename: 'S5-QA.md' }],
      ]);
      await page.screenshot({ path: shot('agent-file-narrow') });
      step('agent_file', { id: 'main', filename: 'S5-QA.md', narrowWidth: 390 });
      if (fixture.agent_file_edit) {
        const updated = 'Updated S5 persona contents\nSecond line';
        await fileEditor.fill(updated);
        await page.getByText('Save', { exact: true }).click();
        await page.getByText('File saved.', { exact: true }).waitFor();
        assert.equal(await fileEditor.inputValue(), updated);
        const writes = agentFrames.filter(({ request }) => request.method === 'agents.files.set');
        assert.equal(writes.length, 1);
        assert.deepEqual(writes[0].request.params, { agent_id: 'main', filename: 'S5-QA.md', content: updated });
        assert.deepEqual(writes[0].response.result, { success: true });
        const reload = agentFrames.filter(({ request }) => request.method === 'agents.files.get').at(-1);
        assert.equal(reload.response.result.content, updated);
        step('agent_file_edit', { id: 'main', filename: 'S5-QA.md', narrowWidth: 390 });
      }
      if (fixture.agent_file_create) {
        await page.getByText('All files', { exact: true }).click();
        await page.getByLabel('Create IDENTITY.md', { exact: true }).click();
        await page.getByText('File saved.', { exact: true }).waitFor();
        assert.equal(await fileEditor.inputValue(), '');
        const creation = agentFrames.filter(({ request }) => request.method === 'agents.files.set').at(-1);
        assert.deepEqual(creation.request.params, { agent_id: 'main', filename: 'IDENTITY.md', content: '', create_only: true });
        assert.equal(creation.response.result.success, true);
        const readback = agentFrames.filter(({ request }) => request.method === 'agents.files.get').at(-1);
        assert.equal(readback.response.result.content, '');
        await page.getByText('All files', { exact: true }).click();
        await page.getByLabel('Open file IDENTITY.md', { exact: true }).waitFor();
        assert.equal(await page.getByLabel('Create IDENTITY.md', { exact: true }).count(), 0);
        step('agent_file_create', { id: 'main', filename: 'IDENTITY.md', narrowWidth: 390 });
      }
      await page.goBack();
      await page.waitForURL('**/#/agents/main/overview');
      await page.getByText(/^Workspace files · \d+$/).waitFor();
      await page.goForward();
      await page.waitForURL('**/#/agents/main/files');
      await page.getByLabel('Open file S5-QA.md', { exact: true }).waitFor();
      await page.reload();
      await page.getByLabel('Open file S5-QA.md', { exact: true }).waitFor();
      step('agent_bookmark_roundtrip', { id: 'main', tab: 'files', narrowWidth: 390 });
    }
    if (fixture.agent_catalog) {
      await page.getByLabel('Agent channels', { exact: true }).click();
      await page.getByText('Not Bound', { exact: true }).waitFor();
      const channels = agentFrames.find(({ request }) => request.method === 'agents.bindings');
      assert.ok(channels?.response?.result?.bindings);
      await page.getByLabel('Agent teams', { exact: true }).click();
      await page.getByText('S5 Agent team', { exact: true }).waitFor();
      assert.equal(await page.getByText('S5 Private Agent team', { exact: true }).count(), 0);
      const teams = agentFrames.find(({ request }) => request.method === 'agents.teams');
      assert.deepEqual(teams.request.params, { agent_id: 'main' });
      assert.deepEqual(teams.response.result.teams.map(({ id, status, leader_id, member_count }) =>
        ({ id, status, leader_id, member_count })), [
        { id: 's5-agent-team', status: 'active', leader_id: 'main', member_count: 1 },
      ]);
      await page.getByText(/Leader main/).waitFor();
      await page.getByText(/\b1 members?\b/).waitFor();
      await page.getByLabel('Agent skills', { exact: true }).click();
      await page.getByText('The Skills provider is dormant. Refresh to start it.').waitFor();
      assert.equal(agentSkillFrames.filter(({ request }) => request.method === 'skills.refresh').length, 0);
      const refreshButton = page.getByRole('button', { name: 'Refresh skills', exact: true });
      const refreshes = () => agentSkillFrames.filter(({ request }) => request.method === 'skills.refresh');
      let refresh;
      for (let attempt = 0; attempt < 3; attempt++) {
        await refreshButton.click();
        for (let tick = 0; tick < 100 && refreshes().length <= attempt; tick++) {
          await page.waitForTimeout(100);
        }
        refresh = refreshes()[attempt];
        if (refresh?.response?.result?.catalog !== 'unavailable') break;
        // The provider can revise its catalog while starting. Exercise the page's explicit retry.
        await page.getByText('The Skills provider is unavailable.', { exact: true }).waitFor();
      }
      assert.ok(refresh?.response?.result?.skills?.some(({ id }) => id === 's5-persona-check'),
        `Skills refresh did not return the fixture skill: ${JSON.stringify(refresh?.response ?? null)}`);
      const filter = page.getByLabel('Find Agent skills', { exact: true });
      await filter.fill('s5-persona-check');
      await page.getByLabel('Disable s5-persona-check', { exact: true }).click();
      await page.getByText('Save skills', { exact: true }).click();
      await page.getByText('Agent skill configuration saved.', { exact: true }).waitFor();
      await page.getByLabel('Allow s5-persona-check', { exact: true }).waitFor();
      const patch = agentFrames.find(({ request }) => request.method === 'agents.update');
      assert.deepEqual(patch.request.params, { id: 'main', patch: { skills_blacklist: ['s5-persona-check'] } });
      assert.equal(patch.response.result.success, true);
      const reload = agentFrames.filter(({ request }) => request.method === 'agents.get').at(-1);
      assert.deepEqual(reload.response.result.definition.skills_blacklist, ['s5-persona-check']);
      await page.screenshot({ path: shot('agent-skills-narrow') });
      step('agent_catalog', { id: 'main', skill: 's5-persona-check', narrowWidth: 390,
        refreshAttempts: refreshes().length });
    }
    if (fixture.agent_settings) {
      await page.getByLabel('Agent overview', { exact: true }).click();
      await agentNameField.waitFor();
      const primaryModel = page.getByRole('combobox', { name: 'Primary model', exact: true });
      const systemModel = 'Inherit system default';
      const chooseModel = async (name) => {
        await primaryModel.click();
        await page.getByRole('option', { name, exact: true }).click();
      };
      await primaryModel.getByText(systemModel, { exact: true }).waitFor();
      assert.equal(await page.getByText('Edit Agent settings', { exact: true }).count(), 0);
      const catalog = providerFrames.find(({ request }) => request.method === 'providers.catalog');
      assert.deepEqual(catalog.request.params, { view: 'configured' });
      const provider = catalog.response.result.items.find(({ id }) => id === 'anthropic');
      assert.ok(provider?.roster.some(({ id }) => id === 's5-settings-model'));
      const users = principalFrames.find(({ request }) => request.method === 'users.list');
      const owner = users.response.result.users.find(({ user_id }) => user_id === 'u-owner');
      const agentEmoji = page.getByRole('textbox', { name: 'Agent emoji', exact: true });
      const agentDescription = page.getByRole('textbox', { name: 'Agent description', exact: true });
      await agentEmoji.fill('🧭');
      await agentDescription.fill('S5 settings description');
      assert.ok(owner, 'owner principal missing from fixture');
      const configuredModel = `${provider.display_name} / s5-settings-model`;
      await chooseModel(configuredModel);
      await page.getByRole('checkbox', { name: owner.display_name, exact: true }).click();
      await page.getByText('Save Agent settings', { exact: true }).click();
      await page.getByText('Agent settings saved.', { exact: false }).waitFor();
      const write = agentFrames.findLast(({ request }) => request.method === 'agents.update');
      const expected = { identity: { emoji: '🧭', description: 'S5 settings description' },
        model: { provider: 'anthropic', model: 's5-settings-model' }, allowed_users: ['u-owner'] };
      assert.deepEqual(write.request.params, { id: 'main', patch: expected });
      assert.equal(write.response.result.success, true);
      assert.equal(typeof write.response.result.allowed_users_applied_live, 'boolean');
      const readback = agentFrames.findLast(({ request }) => request.method === 'agents.get');
      for (const [field, value] of Object.entries(expected)) assert.deepEqual(readback.response.result.definition[field], value);
      await agentDescription.waitFor();
      assert.equal(await agentDescription.inputValue(), 'S5 settings description');
      await primaryModel.getByText(configuredModel, { exact: true }).waitFor();
      await page.screenshot({ path: shot('agent-settings-narrow') });
      await page.getByLabel('Agent workspace files', { exact: true }).click();
      await page.getByRole('button', { name: 'Open file SOUL.md', exact: true }).waitFor();
      await page.getByLabel('Agent overview', { exact: true }).click();
      await agentDescription.waitFor();
      assert.equal(await agentDescription.inputValue(), expected.identity.description);
      await primaryModel.getByText(configuredModel, { exact: true }).waitFor();
      assert.equal(await page.getByRole('checkbox', { name: owner.display_name, exact: true }).isChecked(), true);
      step('agent_settings', { id: 'main', narrowWidth: 390, liveAdmission: write.response.result.allowed_users_applied_live,
        confirmedAfterTabSwitch: true });

      const resetStart = agentFrames.length;
      const ownerAdmission = page.getByRole('checkbox', { name: owner.display_name, exact: true });
      await chooseModel(systemModel);
      await ownerAdmission.click();
      await page.getByText('Save Agent settings', { exact: true }).click();
      await page.getByText('Agent settings saved.', { exact: false }).waitFor();
      const resetFrames = agentFrames.slice(resetStart);
      const resetWrites = resetFrames.filter(({ request }) => request.method === 'agents.update');
      assert.equal(resetWrites.length, 1);
      assert.deepEqual(resetWrites[0].request.params, { id: 'main', patch: { model: null, allowed_users: [] } });
      assert.equal(resetWrites[0].response.result.success, true);
      const resetDefinition = resetFrames.findLast(({ request }) => request.method === 'agents.get').response.result.definition;
      assert.equal(Object.hasOwn(resetDefinition, 'model'), false);
      assert.equal(Object.hasOwn(resetDefinition, 'allowed_users'), false);
      await primaryModel.getByText(systemModel, { exact: true }).waitFor();
      assert.equal(await ownerAdmission.isChecked(), false);
      await page.getByText('All authenticated users', { exact: true }).waitFor();
      assert.equal(await agentDescription.inputValue(), expected.identity.description);
      step('agent_settings_reset', { id: 'main', systemModel: true, allAuthenticatedUsers: true });
    }
    const overviewTab = page.getByLabel('Agent overview', { exact: true });
    await page.setViewportSize({ width: 1200, height: 844 });
    await mainAgentRow.waitFor();
    await overviewTab.waitFor();
    await agentBack.waitFor({ state: 'hidden' });
    const rosterFrame = await mainAgentRow.boundingBox();
    const overviewFrame = await overviewTab.boundingBox();
    assert.ok(rosterFrame && overviewFrame && rosterFrame.x + rosterFrame.width <= overviewFrame.x,
      'The wide Agents roster should sit to the left of the detail page');
    assert.ok(overviewFrame.x + overviewFrame.width <= 1200, 'The detail tab should fit in the wide viewport');
    await page.screenshot({ path: shot('agent-detail-split') });
    await page.setViewportSize({ width: 390, height: 844 });
    await agentBack.waitFor();
    await mainAgentRow.waitFor({ state: 'hidden' });
    await overviewTab.waitFor();
    await showAgentDirectory();
    step('agent_overview', { id: 'main', narrowWidth: 390, splitWidth: 1200, detailSurvivedResize: true });
    if (fixture.agent_manage) {
      const firstManagementFrame = agentFrames.length;
      const agentRow = (name) => page.getByRole('button', { name: `Open agent ${name}`, exact: true });
      const openAgent = async (name) => {
        await showAgentDirectory();
        await agentRow(name).click();
      };
      const defaultAgent = (name) => agentRow(name).getByLabel('Default agent', { exact: true });
      const button = (name) => page.getByRole('button', { name, exact: true });
      const changeDefault = async (name) => {
        await openAgent(name);
        await button('Set default').click();
        await page.getByText('★ Default', { exact: true }).waitFor();
        await showAgentDirectory();
        await defaultAgent(name).waitFor();
      };
      await button('New Agent').click();
      const newAgentId = page.getByLabel('New Agent ID', { exact: true });
      await newAgentId.fill('s5-qa-created');
      await agentNameField.fill('S5 QA Agent');
      await button('Create Agent').click();
      await newAgentId.waitFor({ state: 'hidden' });
      await openAgent('S5 QA Agent');
      await agentNameField.waitFor();
      assert.equal(await agentNameField.inputValue(), 'S5 QA Agent');
      assert.equal(await button('Rename Agent').count(), 0);
      await agentNameField.fill('S5 Renamed Agent');
      await button('Save Agent settings').click();
      await page.getByText('Agent settings saved.', { exact: false }).waitFor();
      const renamed = agentFrames.findLast(({ request }) => request.method === 'agents.get');
      assert.equal(renamed.response.result.definition.name, 'S5 Renamed Agent');
      await changeDefault('S5 Renamed Agent');
      await changeDefault('Main Agent');
      await openAgent('S5 Renamed Agent');
      if (fixture.scheduled_job) {
        await button('Agent scheduled jobs').click();
        const cronAgent = page.getByLabel('Scheduled job Agent ID', { exact: true });
        await page.waitForFunction(() =>
          document.querySelector('[aria-label="Scheduled job Agent ID"]')?.value === 's5-qa-created');
        assert.equal(await cronAgent.inputValue(), 's5-qa-created');
        await button('Return to scheduled jobs').click();
        await button('New scheduled job').click();
        await cronAgent.waitFor();
        assert.equal(await cronAgent.inputValue(), 'main');
        await button('Return to scheduled jobs').click();
        await openPanelModule(page, 'Agents');
        await openAgent('S5 Renamed Agent');
        step('agent_scheduled_job_landing', { scopedAgent: 's5-qa-created', ordinaryAgent: 'main' });
      }
      await button('Delete Agent').click();
      assert.equal(agentFrames.filter(({ request }) => request.method === 'agents.delete').length, 0);
      const confirmDeletion = button('Confirm deletion');
      await confirmDeletion.click();
      await confirmDeletion.waitFor({ state: 'hidden' });
      await agentBack.waitFor({ state: 'hidden' });
      await mainAgentRow.waitFor();
      await agentRow('S5 Renamed Agent').waitFor({ state: 'hidden' });
      const management = agentFrames.slice(firstManagementFrame).filter(({ request }) =>
        ['agents.create', 'agents.update', 'agents.set_default', 'agents.delete'].includes(request.method));
      assert.deepEqual(management.map(({ request }) => [request.method, request.params]), [
        ['agents.create', { id: 's5-qa-created', name: 'S5 QA Agent', archetype: 'assistant' }],
        ['agents.update', { id: 's5-qa-created', patch: { name: 'S5 Renamed Agent' } }],
        ['agents.set_default', { id: 's5-qa-created' }],
        ['agents.set_default', { id: 'main' }],
        ['agents.delete', { id: 's5-qa-created' }],
      ]);
      assert.ok(management.every(({ response }) => response?.result?.success === true));
      await page.setViewportSize({ width: 1100, height: 720 });
      step('agent_management', { deletedAgent: 's5-qa-created', defaultAgent: 'main', narrowWidth: 390 });
    }
    if (fixture.project_memory) await verifyProjectMemory(page, projectFrames, step, shot);
    if (projectBoardFrames) await verifyProjectBoard(page, fixture.project_board, projectBoardFrames, step, shot);
    await openPanelModule(page, 'Capabilities');
    await page.getByText('enabled').first().waitFor({ timeout: 15000 });
    await page.screenshot({ path: shot('capabilities') });
    step('capabilities_open', { texts: (await page.locator('body').innerText()).split('\n').filter(Boolean) });
    if (fixture.nebula) await replayNebula();

    if (fixture.memory_raw) {
      const nebula = rawCapabilityFrames.at(-1)?.response.result?.declarations.find(({ descriptor }) =>
        descriptor.key.plugin_id === 'aleph' && descriptor.key.tab_id === 'memory-nebula');
      assert.ok(nebula?.descriptor.permissions.includes('memory.delete'),
        `Memory Vault lacks the mounted deletion permission: ${JSON.stringify(nebula?.descriptor.permissions)}`);
      await verifyRawMemory(page, vaultFrames, step, shot, fixture.nebula === 'off');
    }
    if (fixture.observe_tasks) await verifyObservation(page, fixture, observationFrames, step, shot);
    if (fixture.team_details) await verifyTeamDetails(page, observationFrames, step, shot);
    const teamName = fixture.team_task_activity
      ? await verifyTeamTaskActivity(page, fixture, observationFrames, step, shot) : 'S4 Release';
    if (fixture.team_details) await verifyTeamDisband(page, observationFrames, step, teamName);

    // 3. Settings → Menu: Capabilities first, Sessions hidden.
    if (behaviorFrames) await verifyGatewayBehavior(page, behaviorFrames, step, shot);
    const settingsLanding = new URL('/v1/panel/#/settings', page.url()).href;
    const waitForSettingsLanding = async () => {
      await page.waitForURL(settingsLanding);
      await page.getByLabel('Settings overview', { exact: true }).waitFor();
    };
    await page.getByLabel('Settings', { exact: true }).first().click();
    await waitForSettingsLanding();
    for (const [frames, verify] of [
      [providerSettingsFrames, verifyProviderSettings],
      [embeddingSettingsFrames, verifyEmbeddingSettings],
      [executionSettingsFrames, verifyExecutionSettings],
      [skillSettingsFrames, verifySkillSettings],
      [memorySettingsFrames, verifyMemory],
    ]) {
      if (!frames) continue;
      await verify(page, frames, step, shot);
      await page.goto(settingsLanding);
      await waitForSettingsLanding();
    }
    if (securitySettingsFrames) {
      await verifySecuritySettings(page, securitySettingsFrames, step, shot);
      await page.goto(settingsLanding);
      await waitForSettingsLanding();
    }
    if (sessionHistoryFrames) {
      await verifySessionHistory(page, sessionHistoryFrames, step, shot, fixture.session_preview, fixture.session_tool_outputs);
      await page.goto(settingsLanding);
      await waitForSettingsLanding();
    }
    await page.goto(new URL('#/settings/menu', settingsLanding).href);
    const moveUp = page.getByLabel('Move Capabilities up');
    await moveUp.waitFor();
    const menuSize = await page.getByRole('button', { name: /^Move .* up$/ }).count();
    // Once Capabilities reaches the first position, the move control is disabled.
    for (let position = 1; position < menuSize && await moveUp.isEnabled(); position += 1) {
      await moveUp.click();
    }
    await page.getByLabel('Hide Sessions').click();
    // The menu entry comes first; Settings also lists its shortcut row.
    await openPanelModule(page, 'Capabilities');
    await page.waitForTimeout(500);
    const edited = await layoutEntries(page);
    const [key] = Object.keys(edited);
    assert.ok(key, 'layout was not saved');
    const saved = JSON.parse(edited[key]);
    assert.equal(saved.order[0].tab_id, 'capabilities');
    assert.deepEqual(saved.hidden.map((tab) => tab.tab_id), ['sessions']);
    assert.equal(await page.getByLabel('Open Sessions').count(), 0);
    step('layout_edited', { key, saved });

    // 4. An ordinary entry without a deep link restores the saved layout.
    // An explicit #/dashboard/overview must keep selecting Overview instead.
    await page.evaluate((path) => history.replaceState(null, '', path), PANEL_PATH);
    await openPanelModule(page, 'Capabilities');
    await page.waitForTimeout(500);
    const ordinary = await layoutEntries(page);
    assert.equal(JSON.parse(ordinary[key]).active.tab_id, 'capabilities');
    await page.reload();
    await page.getByLabel('Open Capabilities').waitFor({ timeout: 30000 });
    await page.waitForTimeout(500);
    const restored = await layoutEntries(page);
    assert.equal(restored[key], ordinary[key]);
    assert.equal(await page.getByLabel('Open Sessions').count(), 0);
    const tabOrder = await page.locator('[aria-label^="Open "]').evaluateAll(
      (nodes) => nodes.map((node) => node.getAttribute('aria-label')),
    );
    assert.equal(tabOrder[0], 'Open Capabilities');
    await page.screenshot({ path: shot('restored') });
    step('reload_restores_layout', { tabOrder });

    // 5. Without the cookie (as after expiry) the shell falls back to pairing.
    const previousLogSubject = logHelloFrames.at(-1)?.response.result?.subject;
    const requestsBeforePairing = logRequests.length;
    await context.clearCookies();
    if (fixture.gateway_logs) {
      // End the existing authenticated socket before revisiting the bookmark.
      await page.goto('about:blank');
      await page.setViewportSize({ width, height: width === 390 ? 844 : 720 });
      await page.goto(`${fixture.origin}${bookmark}`);
    } else {
      await page.reload();
    }
    await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
    await page.screenshot({ path: shot('cookie-cleared') });
    step('cookie_cleared_shows_pairing');
    if (fixture.gateway_logs) {
      assert.equal(logRequests.length, requestsBeforePairing);
      await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.log_member_ticket);
      await page.getByText('Pair with ticket').click();
      await page.getByText('Gateway logs require administrator permission.', { exact: true }).waitFor();
      assert.equal(logRequests.length, requestsBeforePairing + 1);
      assert.deepEqual(logFrames.at(-1).request.params, { lines: 100 });
      assert.equal(logFrames.at(-1).response.error.code, -32000);
      assert.equal(logFrames.at(-1).response.result, undefined);
      const memberSubject = logHelloFrames.at(-1).response.result.subject;
      assert.ok(previousLogSubject && memberSubject && previousLogSubject !== memberSubject);
      assert.equal(await page.getByText(LOG_INFO, { exact: true }).count(), 0);
      assert.equal(await page.getByText(LOG_WARNING, { exact: true }).count(), 0);
      await page.screenshot({ path: shot('gateway-logs-denied') });
      step('gateway_logs_member_denied', { width, changedSubject: true, code: -32000 });
    }
    if (fixture.memory_settings) {
      const beforeConfig = memorySettingsFrames.length;
      const beforeActivation = memoryCapabilityFrames.length;
      await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.memory_member_ticket);
      await page.getByText('Pair with ticket').click();
      await page.getByText('Gateway: healthy', { exact: true }).waitFor();
      await page.goto(`${fixture.origin}/v1/panel/#/settings/memory`);
      await page.getByText('Memory settings require administrator permission.', { exact: true }).waitFor();
      await page.getByRole('button', { name: 'Retry capability settings', exact: true }).waitFor();
      for (const [frames, before, method] of [
        [memorySettingsFrames, beforeConfig, 'memory_config.get'],
        [memoryCapabilityFrames, beforeActivation, 'capabilities.settings.list'],
      ]) {
        const reply = frames.slice(before).find(({ request }) => request.method === method)?.response;
        assert.equal(reply?.error?.code, -32000, method);
        assert.equal(reply?.result, undefined, method);
      }
      assert.equal(await page.getByRole('checkbox', { name: 'Memory and Nebula', exact: true }).count(), 0);
      const diagnostics = [
        ['memory.retrieve_with_trace', 'Run retrieval trace', { query: 'scoped memory fixture', limit: 10 }],
        ['dreaming.list_insights', 'Dream Insights', { limit: 20, agent_id: 'main' }],
        ['memory.list_corrections', 'Corrections', { limit: 25, include_distilled: true }],
      ].map(([method, action, request]) => ({ method, action, request, frames: recordRpcFrames(page, method) }));
      await page.reload();
      await page.getByRole('button', { name: 'Retrieval Debug', exact: true }).click();
      await page.getByRole('textbox', { name: 'Memory retrieval query', exact: true }).fill(diagnostics[0].request.query);
      for (const { method, action, request, frames } of diagnostics) {
        await page.getByRole('button', { name: action, exact: true }).click();
        for (let attempt = 0; attempt < 50 && !frames.length; attempt++) await page.waitForTimeout(100);
        assert.deepEqual(frames[0]?.request.params, request, method);
        assert.notEqual(frames[0]?.response.error?.code, -32601, method);
        assert.notEqual(frames[0]?.response.error?.code, -32000, method);
      }
      step('memory_settings_member_denied', { code: -32000, diagnosticsInvoked: 3 });
    }
    if (attachmentAddress) {
      const memberPage = await context.newPage();
      const helloFrames = recordRpcFrames(memberPage, 'system.hello');
      await memberPage.goto(`${fixture.origin}/v1/panel/`);
      if (!fixture.gateway_logs) {
        await memberPage.getByPlaceholder('Pairing ticket or device token').fill(fixture.download_member_ticket);
        await memberPage.getByText('Pair with ticket').click();
      }
      await memberPage.getByLabel('Dashboard navigation', { exact: true }).or(
        memberPage.getByRole('button', { name: 'Dashboard menu', exact: true }),
      ).waitFor();
      assert.ok(helloFrames.some(({ response }) => !!response.result?.subject));
      const status = await memberPage.evaluate(async (params) => {
        const response = await fetch('/v1/artifacts/download', {
          method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(params),
        });
        return [response.status, await response.text()];
      }, attachmentAddress);
      assert.deepEqual(status, [404, '']);
      await memberPage.close();
      step('chat_conversation_download_member_denied', { status: status[0] });
    }
    report.ok = true;
  } finally {
    if (fixture.gateway_logs) {
      report.gatewayLogs = {
        requests: logRequests.map(({ params }) => params),
        responses: logFrames.map(({ response }) => ({
          code: response.error?.code,
          file: response.result?.file ? path.basename(response.result.file) : null,
          lines: response.result?.logs?.length,
          includesInfo: response.result?.logs?.includes(LOG_INFO),
          includesWarning: response.result?.logs?.includes(LOG_WARNING),
        })),
      };
    }
    await browser.close();
    await fs.writeFile(path.join(fixture.out, 'web-report.json'), `${JSON.stringify(report, null, 2)}\n`);
  }
}

run(process.argv[2]).catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
