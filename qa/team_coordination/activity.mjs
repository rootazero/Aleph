// Exercise the Panel's actual snapshot reader over a connected Gateway socket.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readActivity } from '../../interfaces/panel/modules/chat/readActivity.ts';

const unavailable = { code: -32099, message: 'Collaboration source or dependency unavailable' };
const workflow = ['workflow.pending', 'workflow.list_runs'];
const swarm = ['swarm.pending', 'swarm.list_runs'];

function checkDisabled(mode, calls, snapshot, session, count) {
  const teamsOff = mode === 'teams-off';
  const disabled = teamsOff ? ['teams.list'] : swarm;
  const params = teamsOff ? { session } : { session, include_teams: true };
  const expected = [{ method: 'teams.list', params: undefined },
    ...[...workflow, ...swarm].map(method => ({ method, params }))];
  // Legacy Gateways require one additional pair of Workflow reads per team.
  if (!teamsOff && calls[1]?.result?.includes_teams !== true) {
    for (const team of snapshot.teams) {
      for (const method of workflow) expected.push({ method, params: { session, team_id: team.id } });
    }
  }
  assert.deepEqual(calls.map(({ method, params }) => ({ method, params })), expected);
  for (const { method, error, result } of calls) {
    assert.deepEqual(error, disabled.includes(method) ? unavailable : undefined, method);
    if (teamsOff && method !== 'teams.list') {
      assert.deepEqual(result[method.endsWith('.pending') ? 'pending' : 'runs'], [], method);
    }
  }
  assert.equal(snapshot.failed, true);
  assert.equal(snapshot.teamsUnknown, teamsOff);
  assert.equal(snapshot.teams.length, teamsOff ? 0 : count);
}

export async function measureActivity(socket, session, expected, count, mode = 'normal', timeoutMs = 5000) {
  const pending = new Map();
  const calls = [];
  let sequence = 0;
  function failPending(reason) {
    for (const { call, timer, reject } of pending.values()) {
      clearTimeout(timer);
      reject(new Error(`${call.method}: ${reason}`));
    }
    pending.clear();
  }
  socket.onclose = ({ code }) => failPending(`Gateway closed (${code})`);
  socket.onmessage = ({ data }) => {
    const reply = JSON.parse(data);
    const request = pending.get(reply.id);
    if (!request) return;
    pending.delete(reply.id);
    clearTimeout(request.timer);
    request.call.error = reply.error;
    request.call.result = reply.result;
    if (reply.error) request.reject(reply.error);
    else request.resolve(reply.result);
  };
  function invoke(method, params) {
    return new Promise((resolve, reject) => {
      if (socket.readyState !== WebSocket.OPEN) return reject(new Error(`${method}: Gateway closed`));
      const id = ++sequence;
      const call = { method, params };
      calls.push(call);
      const timer = setTimeout(() => failPending(`${method} timed out after ${timeoutMs} ms`), timeoutMs);
      pending.set(id, { call, timer, resolve, reject });
      try {
        socket.send(JSON.stringify({ jsonrpc: '2.0', method, params, id }));
      } catch (error) {
        failPending(`${method} send failed (${error.message})`);
      }
    });
  }
  assert.ok((await invoke('connect', { client_type: 'cli' })).authorized);
  const samples = [];
  for (let i = 0; i < 7; ++i) {
    calls.length = 0;
    const start = performance.now();
    const snapshot = await readActivity(invoke, session, undefined, () => true,
      error => {
        if (error instanceof Error) throw error;
        return error.code === -32601 ? 'missing' : 'transient';
      });
    assert.equal(socket.readyState, WebSocket.OPEN);
    const ms = performance.now() - start;
    if (mode === 'teams-off' || mode === 'swarm-off') checkDisabled(mode, calls, snapshot, session, Number(count));
    const ids = snapshot.next.map(row => row.run_id ?? row.pending_id);
    if (['normal', 'isolated', 'revoked'].includes(mode)) {
      assert.equal(snapshot.failed, false);
      assert.equal(snapshot.teams.length, Number(count) - (mode === 'revoked' ? 1 : 0));
    }
    assert.ok(snapshot.next.every(row => row.session === session));
    if (mode === 'normal') assert.ok(ids.includes(expected));
    else assert.deepEqual(ids, mode === 'revoked' || mode === 'teams-off' ? [] : [expected]);
    samples.push({ ms: Number(ms.toFixed(3)), methods: calls.map(call => call.method), ids });
  }
  return samples;
}

if (import.meta.main) {
  const [address, ...args] = process.argv.slice(2);
  const socket = new WebSocket(address);
  try {
    await once(socket, 'open');
    console.log(JSON.stringify(await measureActivity(socket, ...args)));
  } finally {
    socket.close();
  }
}
