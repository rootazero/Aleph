const assert = require('node:assert/strict');
const test = require('node:test');
const {requireSubscriptionsAt, subscriptionEntry} = require('./subscription_replay.cjs');

function replay(cutMethod, topic, lateAck) {
  const socket = 1;
  const filters = [{field: 'session_key', equals: 'selected'}];
  const except = ['stream.thinking', 'stream.debug'];
  const selector = {topic, where: filters};
  const entry = {...selector, except};
  const subscribe = id => ({id, method: 'events.subscribe', params: {topics: [selector], except}});
  const response = (id, entries) => ({id, result: {entries}});
  const cut = {id: 'cut', method: cutMethod};
  const wire = [
    ['in', {id: 'connect', result: {authorized: true}}],
    ['out', subscribe('first')],
    ['in', response('first', [entry])],
    ['out', {id: 'unsubscribe', method: 'events.unsubscribe', params: {topics: [topic], except: [...except].reverse()}}],
    ['in', response('unsubscribe', [])],
    ['out', subscribe('resubscribe')],
    ...(lateAck ? [['out', cut], ['in', response('resubscribe', [entry])]]
      : [['in', response('resubscribe', [entry])], ['out', cut]]),
    ['in', {id: 'cut', result: {}}],
  ];
  const frames = wire.map(([direction, frame], index) => ({index, socket, direction, frame}));
  const reply = request => frames.find(row => row.direction === 'in' && row.frame.id === request.frame.id);
  const scope = cutMethod === 'gateway.metrics.run_concurrency' ? [topic] : undefined;
  return requireSubscriptionsAt(frames, socket, reply, frames[0], frames.find(row => row.frame === cut),
    [subscriptionEntry(selector, except)], scope);
}

test('chat.history rejects a resubscribe ACK between its first request and response', () => {
  assert.throws(() => replay('chat.history', 'stream.*', true),
    /missing matching ACK for events\.subscribe stream\.\* at 5 before chat\.history request 6/);
});

test('running snapshot requires the newest base subscription ACK before its first request', () => {
  assert.throws(() => replay('gateway.metrics.run_concurrency', 'stream.running_set_changed', true),
    /missing matching ACK for events\.subscribe stream\.running_set_changed at 5 before gateway\.metrics\.run_concurrency request 6/);
});

test('chat.history uses the resubscribe ACK when it precedes the first request', () => {
  const state = replay('chat.history', 'stream.*', false);
  assert.deepEqual(state.acknowledgments, [{topic: 'stream.*', request: 5, ack: 6}]);
  assert.deepEqual(state.entries[0].except, ['stream.debug', 'stream.thinking']);
});
