// Production TLS Chromium driver. No request routing, mocked RPCs or injected UI state.
const assert = require('node:assert/strict');
const detailField = /^Step · 7(?: \/ 8)?$/;
const fs = require('node:fs');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { chromium, expect } = require('@playwright/test');
const selectors = require('./diagnostics_selectors.cjs');
const fixture = JSON.parse(fs.readFileSync(0, 'utf8'));
const out = fixture.out;
const samples = [];
const receipts = [];
const rpcEvidence = [];
const interesting = method => /^(trace\.|subagent\.tree$|chat\.history$|sessions\.list$)/.test(method);
const decode = payload => {
  assert(Buffer.isBuffer(payload));
  assert.equal(payload.readUInt32BE(0), payload.length - 4);
  return JSON.parse(payload.subarray(4));
};

function observe(page, scope) {
  const calls = [];
  const pending = new Map();
  page.on('websocket', socket => {
    socket.on('framesent', ({ payload }) => {
      const call = decode(payload);
      if (!interesting(call.method)) return;
      const entry = { scope, method: call.method, params: call.params, sent_ms: performance.now() };
      calls.push(entry);
      pending.set(call.id, entry);
    });
    socket.on('framereceived', ({ payload }) => {
      const reply = decode(payload);
      const entry = pending.get(reply.id);
      if (!entry) return;
      pending.delete(reply.id);
      entry.elapsed_ms = performance.now() - entry.sent_ms;
      entry.response = reply;
      rpcEvidence.push(entry);
    });
  });
  return calls;
}

