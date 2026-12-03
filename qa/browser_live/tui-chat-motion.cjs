const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { Terminal } = require('@xterm/headless');
const { spawn } = require('node-pty');

const [binary, gateway, profile, evidence] = process.argv.slice(2);
if (!binary || !gateway || !profile || !evidence) {
  throw new Error('Usage: node tui-chat-motion.cjs <tui-binary> <loopback-ws-url> <fixture-aleph-home> <frames.json>');
}
const url = new URL(gateway);
assert(['ws:', 'wss:'].includes(url.protocol) && url.hostname === '127.0.0.1');
assert(fs.existsSync(path.join(profile, 'config.toml')), 'use the isolated Gateway fixture profile');

const terminal = new Terminal({ cols: 100, rows: 35, allowProposedApi: true });
const session = spawn(path.resolve(binary), ['--server', gateway], {
  cwd: path.dirname(path.resolve(profile)),
  cols: 100,
  rows: 35,
  name: 'xterm-256color',
  useConptyDll: true,
  env: { ...process.env, ALEPH_HOME: path.resolve(profile), TERM: 'xterm-256color' },
});
const frames = [];
const started = Date.now();
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let last;
let exited = false;
session.onExit(() => { exited = true; });

function capture() {
  const buffer = terminal.buffer.active;
  const lines = Array.from({ length: terminal.rows }, (_, row) =>
    buffer.getLine(buffer.viewportY + row)?.translateToString(true) ?? '');
  const screen = lines.join('\n');
  if (screen !== last) frames.push({ ms: Date.now() - started, screen });
  last = screen;
  return screen;
}

async function waitFor(check, label, timeout = 10000) {
  const expires = Date.now() + timeout;
  while (!exited && Date.now() < expires) {
    const screen = capture();
    if (check(screen)) return screen;
    await delay(12);
  }
  throw new Error(`Timed out waiting for ${label}\n${capture()}`);
}

const rows = (screen) => [...screen.matchAll(/Motion row (\d\d)/g)].map((match) => Number(match[1]));
const highest = (screen) => Math.max(0, ...rows(screen));
session.onData((data) => terminal.write(data, capture));

async function run() {
  await waitFor((screen) => /Type|message|Aleph/i.test(screen), 'TUI entry');
  await delay(500);
  session.write('Replay the chat motion fixture\r');
  await waitFor((screen) => highest(screen) === 48, 'final answer', 20000);
  const visible = [...new Set(frames.map(({ screen }) => highest(screen)).filter(Boolean))];
  assert(visible.filter((row) => row % 8 !== 0).length >= 2, 'intermediate row counts within SSE bursts');
  await delay(300);

  session.write('\u001b[5~');
  await waitFor((screen) => highest(screen) > 0 && highest(screen) < 48, 'manual page up');
  session.write('\u001b[6~');
  const final = await waitFor((screen) => highest(screen) === 48, 'return to the newest row');
  terminal.resize(48, 28);
  session.resize(48, 28);
  const resized = await waitFor((screen) => highest(screen) === 48 && screen !== final, 'resize');
  assert(resized.includes('中文与'));

  terminal.resize(100, 120);
  session.resize(100, 120);
  const full = await waitFor((screen) => rows(screen).length === 48, 'full rendered answer');
  assert.deepEqual(rows(full), Array.from({ length: 48 }, (_, index) => index + 1));
  assert.equal((full.match(/中文与/g) ?? []).length, 48);
  console.log(JSON.stringify({ visible, finalRows: 48, scrollback: true, resize: [48, 28] }));
}

run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
}).finally(() => {
  fs.writeFileSync(evidence, JSON.stringify(frames));
  if (!exited) session.kill();
  terminal.dispose();
});
