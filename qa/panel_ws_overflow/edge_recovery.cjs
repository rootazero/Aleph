/* Windows Edge recovery scenarios adapted from the original Task 4 active regression. */
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const {listen} = require('./tcp_tap.cjs');
const {chromium} = require(path.join(process.env.QA_NODE_MODULES, 'playwright-core'));
const WebSocket = require(path.join(process.env.QA_NODE_MODULES, 'ws'));
const origin = process.env.QA_ORIGIN;
const out = process.env.QA_OUT;
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const frames = [];
const proof = [];
const clients = [];
let socketNo = 0;
let overflowSocket;
let heldWarning;
let upstreamClose;
let forwardedWarning;
let browserWarning;
let overflowReason;
let tapError;
const disconnects = new Map();
let delayStreamAck = false;
let heldConnect;
let forwardStreamAck;
let delayHistory = false;
let forwardHistory;
const interrupted = /The previous run was interrupted|上一轮运行被中断/u;
const base = ['alerts.**', 'approval.**', 'config.**', 'stream.running_set_changed'];
const sample = object => JSON.stringify(object, (key, value) => {
  if (typeof value !== 'string') return value;
  if (/token|ticket|credential/i.test(key)) return '[redacted]';
  return value.replace(/aleph-bt-[0-9a-f-]{36}/gi, '[redacted]');
});
const add = (socket, direction, frame) => {
  const row = {index: frames.length, ms: Date.now(), socket, direction, frame: JSON.parse(sample(frame))};
  frames.push(row);
  return row;
};
const isWarning = frame => frame.method === 'event' && frame.params?.topic === 'connection.warning';
const decode = message => JSON.parse(typeof message === 'string' ? message : Buffer.from(message).toString());
const until = async (predicate, description, timeout = 20000) => {
  const end = Date.now() + timeout;
  let match;
  while (Date.now() < end) {
    if (tapError) throw tapError;
    match = await predicate();
    if (match) return match;
    await delay(35);
  }
  throw new Error(`Timed out: ${description}`);
};
const last = (socket, direction, method, predicate = () => true) => frames.findLast(e =>
  e.socket === socket && e.direction === direction && e.frame.method === method && predicate(e.frame));
const reply = e => e && frames.find(row => row.socket === e.socket && row.direction === 'in' && row.frame.id === e.frame.id);
const history = (socket, key) => last(socket, 'out', 'chat.history', frame => frame.params.session_key === key);
const running = socket => last(socket, 'out', 'gateway.metrics.run_concurrency');
const connect = socket => last(socket, 'out', 'connect');
const subscriptions = socket => frames.filter(row => row.socket === socket && row.direction === 'out' && row.frame.method === 'events.subscribe');
const ack = (socket, topic) => subscriptions(socket).find(request => {
  if (!request.frame.params.topics.includes(topic)) return false;
  const except = request.frame.params.except ?? [];
  return reply(request)?.frame.result?.entries?.some(entry =>
    entry.topic === topic && JSON.stringify(entry.except ?? []) === JSON.stringify(except));
});

async function coreClient(ticket) {
  let index = 0;
  const pending = new Map();
  const socket = new WebSocket(origin.replace('http:', 'ws:') + '/ws');
  clients.push(socket);
  socket.on('message', message => {
    const response = decode(message);
    const resolve = pending.get(response.id);
    if (resolve) {
      pending.delete(response.id);
      resolve(response);
    }
  });
  await new Promise((resolve, reject) => { socket.once('open', resolve); socket.once('error', reject); });
  const rpc = async (method, params = {}) => {
    const id = `core-${++index}`;
    const response = new Promise(resolve => pending.set(id, resolve));
    socket.send(JSON.stringify({jsonrpc: '2.0', id, method, params}));
    const payload = await Promise.race([response, delay(5000).then(() => null)]);
    assert(payload, `Core timed out ${method}`);
    assert(!payload.error, `${method} ${JSON.stringify(payload.error)}`);
    return payload.result;
  };
  socket.on('error', () => {});
  const result = await rpc('connect', {device_id: 'task4-core-comparison', device_name: 'Task 4 Core comparison', bootstrap_ticket: ticket});
  assert.equal(result.authorized, true);
  return {rpc, close: async () => {
    const closed = new Promise(resolve => socket.once('close', () => resolve(true)));
    socket.close();
    assert(await Promise.race([closed, delay(5000).then(() => false)]), 'Core comparison socket did not close');
  }};
}