async function rpc(page, method, params = {}) {
  return page.evaluate(({ method, params }) => new Promise((resolve, reject) => {
    const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/v1/ws`, 'aleph.protocol.v1');
    socket.binaryType = 'arraybuffer';
    const timer = setTimeout(() => finish(new Error(`${method} timed out`)), 15000);
    function finish(error, value) {
      clearTimeout(timer);
      socket.close();
      error ? reject(error) : resolve(value);
    }
    function send(id, name, args) {
      const bytes = new TextEncoder().encode(JSON.stringify({ jsonrpc: '2.0', id, method: name, params: args }));
      const frame = new Uint8Array(bytes.length + 4);
      new DataView(frame.buffer).setUint32(0, bytes.length);
      frame.set(bytes, 4);
      socket.send(frame);
    }
    socket.onerror = () => finish(new Error('TLS RPC socket failed'));
    socket.onopen = () => send(1, 'system.hello', {
      protocol: { major: 1, minor: 0 },
      client: { name: 'diagnostics-qa', version: '1', platform: 'web', ui_runtime: 'nsh' }, features: [],
    });
    socket.onmessage = ({ data }) => {
      const reply = JSON.parse(new TextDecoder().decode(new Uint8Array(data).subarray(4)));
      if (reply.id === 1) {
        if (reply.error) return finish(new Error(JSON.stringify(reply.error)));
        send(2, method, params);
      } else if (reply.id === 2) finish(null, reply);
    };
  }), { method, params });
}

async function authenticate(context, ticket) {
  const page = await context.newPage();
  const target = new URL('/?panel=legacy#/chat', fixture.origin);
  target.searchParams.set('bt', ticket);
  const [exchange] = await Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === '/v1/session'
      && response.request().method() === 'POST'),
    page.goto(target.href).catch(error => { if (!String(error).includes('ERR_ABORTED')) throw error; }),
  ]);
  assert.equal(exchange.status(), 204);
  await page.waitForURL(`${fixture.origin}/v1/panel/#/chat`);
  return page;
}

async function seedTree(page, role) {
  const sent = await rpc(page, 'chat.send', { message: fixture.data.root_prompt, channel: 'gui:release-review' });
  assert(!sent.error, JSON.stringify(sent));
  const session = sent.result.session_key;
  let nodes;
  await expect.poll(async () => {
    const reply = await rpc(page, 'subagent.tree', { root_session: session });
    assert(!reply.error, JSON.stringify(reply));
    nodes = reply.result.nodes;
    return nodes.length === 2 && nodes.every(node => node.lifecycle === 'completed');
  }, { timeout: 120000, intervals: [250, 500, 1000] }).toBe(true);
  assert(nodes.some(node => node.task === fixture.data.child_task));
  assert(nodes.some(node => node.task === fixture.data.second_child_task));
  assert(nodes.every(node => !node.parent_id), 'fixture uses authorized sibling delegation');
  receipts.push({ role, session, nodes });
  return { session, run_id: sent.result.run_id, nodes };
}

async function snapshot(page, stem) {
  fs.writeFileSync(path.join(out, `${stem}.ax.yml`), await page.locator('body').ariaSnapshot());
  await page.screenshot({ path: path.join(out, `${stem}.png`), fullPage: true });
}

async function measure(context, variant, role, width, round) {
  let sel = selectors[variant];
  const scope = `${variant}-${role}-${width}-${round}`;
  const page = await context.newPage();
  await page.setViewportSize({ width, height: 820 });
  const calls = observe(page, scope);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  try {
    let start = performance.now();
    await page.goto(`${fixture.origin}/v1/panel/#/dashboard/trace`);
    await page.getByRole('textbox', { name: /^(Trace task ID|追踪任务 ID)$/ }).waitFor();
    sel = selectors.localize(variant, await page.getByRole('textbox', { name: '追踪任务 ID', exact: true }).count() > 0);
    const traceReady = performance.now() - start;
    await page.getByRole('textbox', { name: sel.traceInput, exact: true }).fill(fixture.data.task_id);
    start = performance.now();
    await page.getByRole('button', { name: sel.loadReplay, exact: true }).click();
    if (role === 'member') {
      await page.getByText(sel.traceDenied, { exact: true }).waitFor();
      const denied = calls.find(call => call.method === 'trace.get');
      assert.equal(denied?.response?.error?.code, -32000);
      assert(!JSON.stringify(denied.response).includes(fixture.data.latest_text));
      samples.push({ variant, role, width, round, surface: 'trace-denied', ready_ms: traceReady,
        first_content_ms: performance.now() - start, usable_detail_ms: null });
    } else {
      await page.getByText(fixture.data.latest_text, { exact: false }).first().waitFor();
      const first = performance.now() - start;
      let detailEndpoint = 'inline replay text rendered';
      if (sel.traceRow) {
        await page.getByRole('button', { name: sel.traceRow, exact: true }).click();
        const field = page.getByText(detailField);
        await field.waitFor();
        detailEndpoint = await field.textContent();
      }
      const detail = performance.now() - start;
      assert.equal(calls.filter(call => call.method === 'trace.get').length, 1);
      if (round === 0) await snapshot(page, `${scope}-trace-detail`);
      if (sel.back && width === 390) {
        await page.getByRole('button', { name: sel.back, exact: true }).click();
        await page.getByRole('button', { name: sel.traceRow, exact: true }).waitFor();
      }
      const replayRows = sel.traceRow
        ? page.getByRole('button', { name: /^Replay step \d+:/ })
        : page.getByText(/Reviewed release section|Release notes are ready for review\./);
      await expect(replayRows).toHaveCount(fixture.data.steps_per_task);
      samples.push({ variant, role, width, round, surface: 'trace', ready_ms: traceReady,
        first_content_ms: first, usable_detail_ms: detail,
        first_content_actions: 3, detail_actions: sel.traceRow ? 1 : 0,
        detail_endpoint: detailEndpoint, rows: await replayRows.count() });
    }
    if (sel.history && round === 0 && !fixture.skip_directory) {
      await page.getByRole('button', { name: sel.history, exact: true }).click();
      if (role === 'member') {
        await page.getByText(sel.directoryDenied, { exact: true }).waitFor();
        const denied = calls.find(call => call.method === 'trace.list');
        assert.equal(denied?.response?.error?.code, -32000);
        assert(!JSON.stringify(denied.response).includes(fixture.data.task_id));
        receipts.push({ scope, directory_denied: denied.response });
      } else {
        await page.getByRole('button', { name: sel.directoryRow(fixture.data.task_id) }).waitFor();
        const first = calls.find(call => call.method === 'trace.list');
        assert(first?.response?.result?.next_cursor);
        await page.getByRole('button', { name: sel.historyOlder, exact: true }).click();
        await expect.poll(() => calls.filter(call => call.method === 'trace.list' && call.response).length).toBe(2);
        const older = calls.filter(call => call.method === 'trace.list')[1];
        assert.deepEqual(older.params.before, first.response.result.next_cursor);
        const firstIDs = new Set(first.response.result.traces.map(row => row.task_id));
        assert(older.response.result.traces.every(row => !firstIDs.has(row.task_id)));
        const row = older.response.result.traces[0];
        await page.getByRole('button', { name: sel.directoryRow(row.task_id) }).click();
        await page.getByRole('button', { name: sel.directoryReplay, exact: true }).click();
        await page.getByText(fixture.data.latest_text, { exact: false }).first().waitFor();
        assert.equal(calls.filter(call => call.method === 'trace.get').at(-1).params.task_id, row.task_id);
        receipts.push({ scope, directory_first: first.response, directory_older: older.response,
          selected_task: row.task_id, replay_loaded: true });
      }
    }
    if (round === 0) await snapshot(page, `${scope}-trace`);
    if (!fixture.trace_only) {
      const before = calls.length;
      start = performance.now();
      await page.goto(`${fixture.origin}/v1/panel/#/dashboard/subagents`);
      await page.getByRole('button', { name: sel.subagent(fixture.data.child_task), exact: true }).first().waitFor();
      const first = performance.now() - start;
      const historyBefore = calls.filter(call => call.method === 'chat.history').length;
      await page.getByRole('button', { name: sel.subagent(fixture.data.child_task), exact: true }).first().click();
      if (sel.transcript) {
        await page.getByRole('button', { name: sel.transcript, exact: true }).click();
      }
      await page.getByText(sel.childTranscript, { exact: true }).waitFor();
      await page.getByText('assistant', { exact: true }).first().waitFor();
      await page.getByText(fixture.data.transcript_text, { exact: true }).first().waitFor();
      const detail = performance.now() - start;
      const histories = calls.filter(call => call.method === 'chat.history').slice(historyBefore);
      assert.equal(histories.length, 1);
      assert.equal(histories[0].params.limit, 50);
      assert(histories[0].response?.result?.messages.length > 0);
      if (variant === 'final') assert.equal(await page.getByText('Thinking…', { exact: true }).count(), 0);
      samples.push({ variant, role, width, round, surface: 'subagents', first_content_ms: first,
        usable_detail_ms: detail, first_content_actions: 1, detail_actions: sel.transcript ? 2 : 1,
        detail_endpoint: 'assistant transcript message rendered after history reply',
        rows: await page.getByRole('button', { name: /subagent details|子 Agent 详情/ }).count(),
        rpc_count: calls.length - before });
      if (round === 0) await snapshot(page, `${scope}-subagents`);
    }
    assert.deepEqual(errors, []);
    return calls.reduce((counts, call) => ({ ...counts, [call.method]: (counts[call.method] || 0) + 1 }), {});
  } catch (error) {
    await snapshot(page, `${scope}-failure`).catch(() => {});
    throw new Error(scope, { cause: error });
  } finally {
    await page.close();
  }
}

async function verifyClearLive(context) {
  fs.unlinkSync(fixture.asset_link);
  fs.symlinkSync(fixture.packages.final.path, fixture.asset_link);
  const page = await context.newPage();
  const scope = 'final-clear-live-history';
  const calls = observe(page, scope);
  const sel = selectors.final;
  try {
    await page.goto(`${fixture.origin}/v1/panel/#/dashboard/trace`);
    const clear = page.getByRole('button', { name: 'Clear live trace', exact: true });
    await clear.waitFor();
    const sent = await rpc(page, 'chat.send', { message: 'Show a short release note.', channel: 'gui:release-review-clear' });
    assert(!sent.error);
    await expect(clear).toBeEnabled({ timeout: 30000 });
    await page.getByRole('button', { name: sel.history, exact: true }).click();
    await page.getByRole('button', { name: sel.directoryRow(fixture.data.task_id) }).click();
    const replay = page.getByRole('button', { name: sel.directoryReplay, exact: true });
    await replay.waitFor();
    await clear.click();
    await replay.click();
    await page.getByText(fixture.data.latest_text, { exact: false }).first().waitFor();
    const loaded = calls.filter(call => call.method === 'trace.get').at(-1);
    assert.equal(loaded.params.task_id, fixture.data.task_id);
    assert.equal(loaded.response.result.traces.length, fixture.data.steps_per_task);
    receipts.push({ scope, directory_task_survives_clear_live: fixture.data.task_id });
    await snapshot(page, scope);
  } finally {
    await page.close();
  }
}

function distributions() {
  const groups = {};
  for (const sample of samples) {
    const key = `${sample.variant}/${sample.role}/${sample.width}/${sample.surface}`;
    (groups[key] ||= []).push(sample);
  }
  const quantile = (values, q) => {
    const index = (values.length - 1) * q;
    return q === 0.5 ? (values[Math.floor(index)] + values[Math.ceil(index)]) / 2
      : values[Math.ceil(index)];
  };
  return Object.entries(groups).map(([key, rows]) => ({ key, n: rows.length,
    ...Object.fromEntries(['ready_ms', 'first_content_ms', 'usable_detail_ms'].map(field => {
      const values = rows.map(row => row[field]).filter(Number.isFinite).sort((a, b) => a - b);
      return [field, values.length ? { min: values[0], median: quantile(values, 0.5), p95: quantile(values, 0.95), max: values.at(-1) } : null];
    })),
  }));
}

(async () => {
  const browser = await chromium.launch({ headless: true, executablePath: process.env.ALEPH_QA_CHROMIUM,
    args: [`--ignore-certificate-errors-spki-list=${fixture.spki}`] });
  const contexts = {};
  try {
    const seeded = {};
    for (const role of ['operator', 'member']) {
      const context = await browser.newContext({ viewport: { width: 1100, height: 820 } });
      contexts[role] = context;
      const page = await authenticate(context, fixture.tickets[role]);
      if (!fixture.trace_only) seeded[role] = await seedTree(page, role);
      for (const method of (fixture.skip_directory ? ['trace.get'] : ['trace.list', 'trace.get'])) {
        const reply = await rpc(page, method, method === 'trace.list' ? { limit: 20 } : { task_id: fixture.data.task_id });
        if (role === 'member') {
          if (method === 'trace.list' && reply.error?.code === -32601) {
            assert(!fixture.packages.final, 'only the baseline Core may lack the Web directory mount');
          } else assert.equal(reply.error?.code, -32000);
          assert(!JSON.stringify(reply).match(/prompt_preview|traces|Release notes|release-review-/));
        } else if (method === 'trace.list') {
          if (reply.error) {
            assert(!fixture.packages.final, 'the shared final Core must mount trace.list');
            assert.equal(reply.error.code, -32601, 'only the baseline directory mount may be absent');
          } else {
            assert(reply.result.traces.length > 0);
            const cursor = reply.result.next_cursor;
            assert(cursor, 'populated fixture must produce an older page');
            const older = await rpc(page, 'trace.list', { limit: 20, before: cursor });
            assert(!older.error, JSON.stringify(older));
            assert(older.result.traces.length > 0);
            const firstIDs = new Set(reply.result.traces.map(row => row.task_id));
            assert(older.result.traces.every(row => !firstIDs.has(row.task_id)), 'cursor pages overlap');
            receipts.push({ role, method, cursor, older });
          }
        } else assert.equal(reply.result?.traces?.length, fixture.data.steps_per_task);
        receipts.push({ role, method, reply });
      }
      await page.close();
    }
    for (let round = 0; round < fixture.samples; round++) {
      const variants = Object.keys(fixture.packages);
      if (round % 2) variants.reverse();
      for (const variant of variants) {
        fs.unlinkSync(fixture.asset_link);
        fs.symlinkSync(fixture.packages[variant].path, fixture.asset_link);
        for (const width of fixture.widths) for (const role of ['operator', 'member']) {
          const counts = await measure(contexts[role], variant, role, width, round);
          receipts.push({ variant, role, width, round, rpc_counts: counts });
        }
      }
    }
    if (fixture.audit_scoped_reads) {
      if (fixture.packages.final) await verifyClearLive(contexts.operator);
      const member = seeded.member;
      assert(member?.run_id, 'audit smoke requires the real member run');
      const page = await contexts.operator.newPage();
      await page.goto(`${fixture.origin}/v1/panel/`);
      await expect.poll(async () => {
        const replay = await rpc(page, 'trace.get', { task_id: member.run_id });
        assert(!replay.error && replay.result.traces.length > 0);
        assert.equal(replay.result.task.session_id, member.session);
        return replay.result.task.status.toLowerCase();
      }, { timeout: 30000, intervals: [250, 500] }).toBe('completed');
      let cursor;
      let found = false;
      for (let count = 0; count < 200 && !found; count++) {
        const reply = await rpc(page, 'trace.list', { limit: 1, ...(cursor ? { before: cursor } : {}) });
        assert(!reply.error, 'operator must read the real member directory');
        found = reply.result.traces.some(row => row.task_id === member.run_id && row.status === 'completed');
        cursor = reply.result.next_cursor;
        if (!cursor) break;
      }
      assert(found, 'directory must enumerate the actual completed member run');
      fs.writeFileSync(path.join(out, 'audit-reads.json'), JSON.stringify({
        actor: 'u-owner', run_id: member.run_id, session_id: member.session,
        methods: ['trace.list', 'trace.get'],
      }, null, 2));
      await page.close();
    }
    fs.writeFileSync(path.join(out, 'summary.json'), JSON.stringify({ protocol: 'same Core process; alternating AB/BA; fresh page in authenticated per-role context; no warm-up discarded',
      directory_checks_skipped: !!fixture.skip_directory,
      browser: browser.version(), packages: fixture.packages, data: fixture.data, distributions: distributions() }, null, 2));
    console.log(`PASS ${samples.length} diagnostics measurements`);
  } finally {
    fs.writeFileSync(path.join(out, 'samples.json'), JSON.stringify(samples, null, 2));
    fs.writeFileSync(path.join(out, 'receipts.json'), JSON.stringify(receipts, null, 2));
    fs.writeFileSync(path.join(out, 'rpc.json'), JSON.stringify(rpcEvidence, null, 2));
    for (const context of Object.values(contexts)) await context.close();
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
