const assert = require('node:assert/strict');
const { test } = require('node:test');
const { EventEmitter } = require('node:events');
const { recordMethods, benchmark } = require('./web-prefs.cjs');

test('Gateway Web v1 counts requests across reconnect without counting responses', () => {
  const page = new EventEmitter();
  const methods = recordMethods(page);
  for (const method of ['chat.history', 'chat.send']) {
    const socket = new EventEmitter();
    page.emit('websocket', socket);
    const payload = Buffer.concat([Buffer.alloc(4), Buffer.from(JSON.stringify({ method }))]);
    payload.writeUInt32BE(payload.length - 4);
    socket.emit('framesent', { payload });
    socket.emit('framereceived', { payload });
    socket.emit('framesent', { payload: payload.subarray(1) });
  }
  assert.deepEqual(methods, ['chat.history', 'chat.send']);
});

test('baseline and bench replay identical radio changes with five warmups', async () => {
  async function replay(mode) {
    let scheme = 'system';
    const actions = [];
    const report = {};
    const page = {
      evaluate: async (_, key) => key === 'aleph.panel.prefs.v1' ? JSON.stringify({ appearance: { scheme } }) : undefined,
      waitForFunction: async (_, [, target]) => assert.equal(scheme, target),
      locator: selector => selector,
      getByTestId: id => ({
        click: async () => {
          actions.push(id);
          if (id.startsWith('Scheme ')) scheme = id.split(' ')[1];
        },
        and: selector => ({ waitFor: async () => {
          assert.equal(selector, '[aria-checked="true"]');
          assert.equal(id, `Scheme ${scheme}`);
        } }),
      }),
    };
    await benchmark(page, { mode, warmups: 5, samples: 2 }, report);
    assert.equal(report.records.length, 28);
    assert.equal(report.records.filter(row => !row.warmup).length, 8);
    assert.deepEqual(report.records.filter(row => row.error), []);
    assert.deepEqual(actions.slice(0, 5), ['Translucency solid', 'Scheme dark', 'Scheme light', 'Scheme dark', 'Scheme light']);
    return actions;
  }
  assert.deepEqual(await replay('baseline'), await replay('bench'));
});