function observeUpgrade(disconnect) {
  const id = ++socketNo;
  disconnects.set(id, disconnect);
  add(id, 'upstream-upgrade', {path: '/ws'});
  const requests = new Map();
  return (direction, opcode, payload, raw, send) => {
    if (opcode === 8) {
      const close = add(id, direction === 'in' ? 'upstream-close' : 'browser-close-sent', {
        code: payload.length >= 2 ? payload.readUInt16BE(0) : null,
        reason: payload.length >= 2 ? payload.subarray(2).toString() : '',
      });
      if (id === overflowSocket && direction === 'in') {
        assert(heldWarning, 'Gateway must send overflow warning before closing');
        assert.equal(close.frame.code, 1008);
        assert.equal(close.frame.reason, 'slow consumer');
        upstreamClose = close;
        // Preserve the frame bytes and order while preventing the Panel's
        // reaction to the warning from racing the Gateway's upstream close.
        forwardedWarning = add(id, 'browser-warning-forwarded', heldWarning.frame);
        add(id, 'browser-close-forwarded', close.frame);
        send(Buffer.concat([heldWarning.raw, raw]));
        return;
      }
    }
    if (opcode !== 1) {
      send(raw);
      return;
    }
    const frame = decode(payload);
    const forward = () => { add(id, direction, frame); send(raw); };
    if (direction === 'out') {
      requests.set(frame.id, frame);
      if (overflowSocket && id > overflowSocket && frame.method === 'connect' && !heldConnect?.released) {
        assert(!heldConnect, 'extra Panel connect before durable Core history');
        const observed = add(id, 'held-out', frame);
        heldConnect = {observed, forward, released: false};
        return;
      }
    } else {
      const request = requests.get(frame.id);
      if (id === overflowSocket && isWarning(frame)) {
        assert(!heldWarning, 'one overflow warning expected');
        heldWarning = {...add(id, 'upstream-warning', frame), raw};
        return;
      }
      if (delayStreamAck && request?.method === 'events.subscribe' && request.params.topics.includes('stream.*')) {
        delayStreamAck = false;
        add(id, 'held-in', frame);
        forwardStreamAck = forward;
        return;
      }
      if (delayHistory && request?.method === 'chat.history') {
        delayHistory = false;
        add(id, 'held-in', frame);
        forwardHistory = forward;
        return;
      }
    }
    forward();
  };
}

