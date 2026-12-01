const assert = require('node:assert/strict');
const {isDeepStrictEqual} = require('node:util');

const subscriptionEntry = (selector, except = []) => ({
  topic: typeof selector === 'string' ? selector : selector.topic,
  where: typeof selector === 'string' ? [] : (selector.where ?? []),
  except: [...new Set(except)].sort(),
});
const responseEntries = response => !response?.frame.error && response?.frame.result?.entries
  ?.map(entry => subscriptionEntry(entry, entry.except));
const hasEntry = (entries, entry) => entries.some(candidate => isDeepStrictEqual(candidate, entry));
const subscriptionChanges = (frames, socket) => frames.filter(row => row.socket === socket && row.direction === 'out'
  && ['events.subscribe', 'events.unsubscribe'].includes(row.frame.method));

function acknowledgedSubscriptions(frames, socket, reply) {
  // ACK lists are cumulative and the tap can delay an earlier ACK past a later one.
  const request = subscriptionChanges(frames, socket).findLast(request => responseEntries(reply(request)));
  assert(request, `missing acknowledged subscription state for socket ${socket}`);
  const response = reply(request);
  return {ack: response.index, entries: responseEntries(response)};
}

function requireSubscriptionsAt(frames, socket, reply, authorization, cut, expected, topics) {
  const latest = [];
  for (const request of subscriptionChanges(frames, socket)) {
    if (request.index >= cut.index) continue;
    for (const selector of request.frame.params.topics) {
      const entry = subscriptionEntry(selector, request.frame.params.except);
      if (topics && !topics.includes(entry.topic)) continue;
      if (request.frame.method === 'events.unsubscribe') {
        // Gateway removes every where-clause for the exact topic and carve-out.
        for (const match of latest) {
          if (match.entry.topic === entry.topic && isDeepStrictEqual(match.entry.except, entry.except)) match.request = request;
        }
      } else {
        const match = latest.find(candidate => isDeepStrictEqual(candidate.entry, entry));
        if (match) match.request = request;
        else latest.push({entry, request});
      }
    }
  }

  const entries = [];
  const acknowledgments = [];
  const boundary = `${cut.frame.method} request ${cut.index}`;
  for (const {entry, request} of latest) {
    const response = reply(request);
    const acknowledged = responseEntries(response);
    const subscribed = request.frame.method === 'events.subscribe';
    assert(acknowledged && authorization.index < request.index && request.index < response.index && response.index < cut.index
      && hasEntry(acknowledged, entry) === subscribed,
    `missing matching ACK for ${request.frame.method} ${entry.topic} at ${request.index} before ${boundary}`);
    if (subscribed) {
      entries.push(entry);
      acknowledgments.push({topic: entry.topic, request: request.index, ack: response.index});
    }
  }
  assert(entries.every(entry => hasEntry(expected, entry)) && expected.every(entry => hasEntry(entries, entry)),
    `restored subscription selectors and except must match the old ACK before ${boundary}`);
  return {ack: Math.max(...acknowledgments.map(item => item.ack)), entries, acknowledgments};
}

module.exports = {acknowledgedSubscriptions, requireSubscriptionsAt, subscriptionEntry};
