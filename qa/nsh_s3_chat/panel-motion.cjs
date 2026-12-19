// Runs one motion turn against an isolated Gateway, either in Chrome or an
// existing WebView2 session. Pairing tickets are read from a fixture file.
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const path = require('node:path');
const { chromium } = require('playwright-core');

const prompt = 'Replay the chat motion fixture';
const transcript = '[data-testid="chat-transcript"]';

function loopback(raw) {
  const url = new URL(raw);
  assert(['http:', 'https:'].includes(url.protocol));
  assert.equal(url.hostname, '127.0.0.1');
  assert.ok(url.port && !url.username && !url.password);
  return url;
}

async function capture(page, out) {
  const direct = page.getByLabel(/^(Open Chat|打开对话)$/);
  const menu = page.getByLabel(/^(More|更多|Chat tools and pages|聊天工具与页面)$/);
  await direct.or(menu).first().waitFor({ timeout: 20000 });
  if (await direct.isVisible()) await direct.click();
  else {
    await menu.first().click();
    await page.getByLabel(/^(More: Chat|更多[：:] *对话)$/).click();
  }
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const list = page.locator(transcript);
  await composer.fill(prompt);
  await page.evaluate((selector) => {
    const samples = [];
    window.motionTrace = samples;
    const deadline = performance.now() + 30000;
    const sample = (now) => {
      const list = document.querySelector(selector);
      const composer = document.querySelector('[aria-label="Message"]');
      const edge = list?.querySelector('[data-testid="chat-reveal-edge"]');
      if (list && composer) samples.push({
        now,
        offset: list.scrollTop,
        end: list.scrollHeight - list.clientHeight,
        composerY: composer.getBoundingClientRect().y,
        highest: Math.max(0, ...[...list.textContent.matchAll(/Motion row (\d\d)/g)].map((match) => Number(match[1]))),
        fading: Boolean(edge && getComputedStyle(edge).backgroundImage.includes('linear-gradient')),
      });
      if (now < deadline) requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, transcript);
  await composer.press('Enter');
  await page.getByText(/Motion row 48/).first().waitFor({ timeout: 30000 });
  const stop = page.getByRole('button', { name: 'Stop', exact: true });
  await stop.waitFor({ state: 'hidden' });
  const atBottom = () => page.waitForFunction((selector) => {
    const list = document.querySelector(selector);
    return list && Math.abs(list.scrollHeight - list.clientHeight - list.scrollTop) <= 2;
  }, transcript);
  await atBottom();
  const trace = await page.evaluate(() => window.motionTrace);
  await fs.writeFile(path.join(out, 'panel-frames.json'), JSON.stringify(trace));
  const live = trace.filter(({ highest }) => highest > 0 && highest < 48);
  const positions = new Set(live.filter(({ offset, end }) => offset > 0 && end - offset > 2).map(({ offset }) => offset));
  assert(positions.size >= 3, 'viewport follows through intermediate offsets');
  assert(new Set(live.map(({ highest }) => highest)).size >= 3, 'text reveals on successive frames');
  assert(live.some(({ fading }) => fading), 'live Markdown reveal edge shown');
  const composerYs = live.map(({ composerY }) => composerY);
  assert(Math.max(...composerYs) - Math.min(...composerYs) < 2, 'composer keeps its vertical position');
  await composer.fill(prompt);
  await composer.press('Enter');
  await stop.waitFor();
  await list.hover();
  await page.mouse.wheel(0, -620);
  const jump = page.getByText('Jump to bottom', { exact: true });
  await jump.waitFor();
  await page.waitForFunction((selector) => {
    const list = document.querySelector(selector);
    return list && list.scrollHeight - list.clientHeight - list.scrollTop > 220;
  }, transcript);
  const visibleParagraph = (node, previous) => {
    const viewport = node.getBoundingClientRect();
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    const range = document.createRange();
    while (walker.nextNode()) {
      const paragraph = walker.currentNode;
      const text = paragraph.textContent.trim();
      if (previous ? text !== previous : !/^Motion row \d\d/.test(text)) continue;
      range.selectNodeContents(paragraph);
      const box = range.getBoundingClientRect();
      if (box.height > 0 && box.top >= viewport.top && box.bottom <= viewport.bottom) {
        return { text, y: box.top - viewport.top, end: node.scrollHeight };
      }
    }
    return null;
  };
  const parked = await list.evaluate(visibleParagraph, null);
  assert(parked, 'numbered history paragraph visible after upward input');
  await stop.waitFor({ state: 'hidden' });
  const after = await list.evaluate(visibleParagraph, parked.text);
  assert(after && after.end > parked.end && Math.abs(after.y - parked.y) <= 1,
    'later live growth preserves the same history paragraph position');
  await jump.click();
  await atBottom();
  await page.screenshot({ path: path.join(out, 'panel-end.png') });
  const result = { intermediateOffsets: positions.size, latestRows: [...new Set(trace.map(({ highest }) => highest))],
    anchor: { before: parked, after }, jump: true };
  await fs.writeFile(path.join(out, 'panel-result.json'), JSON.stringify(result));
  return result;
}

async function main() {
  const [rawUrl, ticketFile, out, cdp] = process.argv.slice(2);
  assert(rawUrl && out, 'Usage: node panel-motion.cjs URL TICKET_FILE OUT [LOOPBACK_CDP_URL]');
  const url = loopback(rawUrl);
  const ticket = ticketFile === '-' ? '' : (await fs.readFile(ticketFile, 'utf8')).trim();
  await fs.mkdir(out, { recursive: true });
  const browserArgs = [];
  if (url.protocol === 'https:' && !cdp) {
    const certificate = process.env.ALEPH_CHAT_MOTION_CERT;
    assert(certificate, 'Set ALEPH_CHAT_MOTION_CERT to the fixture certificate path');
    const key = new X509Certificate(await fs.readFile(certificate)).publicKey;
    const spki = createHash('sha256').update(key.export({ type: 'spki', format: 'der' })).digest('base64');
    browserArgs.push(`--ignore-certificate-errors-spki-list=${spki}`);
  }
  const browser = cdp ? await chromium.connectOverCDP(loopback(cdp).href) : await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH,
    args: browserArgs,
  });
  const consoleErrors = [];
  let page;
  try {
    page = cdp ? browser.contexts().flatMap((context) => context.pages()).find((page) => page.url().startsWith(url.origin + '/'))
      : await browser.newPage({ locale: 'en-US', viewport: { width: 1100, height: 650 } });
    assert(page, 'Aleph Panel page exists');
    page.on('pageerror', (error) => consoleErrors.push(error.message));
    page.on('console', (message) => {
      if (message.type() === 'error') consoleErrors.push(message.text());
    });
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    if (!cdp) {
      const response = await page.goto(url.href);
      if (ticket && url.protocol === 'https:') {
        assert.equal(response?.status(), 200, 'HTTPS Panel entry status');
        const policy = (await response.allHeaders())['content-security-policy'];
        const scripts = policy?.split(';').map((directive) => directive.trim().split(/\s+/))
          .find(([directive]) => directive === 'script-src');
        const boot = page.locator('script[data-aleph-nsh-boot]');
        const nonce = await boot.evaluate((script) => script.nonce);
        assert(nonce && scripts?.includes(`'nonce-${nonce}'`), 'document CSP authorizes the bootstrap import map');
        assert(!scripts.includes("'unsafe-inline'"), 'strict Panel script policy');
        await fs.writeFile(path.join(out, 'panel-boot.json'), JSON.stringify({ strictPolicy: true, nonceMatches: true }));
      }
    }
    if (ticket) {
      await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 20000 });
      await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
      await page.getByText('Pair with ticket').click();
    }
    console.log(JSON.stringify(await capture(page, out)));
  } catch (error) {
    if (page) {
      const trace = await page.evaluate(() => window.motionTrace).catch(() => null);
      if (trace) await fs.writeFile(path.join(out, 'panel-frames.json'), JSON.stringify(trace));
      await page.screenshot({ path: path.join(out, 'panel-failure.png'), timeout: 3000 }).catch(() => {});
      await fs.writeFile(path.join(out, 'panel-errors.json'), JSON.stringify(consoleErrors));
    }
    throw error;
  } finally {
    await browser.close();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