async function main() {
  const tap = await listen(Number(new URL(origin).port), observeUpgrade, error => { tapError ??= error; });
  const browserOrigin = `http://127.0.0.1:${tap.port}`;
  let ctx;
  let page;
  try {
    console.log(`Launching isolated Edge via TCP tap ${browserOrigin}`);
    const edgeEnv = {...process.env};
    delete edgeEnv.QA_PANEL_TICKET;
    delete edgeEnv.QA_CORE_TICKET;
    delete edgeEnv.QA_CORE_AFTER_TICKET;
    ctx = await chromium.launchPersistentContext(path.join(process.env.QA_CONTROL, 'edge-profile'), {
      channel: 'msedge', args: ['--disable-extensions', '--disable-crash-reporter', '--no-proxy-server'], env: edgeEnv,
      viewport: {width: 1280, height: 900}, locale: 'en-US',
    });
    page = ctx.pages()[0];
    const cdp = await ctx.newCDPSession(page);
    const {product: browserVersion} = await cdp.send('Browser.getVersion');
    proof.push({type: 'browser-version', value: browserVersion, browserOrigin, gatewayOrigin: origin});
    console.log(`Edge ready: ${browserVersion}`);
    let browserSocketNo = 0;
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/ws') return;
      const id = ++browserSocketNo;
      add(id, 'browser-websocket', {url: socket.url()});
      socket.on('framereceived', ({payload}) => {
        const frame = decode(payload);
        if (isWarning(frame)) browserWarning = add(id, 'browser-warning-received', frame);
      });
      socket.on('close', () => add(id, 'browser-websocket-closed', {}));
    });
    page.on('console', message => {
      if (message.text().includes('reason=events_overflow')) {
        overflowReason = add(overflowSocket, 'panel-processed-warning', {message: message.text()});
      }
    });
    page.on('pageerror', error => proof.push({type: 'pageerror', message: String(error)}));
    page.on('response', response => {
      if (/aleph_panel(_bg\.wasm|\.js)$/.test(response.url())) {
        proof.push({type: 'browser-asset', url: response.url(), status: response.status(),
          encoding: response.headers()['content-encoding'] ?? 'identity'});
      }
    });
    const snapshot = () => page.locator('.chat-scroll-fade').first().textContent();
    const stop = page.locator('.aleph-composer :is(button[title="Stop"], button[title="停止"]):visible').first();
    const sent = async (tag, text = `TASK4_${tag}`, attachment = null) => {
      await fs.writeFile(path.join(out, 'primary-tag'), tag);
      const composer = page.locator('.aleph-composer textarea:visible').first();
      await composer.fill(text);
      if (attachment) {
        await page.locator('.aleph-composer input[type=file]').setInputFiles({name: attachment, mimeType: 'text/plain', buffer: Buffer.from('Isolated Task 4 QA attachment.')});
        await until(() => page.getByText(attachment, {exact: true}).count(), 'attachment staged');
      }
      const frameFloor = frames.length;
      await composer.press('Enter');
      const request = await until(() => {
        const candidate = last(socketNo, 'out', 'chat.send', e => e.params.message === text);
        return candidate?.index >= frameFloor && candidate;
      }, `chat.send ${tag}`);
      if (attachment) assert(request.frame.params.attachments.some(file => file.name === attachment));
      const result = (await until(() => reply(request), `send reply ${tag}`)).frame.result;
      assert(result?.session_key && result?.run_id, JSON.stringify(result));
      return result;
    };
    function requireOrder(socket, historyRpc) {
      const authorization = reply(connect(socket));
      const metricsRpc = running(socket);
      assert.equal(authorization?.frame.result?.authorized, true);
      const acknowledgments = base.map(topic => {
        const request = ack(socket, topic);
        assert(request, `missing ACK for ${topic}`);
        const response = reply(request);
        assert(authorization.index < request.index && response.index < metricsRpc.index, `${topic} order`);
        return {topic, request: request.index, ack: response.index};
      });
      const streamRequest = ack(socket, 'stream.*');
      assert(streamRequest, 'missing component stream ACK');
      const streamAck = reply(streamRequest);
      const result = reply(metricsRpc);
      assert(authorization.index < streamRequest.index && streamRequest.index < streamAck.index);
      assert(result.index < historyRpc.index && streamAck.index < historyRpc.index);
      assert(Number.isSafeInteger(result.frame.result.running_seq), 'the current Gateway must return a versioned running set');
      return {authorization: authorization.index, acknowledgments, streamAck: streamAck.index,
        streamExcept: streamRequest.frame.params.except ?? [], metricsRequest: metricsRpc.index, metricsReply: result.index,
        runningSet: result.frame.result.running_sessions, runningSequence: result.frame.result.running_seq,
        historyRequest: historyRpc.index, historyReply: reply(historyRpc)?.index};
    }
    const panel = await page.goto(browserOrigin + '/?bt=' + encodeURIComponent(process.env.QA_PANEL_TICKET), {waitUntil: 'commit'});
    assert.equal(panel.status(), 200);
    console.log('Embedded Panel navigation committed');
    await until(() => reply(connect(socketNo))?.frame.result?.authorized, 'browser /ws connect');
    await page.locator('.aleph-composer textarea:visible').first().waitFor({timeout: 20000});
    for (const asset of ['aleph_panel.js', 'aleph_panel_bg.wasm']) {
      assert(proof.some(event => event.type === 'browser-asset' && event.url.endsWith(`/${asset}`) && event.status === 200), `Edge loaded ${asset}`);
    }
    const wasmHash = await page.evaluate(async () => {
      const response = await fetch('/aleph_panel_bg.wasm');
      if (!response.ok) throw new Error(`WASM proof HTTP ${response.status}`);
      const digest = await crypto.subtle.digest('SHA-256', await response.arrayBuffer());
      return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('');
    });
    assert.equal(wasmHash, process.env.QA_WASM_SHA256);
    proof.push({type: 'browser-wasm-sha256', value: wasmHash});
    const comparison = await coreClient(process.env.QA_CORE_TICKET);
    const {rpc} = comparison;
    const seed = await sent('SEED', 'TASK4_RUNNING');
    await until(async () => (await snapshot()).includes('TASK4_SEED_SUFFIX'), 'seed rendered');
    await stop.waitFor({state: 'hidden', timeout: 5000});
    await until(async () => !(await rpc('gateway.metrics.run_concurrency')).running_sessions.includes(seed.session_key), 'Core settled seed');
    const attachment = 'task4-current-attachment.txt';
    const active = await sent('RUNNING', 'TASK4_RUNNING', attachment);
    assert.equal(active.session_key, seed.session_key);
    const key = active.session_key;
    await until(async () => (await snapshot()).includes('TASK4_RUNNING_PREFIX'), 'live prefix rendered before close');
    await until(async () => (await rpc('gateway.metrics.run_concurrency')).running_sessions.includes(key), 'Core active');
    const beforeClose = socketNo;
    delayStreamAck = true;
    delayHistory = true;
    add(beforeClose, 'fault', {method: 'transport.close', params: {reason: 'no warning fixture'}});
    // The ordinary disconnect intentionally carries no application diagnostic.
    disconnects.get(beforeClose)();
    const activeEpoch = await until(() => socketNo > beforeClose && socketNo, 'reconnect after no-warning close');
    await until(() => reply(running(activeEpoch)) && forwardStreamAck, 'global running metrics while component ACK held');
    await delay(200);
    assert.equal(history(activeEpoch, key), undefined, 'selected history must wait for component stream ACK');
    forwardStreamAck();
    forwardStreamAck = undefined;
    const activeHistory = await until(() => forwardHistory && history(activeEpoch, key), 'held active history reply');
    const withheld = frames.find(entry => entry.socket === activeEpoch && entry.direction === 'held-in' && entry.frame.id === activeHistory.frame.id);
    assert(withheld, 'only the real Gateway history reply is held');
    assert.equal(withheld.frame.result.active_run, active.run_id);
    assert.equal(withheld.frame.result.session.last_run.run_id, active.run_id);
    assert.equal(withheld.frame.result.session.last_run.disposition, 'interrupted');
    await fs.writeFile(path.join(out, 'RUNNING.during-history.release'), '');
    const racingFrame = await until(() => last(activeEpoch, 'in', 'stream.response_chunk', event => event.params.run_id === active.run_id && JSON.stringify(event).includes('TASK4_RUNNING_DURING_HISTORY')), 'real current-run chunk with reply held');
    await until(async () => (await snapshot()).includes('TASK4_RUNNING_DURING_HISTORY'), 'current-run chunk reached Panel before the held response');
    assert.equal(reply(activeHistory), undefined);
    const seenBeforeHistory = await snapshot();
    forwardHistory();
    forwardHistory = undefined;
    assert(withheld.index < racingFrame.index && racingFrame.index < reply(activeHistory).index);
    const activeOrder = requireOrder(activeEpoch, activeHistory);
    assert(activeOrder.metricsReply < activeOrder.streamAck, 'global reconciliation awaited optional subscribe');
    assert.equal(reply(activeHistory).frame.result.active_run, active.run_id);
    assert(activeOrder.runningSet.includes(key));
    const activeApplied = await page.waitForFunction(({key}) => {
      const current = window.__alephPanelQaHistoryApplied;
      return current?.session_key === key && current.connection_epoch > 1 && current;
    }, {key});
    const {connection_epoch: activeAppliedEpoch} = await activeApplied.jsonValue();
    const coreActive = await rpc('chat.history', {session_key: key});
    const activeDom = await snapshot();
    assert.equal(coreActive.active_run, active.run_id);
    const sameText = coreActive.messages.filter(row => row.role === 'user' && row.content === 'TASK4_RUNNING');
    assert.equal(sameText.length, 2);
    assert.equal(sameText[0].run_id, undefined);
    assert.equal(sameText[1].run_id, active.run_id);
    assert.equal(activeDom.split(attachment).length - 1, 1);
    const userBubbles = page.locator('.chat-scroll-fade').first().locator('.whitespace-pre-wrap.break-words.text-sm.leading-relaxed').filter({hasText: /^TASK4_RUNNING$/});
    assert.equal(await userBubbles.count(), 2);
    assert.equal(await userBubbles.nth(0).locator('..').locator('.attachment-chip').count(), 0);
    assert.equal(await userBubbles.nth(1).locator('..').locator('.attachment-chip').textContent(), attachment);
    assert(activeDom.includes('TASK4_SEED_SUFFIX') && activeDom.includes('TASK4_RUNNING_PREFIX TASK4_RUNNING_DURING_HISTORY'));
    assert(!interrupted.test(activeDom), activeDom);
    await stop.waitFor({state: 'visible', timeout: 5000});
    assert.deepEqual(reply(activeHistory).frame.result.messages.map(x => [x.role, x.content]), coreActive.messages.map(x => [x.role, x.content]));
    for (const message of coreActive.messages) assert(activeDom.includes(message.content.trim()), `DOM missing ${message.content}`);
    await page.screenshot({path: path.join(out, 'running-recovered.png')});
    await fs.writeFile(path.join(out, 'RUNNING.release'), '');
    const suffixFrame = await until(() => last(activeEpoch, 'in', 'stream.response_chunk', event => event.params.run_id === active.run_id && JSON.stringify(event).includes('TASK4_RUNNING_SUFFIX')), 'resumed live chunk');
    const suffixDom = await until(async () => {
      const text = await snapshot();
      return text.includes('TASK4_RUNNING_PREFIX TASK4_RUNNING_DURING_HISTORY TASK4_RUNNING_SUFFIX') && text;
    }, 'uninterrupted live suffix rendered');
    assert(!interrupted.test(suffixDom), suffixDom);
    const warnings = frames.filter(e => e.socket === beforeClose && /connection.warning/.test(sample(e.frame)));
    assert.deepEqual(warnings, [], 'ordinary disconnect carried no overflow warning');
    proof.push({type: 'ordinary-no-warning-running', socket: activeEpoch, key, run: active.run_id, ...activeOrder,
      coreHistory: coreActive.messages.map(x => [x.role, x.content, x.run_id ?? null]), attachment, seenBeforeHistory, activeDom, suffixDom,
      heldHistoryWireIndex: withheld.index, racingChunkWireIndex: racingFrame.index, suffixWireIndex: suffixFrame.index,
      stopVisible: true, warnings });
    await until(async () => !(await rpc('gateway.metrics.run_concurrency')).running_sessions.includes(key), 'Core settled running case');

    const finished = await sent('FINISHED');
    assert.equal(finished.session_key, key);
    await until(async () => (await snapshot()).includes('TASK4_FINISHED_PREFIX'), 'finished prefix rendered before warning');
    await until(() => fs.stat(path.join(out, 'FINISHED.ready')).catch(() => false), 'provider holding terminal suffix');
    assert.equal(reply(connect(activeEpoch)).frame.result.authorized, true);
    assert(ack(activeEpoch, 'stream.*'));
    assert((await rpc('gateway.metrics.run_concurrency')).running_sessions.includes(key));
    await comparison.close();
    overflowSocket = activeEpoch;
    await fs.writeFile(path.join(process.env.QA_CONTROL, 'overflow.trigger'), '', {flag: 'wx'});
    await until(() => upstreamClose && browserWarning && overflowReason, 'Gateway 1008 and Panel consuming the overflow warning');
    assert.equal(browserWarning.socket, overflowSocket);
    assert.deepEqual(browserWarning.frame, heldWarning.frame);
    const diagnostic = heldWarning.frame.params.data;
    assert.equal(diagnostic.reason, 'events_overflow');
    assert.equal(diagnostic.advice, 'reconnect');
    assert(Number.isSafeInteger(diagnostic.dropped) && diagnostic.dropped > 0);
    assert(Number.isSafeInteger(diagnostic.total_overflow) && diagnostic.total_overflow >= diagnostic.dropped);
    const oldSocketClosed = await until(() => frames.find(row =>
      row.socket === overflowSocket && row.direction === 'browser-websocket-closed'), 'old Edge socket closed');
    assert(heldWarning.index < upstreamClose.index && upstreamClose.index < forwardedWarning.index);
    assert(forwardedWarning.index < browserWarning.index && browserWarning.index < oldSocketClosed.index);
    assert(!frames.some(row => row.socket === overflowSocket && row.direction === 'browser-close-sent'
      && row.index < upstreamClose.index), 'Edge initiated the close before the Gateway');
    const reconnect = await until(() => heldConnect, 'new real /ws upgrade after overflow');
    const finishedEpoch = reconnect.observed.socket;
    const newUpgrade = frames.find(row => row.socket === finishedEpoch && row.direction === 'upstream-upgrade');
    const newBrowserSocket = frames.find(row => row.socket === finishedEpoch && row.direction === 'browser-websocket');
    assert(newBrowserSocket && upstreamClose.index < newUpgrade.index && upstreamClose.index < newBrowserSocket.index);
    const suffixRelease = add(overflowSocket, 'provider-release', {tag: 'FINISHED'});
    await fs.writeFile(path.join(out, 'FINISHED.release'), '');
    const nextComparison = await coreClient(process.env.QA_CORE_AFTER_TICKET);
    const coreFinished = await until(async () => {
      const current = await nextComparison.rpc('chat.history', {session_key: key});
      return current.active_run == null && current.messages.some(m => m.role === 'assistant' && m.content.includes('TASK4_FINISHED_SUFFIX')) && current;
    }, 'Core turn finished before next Panel connect');
    const coreIdle = await nextComparison.rpc('gateway.metrics.run_concurrency');
    assert(!coreIdle.running_sessions.includes(key));
    const durable = add(finishedEpoch, 'core-durable', {key, run: finished.run_id});
    reconnect.released = true;
    reconnect.forward();
    const finishedHistory = await until(() => { const request = history(finishedEpoch, key); return reply(request) && request; }, 'finished history response');
    const finishedOrder = requireOrder(finishedEpoch, finishedHistory);
    assert(!finishedOrder.runningSet.includes(key));
    assert.equal(reply(finishedHistory).frame.result.active_run, null);
    await page.waitForFunction(({key, activeAppliedEpoch}) => {
      const applied = window.__alephPanelQaHistoryApplied;
      return applied?.session_key === key && applied.connection_epoch > activeAppliedEpoch;
    }, {key, activeAppliedEpoch});
    await until(async () => (await snapshot()).includes('TASK4_FINISHED_SUFFIX'), 'finished transcript recovered in DOM');
    const finishedDom = await snapshot();
    assert(!interrupted.test(finishedDom), finishedDom);
    await stop.waitFor({state: 'hidden', timeout: 5000});
    const durableRows = coreFinished.messages.map(x => [x.role, x.content]);
    assert.deepEqual(reply(finishedHistory).frame.result.messages.map(x => [x.role, x.content]), durableRows);
    const content = page.locator('.chat-scroll-fade').first().locator([
      '.whitespace-pre-wrap.break-words.text-sm.leading-relaxed', '.markdown-body.text-sm.leading-relaxed',
    ].join(', '));
    const domRows = await content.evaluateAll(elements => elements.map(element => [
      element.classList.contains('markdown-body') ? 'assistant' : 'user', element.textContent.trim(),
    ]));
    assert.deepEqual(domRows, durableRows.map(([role, text]) => [role, text.trim()]));
    await page.screenshot({path: path.join(out, 'finished-recovered.png')});
    const rendered = add(finishedEpoch, 'dom-recovered', {key});
    assert(suffixRelease.index < durable.index && durable.index < finishedOrder.authorization);
    assert(finishedOrder.authorization < finishedOrder.historyRequest && finishedOrder.historyReply < rendered.index);
    assert(!frames.some(row => row.socket === overflowSocket && row.direction === 'in'
      && sample(row.frame).includes('TASK4_FINISHED_SUFFIX')), 'closed socket saw the durable suffix');
    assert(!proof.some(event => event.type === 'pageerror'), 'Edge recorded page errors');
    proof.push({type: 'gateway-overflow-finished', socket: finishedEpoch, closedSocket: overflowSocket,
      key, run: finished.run_id, ...finishedOrder, diagnostic, upstreamWarning: heldWarning.index,
      upstreamClose: upstreamClose.index, browserWarningForwarded: forwardedWarning.index,
      browserWarningReceived: browserWarning.index, panelProcessedWarning: overflowReason.index,
      browserSocketClosed: oldSocketClosed.index, newUpgrade: newUpgrade.index, newBrowserSocket: newBrowserSocket.index,
      suffixRelease: suffixRelease.index, coreDurable: durable.index, domRecovered: rendered.index, suffixSeenOnOldSocket: false,
      coreHistory: durableRows, domRows, finishedDom, stopVisible: false, coreIdle});
    console.log('PASS Edge: ordinary active recovery, real Gateway warning and 1008, scoped ACKs, durable Core/DOM recovery');
  } catch (error) {
    await page?.screenshot({path: path.join(out, 'failure.png')}).catch(() => {});
    throw error;
  } finally {
    await fs.writeFile(path.join(out, 'edge-proof.json'), sample(proof));
    await fs.writeFile(path.join(out, 'frames.jsonl'), frames.map(sample).join('\n') + '\n');
    for (const client of clients) client.terminate();
    await ctx?.close();
    await tap.close();
  }
}
main().catch(error => { console.error(sample(String(error.stack ?? error))); process.exitCode = 1; });
