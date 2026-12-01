const assert = require('node:assert/strict');
const {execFile, spawn} = require('node:child_process');
const fs = require('node:fs/promises');
const path = require('node:path');
const {setTimeout: delay} = require('node:timers/promises');
const {promisify} = require('node:util');

const runFile = promisify(execFile);
const closeTimeout = 8000;

async function launchEdge(profile, out, env) {
  const roots = [env['PROGRAMFILES(X86)'], env.PROGRAMFILES, env.PROGRAMW6432, env.LOCALAPPDATA];
  let executable;
  for (const root of new Set(roots.filter(Boolean))) {
    const candidate = path.join(root, 'Microsoft', 'Edge', 'Application', 'msedge.exe');
    if (await fs.stat(candidate).then(stat => stat.isFile(), () => false)) {
      executable = candidate;
      break;
    }
  }
  assert(executable, 'stable Windows Edge executable not found');
  const child = spawn(executable, [
    `--user-data-dir=${profile}`, '--remote-debugging-address=127.0.0.1', '--remote-debugging-port=0',
    '--headless', '--no-first-run', '--no-default-browser-check', '--disable-extensions',
    '--disable-crash-reporter', '--no-proxy-server', '--window-size=1280,900', '--lang=en-US', 'about:blank',
  ], {env, stdio: 'ignore', windowsHide: true});
  const detail = {pid: child.pid ?? null, exit: null, signal: null, actions: [], errors: []};
  let finished = false;
  let spawnError;
  let browser;
  const exited = new Promise(resolve => {
    child.once('exit', (code, signal) => {
      detail.exit = code;
      detail.signal = signal;
      finished = true;
      resolve();
    });
    child.once('error', error => {
      spawnError = error;
      finished = true;
      resolve();
    });
  });

  async function connect(chromium) {
    const portFile = path.join(profile, 'DevToolsActivePort');
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
      if (spawnError) throw spawnError;
      assert(!finished, `Edge exited before attaching (code ${detail.exit}, signal ${detail.signal})`);
      const endpoint = await fs.readFile(portFile, 'utf8').catch(error => {
        // Edge can hold the Windows file open while publishing the endpoint.
        if (error.code !== 'ENOENT' && error.code !== 'EBUSY') throw error;
        return '';
      });
      const [port, socket] = endpoint.trim().split(/\r?\n/);
      if (/^\d+$/.test(port) && Number(port) > 0 && Number(port) <= 65535
        && /^\/devtools\/browser\/[a-f\d-]+$/i.test(socket ?? '')) {
        browser = await chromium.connectOverCDP(`ws://127.0.0.1:${port}${socket}`, {timeout: 10000});
        return browser.contexts()[0];
      }
      await delay(50);
    }
    throw new Error('Edge did not publish a DevTools endpoint');
  }

  async function close() {
    try {
      if (spawnError) throw spawnError;
      assert(!finished, `Edge exited before Browser.close (code ${detail.exit}, signal ${detail.signal})`);
      assert(browser, 'Edge CDP was not attached for Browser.close');
      detail.actions.push('cdp-browser-close');
      await Promise.race([
        (async () => {
          const session = await browser.newBrowserCDPSession();
          await session.send('Browser.close');
          await exited;
        })(),
        delay(closeTimeout, undefined, {ref: false}).then(() => { throw new Error('Edge Browser.close timed out'); }),
      ]);
      assert(detail.exit === 0 && detail.signal === null, `Edge Browser.close exited with code ${detail.exit}, signal ${detail.signal}`);
    } catch (error) {
      detail.errors.push(error.message);
      if (!finished && child.pid) {
        console.error(`Edge cleanup failed; forcing Windows tree cleanup for PID ${child.pid}: ${error.message}`);
        detail.actions.push('taskkill-tree');
        try {
          await runFile('taskkill', ['/F', '/T', '/PID', String(child.pid)], {timeout: closeTimeout, windowsHide: true});
        } catch (killError) {
          detail.errors.push(`Edge taskkill tree failed: ${killError.message}`);
        }
        await Promise.race([exited, delay(closeTimeout, undefined, {ref: false})]);
        if (!finished) detail.errors.push('Edge process still running after Windows tree cleanup');
      }
    } finally {
      await fs.writeFile(path.join(out, 'edge-process.json'), JSON.stringify(detail, null, 2) + '\n');
    }
    assert.equal(detail.errors.length, 0, detail.errors.join('\n'));
  }

  return {connect, close};
}

module.exports = {launchEdge};
