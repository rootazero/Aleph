import { createLiveTextReveal } from '../../interfaces/panel/modules/chat/liveTextReveal.ts';
import { createTranscriptFollow } from '../../interfaces/panel/modules/chat/transcriptFollow.ts';
import assert from 'node:assert/strict';
import test from 'node:test';

test('a new line accelerates, coasts through another line and settles without recoil', () => {
  for (const hz of [60, 120]) {
    const positions = [0];
    const f = createTranscriptFollow(y => positions.push(y));
    f.layout(580, 500);
    for (let i = 0; i < hz; ++i) {
      if (i === hz / 10) f.layout(620, 500);
      if (!f.frame(i * 1000 / hz)) break;
    }
    const steps = positions.slice(1).map((p, i) => p - positions[i]);
    assert.ok(steps[0] < steps[3]);
    assert.ok(steps[hz / 10] >= steps[hz / 10 - 1] * .85);
    assert.ok(steps.every(d => d > 0));
    assert.ok(steps.at(-1) < steps[3]);
    assert.equal(positions.at(-1), 120);
    assert.ok(steps.length < hz * .8);
  }
});

test('a zero offset while replacing virtual rows does not cancel a pending end jump', () => {
  const f = createTranscriptFollow(() => assert.fail('unexpected automatic scroll'));
  const observe = y => f.observe({ offset: { y }, contentSize: { height: 1899 }, size: { height: 415 } }, false);
  f.resume(1484, true);
  observe(0);
  assert.equal(f.following(), true);
  observe(1484);
  observe(1200);
  assert.equal(f.following(), false);
  f.resume(1484, true);
  f.interrupt();
  observe(1484);
  assert.equal(f.following(), false);
});

test('layout compensation during or after an upward drag cannot authorize following', () => {
  for (const end of [300, 290]) {
    const f = createTranscriptFollow(() => assert.fail('unexpected automatic scroll'));
    f.resume(200);
    f.interrupt();
    const observe = (y, bottom, inertia) => f.observe({ offset: { y },
      contentSize: { height: 500 + bottom }, size: { height: 500 } }, inertia);
    observe(180, 200, false);
    if (end === 300) observe(280, end, false);
    const inertia = f.endDrag(200);
    if (end === 290) observe(280, end, inertia);
    assert.equal(f.following(), false);
    assert.equal(f.frame(16), false);
  }
});

test('a small reversal while dragging up is not a return to the tail', () => {
  const f = createTranscriptFollow(() => assert.fail('unexpected automatic scroll'));
  f.resume(200);
  f.interrupt();
  for (const [y, end] of [[180, 200], [190, 200], [290, 300]]) {
    f.observe({ offset: { y }, contentSize: { height: 500 + end }, size: { height: 500 } }, false);
  }
  assert.equal(f.endDrag(200), false);
  assert.equal(f.following(), false);
});

for (const wheel of [true, false]) test(`return while growing via ${wheel ? 'wheel' : 'drag'}`, () => {
  const f = createTranscriptFollow(() => {});
  f.resume(200);
  f.interrupt();
  f.observe({ offset: { y: 120 }, contentSize: { height: 700 }, size: { height: 500 } }, false);
  f.observe({ offset: { y: 240 }, contentSize: { height: 760 }, size: { height: 500 } }, wheel);
  if (!wheel) f.endDrag(120);
  assert.equal(f.following(), true);
});

test('wheel permission alone cannot turn reflow or rounding into a return to the tail', () => {
  for (const [y, end] of [[201, 250], [160, 180], [200, 250]]) {
    const f = createTranscriptFollow(() => assert.fail('unexpected automatic scroll'));
    f.resume(200);
    f.interrupt();
    const observe = (offset, bottom, wheel) => f.observe({ offset: { y: offset },
      contentSize: { height: 500 + bottom }, size: { height: 500 } }, wheel);
    observe(150, 200, false);
    observe(y, end, true);
    assert.equal(f.following(), false);
  }
});

