import assert from 'node:assert/strict';
import test from 'node:test';
import { measureActivity } from './activity.mjs';

const unavailable = { code: -32099, message: 'Collaboration source or dependency unavailable' };

function run(overrides, mode = 'teams-off') {
  const socket = {
    readyState: WebSocket.OPEN,
    send(data) {
      const { id, method } = JSON.parse(data);
      const reply = body => this.onmessage({ data: JSON.stringify({ id, ...body }) });
      const close = () => {
        this.readyState = WebSocket.CLOSED;
        this.onclose({ code: 1006 });
      };
      if (overrides[method]) return overrides[method](reply, close);
      if (method === 'connect') return reply({ result: { authorized: true } });
      if (method === 'teams.list') return reply({ error: unavailable });
      reply({ result: method.endsWith('.pending') ? { pending: [] } : { runs: [] } });
    },
  };
  return measureActivity(socket, 'session', 'expected', 1, mode, 15);
}

test('Teams disabled still reads all four personal snapshots', async () => {
  const samples = await run({});
  assert.deepEqual(samples[0].methods, ['teams.list', 'workflow.pending', 'workflow.list_runs', 'swarm.pending', 'swarm.list_runs']);
});

test('Teams disabled rejects unrelated errors and failed personal reads', async () => {
  await assert.rejects(run({ 'teams.list': reply => reply({ error: { ...unavailable, message: 'unexpected' } }) }), /teams.list/);
  await assert.rejects(run({ 'teams.list': reply => reply({ error: { ...unavailable, code: -32601 } }) }), /teams.list/);
  await assert.rejects(run({ 'workflow.pending': reply => reply({ error: unavailable }) }), /workflow.pending/);
  await assert.rejects(run({ 'swarm.list_runs': reply => reply({ result: { runs: [{}] } }) }), /swarm.list_runs/);
});

test('Swarm disabled requires both Swarm failures even when Workflow is visible', async () => {
  await assert.rejects(run({
    'teams.list': reply => reply({ result: { teams: [{ id: 'team' }] } }),
    'workflow.pending': reply => reply({ result: { pending: [], includes_teams: true } }),
    'workflow.list_runs': reply => reply({ result: { includes_teams: true, runs: [
      { kind: 'workflow', team_id: 'team', session: 'session', run_id: 'expected' },
    ] } }),
    'swarm.pending': reply => reply({ error: unavailable }),
  }, 'swarm-off'), /swarm.list_runs/);
});

test('closed socket fails before sending', async () => {
  await assert.rejects(run({ connect(reply, close) { reply({ result: { authorized: true } }); close(); } }), /teams.list.*closed/i);
});

test('close while waiting reports the pending method', async () => {
  await assert.rejects(run({ 'teams.list': (_, close) => close() }), /teams.list.*1006/);
});

test('silent RPC times out even when Panel would return an empty snapshot', { timeout: 1000 }, async t => {
  const start = t.mock.method(globalThis, 'setTimeout');
  const clear = t.mock.method(globalThis, 'clearTimeout');
  let lateReply;
  await assert.rejects(run({ 'workflow.pending'(reply) { lateReply = reply; } }), /workflow.pending.*timed out/);
  lateReply({ result: { pending: [] } });
  assert.equal(clear.mock.callCount(), start.mock.callCount());
  const cleared = new Set(clear.mock.calls.map(call => call.arguments[0]));
  assert.ok(start.mock.calls.every(call => cleared.has(call.result)));
});
