// Run via handoff_panel.py. Use the real NSH Web host and Web v1 binary frames.
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs');
const { chromium } = require('playwright');

function observe(page, rateLimited) {
  const requests = [];
  const counts = {};
  const errors = new Set();
  page.on('websocket', socket => {
    const pending = new Map();
    socket.on('framesent', ({ payload }) => {
      const { id, method, params } = JSON.parse(payload.subarray(4));
      counts[method] = (counts[method] || 0) + 1;
      const entry = { method, params };
      pending.set(id, entry);
      if (['chat.send', 'chat.switch_agent', 'session.export_html', 'sessions.new'].includes(method)) {
        requests.push(entry);
      }
    });
    socket.on('framereceived', ({ payload }) => {
      const { id, error, result } = JSON.parse(payload.subarray(4));
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      Object.assign(entry, { error, result });
      if (error?.code === -32002) rateLimited.push(entry.method);
      if (error && !errors.has(entry.method)) {
        errors.add(entry.method);
        console.log(entry.method, error.code, error.data?.reason || error.message);
      }
    });
  });
  return { requests, counts };
}

const message = page => page.getByLabel('Message', { exact: true });
const send = page => page.getByRole('button', { name: 'Send', exact: true }).click();
const hero = page => page.getByText('Where shall we start?', { exact: true });
const row = page => page.locator('[aria-label^="Open chat "]');
const visible = (page, text) => page.getByText(text, { exact: true }).first().waitFor();

async function switchAgent(page, draft, agent, name) {
  await message(page).pressSequentially(`${draft}@${agent}`);
  await page.getByRole('button', { name: `Switch to ${name} (@${agent})`, exact: true }).click();
  await page.waitForFunction(value => document.querySelector('textarea[aria-label="Message"]')?.value === value, draft);
}

async function checkPinnedPrompt(page) {
  const original = page.viewportSize();
  const prompt = page.getByRole('button', { name: /^Jump to message/ });
  const open = page.getByLabel('Open workspace', { exact: true });
  const collapse = page.getByLabel('Collapse workspace', { exact: true });
  for (const width of [1200, 980]) {
    await page.setViewportSize({ width, height: 400 });
    if (width === 980) await open.click();
    await prompt.waitFor();
    const toggle = width === 980 ? collapse : open;
    await toggle.waitFor();
    // Sample after the pane animation and the terminal refresh have both settled.
    await page.waitForTimeout(1200);
    const box = await prompt.boundingBox();
    const controls = await toggle.boundingBox();
    assert.ok(box && controls && box.width > 0 && box.y >= 0 && box.y + box.height <= 40);
    assert.ok(box.x + box.width <= controls.x - 28, 'pinned message overlaps title controls');
  }
  const label = await prompt.getAttribute('aria-label');
  assert.match(label, /panel (first|second payload|third)$/);
  await prompt.click();
  await page.waitForFunction(previous => ![...document.querySelectorAll('[aria-label]')]
    .some(node => node.getAttribute('aria-label') === previous), label);
  await collapse.click();
  await page.setViewportSize(original);
  console.log('Pinned prompt clears the controls at 1200 and 980. Verified jump to message.');
}

