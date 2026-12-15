// Headless native TUI replay for PTY / Windows ConPTY, without a Desktop or a provider.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');
const { WebSocketServer } = require('ws');
const { Terminal } = require('@xterm/headless');
const { spawn } = require('node-pty');

const [binary, output] = process.argv.slice(2);
assert(binary && output, 'node appearance-pty.cjs <aleph-tui> <new-output-dir>');
const home = path.resolve(output);
fs.mkdirSync(home);
const prefs = path.join(home, 'appearance', 'tui.json');
const reads = new Set();
const frames = [];
const exits = [];
const server = new WebSocketServer({ host: '127.0.0.1', port: 0 });
server.on('connection', socket => socket.on('message', data => {
  const { method, id } = JSON.parse(data);
  reads.add(method);
  // Only the connection handshake is needed. No server-side configuration.
  socket.send(JSON.stringify({ jsonrpc: '2.0', id, result: method === 'connect' ? { role: 'operator' } : {} }));
}));

async function replay(restart) {
  const term = new Terminal({ cols: 145, rows: 42, allowProposedApi: true });
  const env = { ...process.env, ALEPH_HOME: home, HOME: home, TERM: 'xterm-256color' };
  delete env.ALEPH_TUI_THEME;
  const child = spawn(path.resolve(binary), ['--server', 'ws://127.0.0.1:' + server.address().port + '/ws'], {
    cwd: home, cols: term.cols, rows: term.rows, name: env.TERM, env,
  });
  let exit;
  child.onExit(event => { exit = event; exits.push(event); });
  child.onData(chunk => term.write(chunk));
  term.onData(data => { if (!exit) child.write(data); });
  function screen() {
    const b = term.buffer.active;
    return Array.from({ length: term.rows }, (_, row) =>
      b.getLine(b.viewportY + row)?.translateToString(true) ?? '').join('\n');
  }
  async function expect(label, condition) {
    const until = Date.now() + 30000;
    while (Date.now() < until) {
      const value = screen();
      if (condition(value)) {
        frames.push({ restart, label, value });
        return;
      }
      if (exit) break;
      await delay(40);
    }
    throw new Error(label + ' failed, exit=' + JSON.stringify(exit) + '\n' + screen());
  }
  async function command(line, text) {
    child.write(line);
    await delay(120);
    child.write('\r');
    await expect(line, s => s.includes(text));
  }
  try {
    await expect('welcome', s => s.includes('Welcome to Aleph'));
    if (!restart) {
      await command('/config theme tui jade', 'active theme jade');
      await command('/config font tui family "JetBrains Mono"', 'font JetBrains Mono');
      await command('/config font tui size 17', '17 pt (Unsupported)');
    } else {
      await command('/config font tui', '17 pt (Unsupported)');
      assert.match(screen(), /active theme jade/);
      assert.match(screen(), /font JetBrains Mono/);
      await command('/config theme desktop dark', 'verified local Gateway');
      assert(!fs.existsSync(path.join(home, 'appearance', 'desktop.json')));
      await command('/config theme tui iris', 'active theme iris');
    }
    assert.equal(JSON.parse(fs.readFileSync(prefs)).theme, restart ? 'iris' : 'jade');
    child.write('/quit');
    await delay(120);
    child.write('\r');
    await expect('/quit', () => exit);
    assert.equal(exit?.exitCode, 0);
  } finally {
    if (!exit) child.kill();
    term.dispose();
  }
}

(async () => {
  await once(server, 'listening');
  await replay(false);
  await replay(true);
  assert(reads.has('connect'));
  const startup = new Set(['connect', 'providers.list', 'commands.list', 'config.get_tool_permissions',
    'users.me', 'events.subscribe']);
  assert.deepEqual([...reads].filter(method => !startup.has(method)), []);
  console.log(JSON.stringify({ platform: process.platform, exits, rpc: [...reads], checks: frames.length }));
})().catch(error => { console.error(error); process.exitCode = 1; }).finally(() => {
  for (const client of server.clients) client.terminate();
  fs.writeFileSync(path.join(home, 'frames.json'), JSON.stringify({ frames, exits, rpc: [...reads] }));
  server.close(() => {
    // node-pty 1.1 retains its Windows output worker after onExit. Only the
    // runner can still be alive here on success. Preserve any assertion failure.
    if (process.platform === 'win32') process.exit(process.exitCode ?? 0);
  });
});
