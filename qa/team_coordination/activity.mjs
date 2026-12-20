// Exercise the Panel's actual snapshot reader over a connected Gateway socket.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readActivity } from '../../interfaces/panel/modules/chat/readActivity.ts';

const [address, session, expected, count, mode = 'normal'] = process.argv.slice(2);
const socket = new WebSocket(address);
const pending = new Map();
const calls = [];
let sequence = 0;
socket.onclose = ({ code }) => {
  for (const request of pending.values()) request.reject(new Error(`Gateway closed (${code})`));
  pending.clear();
};
socket.onmessage = ({ data }) => {
  const reply = JSON.parse(data);
  const request = pending.get(reply.id);
  if (!request) return;
  pending.delete(reply.id);
  if (reply.error) request.reject(reply.error);
  else request.resolve(reply.result);
};
function invoke(method, params) {
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, { resolve, reject });
    socket.send(JSON.stringify({ jsonrpc: '2.0', method, params, id }));
    calls.push(method);
  });
}
await once(socket, 'open');
try {
  assert.ok((await invoke('connect', { client_type: 'cli' })).authorized);
  const samples = [];
  for (let i = 0; i < 7; ++i) {
    calls.length = 0;
    const start = performance.now();
    const snapshot = await readActivity(invoke, session, undefined, () => true,
      error => error.code === -32601 ? 'missing' : 'transient');
    assert.equal(socket.readyState, WebSocket.OPEN);
    const ms = performance.now() - start;
    const ids = snapshot.next.map(row => row.run_id ?? row.pending_id);
    if (['normal', 'isolated', 'revoked'].includes(mode)) {
      assert.equal(snapshot.failed, false);
      assert.equal(snapshot.teams.length, Number(count) - (mode === 'revoked' ? 1 : 0));
    }
    assert.ok(snapshot.next.every(row => row.session === session));
    if (mode === 'normal') assert.ok(ids.includes(expected));
    else assert.deepEqual(ids, mode === 'revoked' || mode === 'teams-off' ? [] : [expected]);
    samples.push({ ms: Number(ms.toFixed(3)), methods: [...calls], ids });
  }
  console.log(JSON.stringify(samples));
} finally {
  socket.close();
}