async function exercise(context, { origin, ticket, checkNew, checkPrompt }) {
  const page = await context.newPage();
  const rateLimited = [];
  const { requests, counts } = observe(page, rateLimited);
  const chat = `${origin}/v1/panel/#/chat`;
  await page.goto(`${origin}/v1/panel/`);
  await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
  await page.getByText('Pair with ticket').click();
  await page.getByText('Pair this browser with Aleph').waitFor({ state: 'hidden' });
  await page.goto(chat);
  await hero(page).waitFor();
  await message(page).fill('panel first');
  await send(page);
  await visible(page, 'main reply 1');
  await switchAgent(page, 'panel second ', 'explore', 'Reviewer');
  await message(page).pressSequentially('payload');
  await send(page);
  await visible(page, 'explore reply 2');
  await message(page).fill('panel third');
  await send(page);
  await visible(page, 'explore reply 3');
  if (checkPrompt) await checkPinnedPrompt(page);

  const [first, change, second, third] = requests;
  assert.equal(first.params.independent_chat, true);
  assert.equal(first.params.agent_id, 'main');
  assert.equal(first.result.agent_binding.agent_id, 'main');
  const key = first.result.session_key;
  assert.ok(key);
  assert.equal(change.params.agent_id, 'explore');
  assert.equal(change.result.agent_id, 'explore');
  assert.equal(change.params.expected_revision, first.result.agent_binding.revision);
  assert.equal(change.result.revision, change.params.expected_revision + 1);
  for (const turn of [second, third]) {
    assert.equal(turn.params.expected_revision, change.result.revision);
    assert.equal(turn.result.session_key, key);
  }
  console.log('Three turns on one chat, main then explore twice. Reads before reopening',
    { list: counts['sessions.list'], history: counts['chat.history'], thinking: counts['thinking.get'] });

  await page.getByLabel('Start new conversation', { exact: true }).click();
  await hero(page).waitFor();
  assert.equal(await message(page).inputValue(), '');
  await row(page).click();
  await visible(page, 'explore reply 3');
  const transcript = await page.locator('body').innerText();
  assert.match(transcript, /panel first\s+Aleph\s+main reply 1/);
  assert.match(transcript, /panel second payload\s+@explore\s+explore reply 2/);
  assert.match(transcript, /panel third\s+@explore\s+explore reply 3/);
  const [file] = await Promise.all([
    page.waitForEvent('download'), page.getByLabel('Download Markdown', { exact: true }).click(),
  ]);
  assert.match(file.suggestedFilename(), /\.md$/);
  const markdown = fs.readFileSync(await file.path(), 'utf8');
  const bodies = markdown.split('\n## ').slice(1).map(section => section.slice(section.indexOf('\n')).trim());
  assert.deepEqual(bodies, ['panel first', 'main reply 1', 'panel second payload', 'explore reply 2',
    'panel third', 'explore reply 3']);
  console.log('Reopened chat with original authors. Verified six downloaded Markdown sections.');

  const peer = await context.newPage();
  const { requests: other, counts: peerCounts } = observe(peer, rateLimited);
  await peer.goto(chat);
  await row(peer).click();
  await visible(peer, 'explore reply 3');
  await message(page).fill('stale draft');
  await switchAgent(peer, 'peer ', 'main', 'Main Agent');
  await send(page);
  await visible(page, 'Confirm agent @main');
  await message(page).press('Enter');
  assert.equal(await message(page).inputValue(), 'stale draft');
  assert.deepEqual(requests.map(r => r.method), ['chat.send', 'chat.switch_agent', 'chat.send', 'chat.send',
    'session.export_html', 'chat.send']);
  assert.equal(requests[4].params.format, 'markdown');
  assert.equal(requests[5].error.data.reason, 'conflict');
  assert.equal(requests[5].params.expected_revision, change.result.revision);
  assert.deepEqual(other.map(r => r.method), ['chat.switch_agent']);
  assert.equal(other[0].result.agent_id, 'main');
  assert.equal(other[0].result.revision, change.result.revision + 1);
  for (const request of [...requests.slice(1), ...other]) assert.equal(request.params.session_key, key);
  console.log('Second client switched to main. Stale send refused and draft retained.');

  if (checkNew) {
    await message(peer).fill('/new');
    await send(peer);
    await peer.getByText('explore reply 3', { exact: true }).first().waitFor({ state: 'hidden' });
    assert.equal(other[1].method, 'sessions.new');
    assert.equal(other[1].params.session_key, key);
    assert.ok(other[1].result.new_session_key);
    assert.notEqual(other[1].result.new_session_key, key);
  }
  // Include the terminal refresh and reads triggered by the final navigation.
  await page.waitForTimeout(1200);
  console.log('Requests per client', JSON.stringify([counts, peerCounts]));
  assert.deepEqual(rateLimited, [], 'background requests must fit the configured Gateway limits');
}

async function run(fixture) {
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const publicKey = new X509Certificate(fixture.certificate).publicKey;
  const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({
    headless: true, executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH,
    args: [`--ignore-certificate-errors-spki-list=${spki}`],
  });
  try {
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1280, height: 850 } });
    context.setDefaultTimeout(12000);
    await exercise(context, fixture);
  } finally {
    await browser.close();
  }
}

run(JSON.parse(fs.readFileSync(0, 'utf8'))).catch(error => { console.error(error); process.exitCode = 1; });
