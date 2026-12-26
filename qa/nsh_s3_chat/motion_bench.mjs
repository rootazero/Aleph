// Node-only controller replay. No rendering, IPC or Markdown work is measured here.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const root = process.argv[2] ?? fileURLToPath(new URL('../../', import.meta.url));
const moduleURL = file => pathToFileURL(resolve(root, 'interfaces/panel/modules/chat', file));
const { createLiveTextReveal } = await import(moduleURL('liveTextReveal.ts'));
const { createTranscriptFollow } = await import(moduleURL('transcriptFollow.ts'));
const unit = '示例行中英混排 Aleph `code`\n\n';
const digest = createHash('sha256');
let frames = 0, writes = 0, delivered = 0;
function replay(size, batch, speed) {
  const input = unit.repeat(Math.ceil(size / unit.length)).slice(0, size);
  const cursor = createLiveTextReveal(() => speed);
  let y = 0, height = 0, length = 0, previous = 0;
  const scroll = createTranscriptFollow(offset => {
    assert.ok(offset >= y && offset <= height && Number.isFinite(offset));
    y = offset;
    writes++;
  });
  const ticks = Math.ceil(size * 60 / speed) + 180;
  for (let i = 0; i < ticks; i++) {
    const now = i * 1000 / 60;
    if (length < size && length <= i * speed / 60 + batch) {
      length = Math.min(size, length + batch);
      cursor.update(input.slice(0, length), length === size ? 'succeeded' : 'live', now);
    }
    const { text } = cursor.frame(now);
    assert.ok(text.length >= previous && text.length <= length);
    previous = text.length;
    const end = Math.floor(previous / 36) * 21;
    if (end !== height) {
      height = end;
      if (scroll.layout) scroll.layout(height + 500, 500);
      else scroll.measure(height - y);
    }
    const old = y;
    scroll.frame(now);
    if (old !== y) scroll.observe({ offset: { y }, contentSize: { height: height + 500 }, size: { height: 500 } }, false);
    frames++;
  }
  assert.equal(cursor.frame(ticks * 1000 / 60).text, input);
  assert.ok(Math.abs(height - y) <= 1);
  delivered += size;
  digest.update(input);
}
for (let i = 0; i < 5; i++) {
  replay(1000, 100, 50);
  replay(10000, 1000, 100);
  replay(100000, 5000, 400);
}
console.log(JSON.stringify({ delivered, frames, writes, sha256: digest.digest('hex') }));