test('drag start can precede the first reported offset while streaming', () => {
  const f = createTranscriptFollow(() => {});
  f.resume(200);
  f.interrupt();
  for (const [y, end] of [[190, 200], [240, 260]]) {
    f.observe({ offset: { y }, contentSize: { height: 500 + end }, size: { height: 500 } }, false);
  }
  assert.equal(f.endDrag(180), true);
  assert.equal(f.following(), true);
});

test('split surrogate never exposes half an emoji', () => {
  const r = createLiveTextReveal(() => 100);
  r.update('a\ud83d', 'live', 0);
  assert.equal(r.frame(0).text, 'a');
  r.update('a😀', 'live', 100);
  assert.equal(r.frame(100).text, 'a😀');
});

test('a split modifier extends the existing grapheme without spending the next one', () => {
  const r = createLiveTextReveal(() => 100);
  r.update('👩\ud83c', 'live', 0);
  assert.equal(r.frame(0).text, '👩');
  r.update('👩🏽x', 'live', 1000);
  assert.equal(r.frame(1000).text, '👩🏽');
  assert.equal(r.frame(1010).text, '👩🏽x');
});

test('late successful suffix does not flush an existing backlog', () => {
  const r = createLiveTextReveal(() => 100);
  const text = '文'.repeat(100);
  r.update(text, 'live', 0);
  r.update(text, 'succeeded', 20);
  r.update(text + '。', 'succeeded', 30);
  assert.equal(r.frame(30).text, text.slice(0, 7));
  assert.equal(r.frame(1000).text, text + '。');
});

test('idle time cannot be spent on future text', () => {
  const r = createLiveTextReveal(() => 100);
  r.update('e', 'live', 0);
  r.update('e\u0301' + 'x'.repeat(100), 'live', 10000);
  assert.equal(r.frame(10000).text, 'e\u0301');
  assert.equal(r.frame(10100).text.length, 12);
});

for (const speed of [50, 100, 400]) {
  test(`completion keeps ${speed} graphemes per second across packet boundaries`, () => {
    for (const [start, rest] of [['🇨', '🇳'], ['👩', '🏽‍💻'], ['\r', '\n'], ['e', '\u0301']]) {
      const r = createLiveTextReveal(() => speed);
      const head = 'abc' + start;
      const full = head + rest + '文'.repeat(100);
      r.update(head, 'live', 0);
      assert.equal(r.frame(0).text, head);
      r.update(full, 'succeeded', 1000);
      assert.equal(r.frame(1000).text, head + rest);
      assert.equal(r.frame(1100).text, head + rest + '文'.repeat(speed / 10));
      assert.deepEqual(r.frame(4000), { text: full, pending: false });
    }
  });
}

// Baseline versions expose relative gaps instead of content dimensions.
function size(follow, end) {
  if (follow.layout) follow.layout(500 + end, 500);
  else follow.measure(end);
}

test('a delayed programmatic acknowledgement cannot reclaim a detached viewport', () => {
  const writes = [];
  const f = createTranscriptFollow(y => writes.push(y));
  size(f, 100);
  f.frame(0);
  f.interrupt();
  f.observe({ offset: { y: writes[0] }, contentSize: { height: 500 + writes[0] }, size: { height: 500 } }, false);
  size(f, 180);
  assert.equal(f.following(), false);
  assert.equal(f.frame(100), false);
  assert.equal(writes.length, 1);
});

test('interruption and reset discard unacknowledged targets', () => {
  const writes = [];
  const f = createTranscriptFollow(y => writes.push(y));
  size(f, 200);
  assert.ok(f.frame(0));
  assert.ok(writes[0] > 0 && writes[0] < 200);
  f.interrupt();
  assert.equal(f.frame(17), false);
  f.reset();
  assert.equal(f.frame(32), false);
  assert.equal(writes.length, 1);
});

test('the last submitted position survives a quiet frame before the scroll event', () => {
  const writes = [];
  const f = createTranscriptFollow(y => writes.push(y));
  size(f, 100);
  for (let t = 0; t < 1000 && f.frame(t); t += 16) {}
  assert.equal(writes.at(-1), 100);
  assert.equal(f.frame(1100), false);
  assert.equal(writes.at(-1), 100);
});
