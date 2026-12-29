// Drives the TSX Chat module in Chrome over Web v1 against the isolated
// Gateway started by run.py. Line protocol with run.py: printing
// RESTART_GATEWAY makes it restart the Gateway and answer one line on stdin,
// a fresh pairing ticket (Web cookie bindings live in Gateway memory, so the
// browser pairs again after a restart: design §7a B2).
const assert = require('node:assert/strict');
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const path = require('node:path');
const readline = require('node:readline');
const { chromium } = require('playwright');

const HEADER_BYTES = 4;

/** One Web v1 binary message: 4-byte big-endian length, then UTF-8 JSON. */
function decode(payload) {
  if (typeof payload === 'string') return null;
  const bytes = Buffer.from(payload);
  if (bytes.length < HEADER_BYTES) return null;
  const length = bytes.readUInt32BE(0);
  if (bytes.length !== HEADER_BYTES + length) return null;
  try {
    return JSON.parse(bytes.subarray(HEADER_BYTES).toString('utf8'));
  } catch {
    return null;
  }
}

/** Every frame on every socket the page opens, in order. */
function recordFrames(page) {
  const frames = [];
  page.on('websocket', (socket) => {
    socket.on('framesent', ({ payload }) => frames.push({ dir: 'sent', frame: decode(payload) }));
    socket.on('framereceived', ({ payload }) => frames.push({ dir: 'received', frame: decode(payload) }));
  });
  return frames;
}

const sentMethods = (frames, from = 0) =>
  frames.slice(from).filter((f) => f.dir === 'sent' && f.frame).map((f) => f.frame.method);

/** Topics of id-less frames the Gateway pushed (stream.* use their method). */
const pushedTopics = (frames, from = 0) =>
  frames.slice(from)
    .filter((f) => f.dir === 'received' && f.frame && f.frame.method && f.frame.id === undefined)
    .map((f) => (f.frame.method === 'event' ? f.frame.params.topic : f.frame.method));

function count(list) {
  const counts = {};
  for (const item of list) counts[item] = (counts[item] || 0) + 1;
  return counts;
}

async function waitFor(predicate, timeout, what) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const result = await predicate();
    if (result) return result;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`timed out waiting for ${what}`);
}

/** Pairs, then waits for `ready` (the active tab's content). */
async function pair(page, ticket, ready) {
  await page.getByText('Pair this browser with Aleph').waitFor({ timeout: 30000 });
  await page.getByPlaceholder('Pairing ticket or device token').fill(ticket);
  await page.getByText('Pair with ticket').click();
  await ready();
}

/** Open a conversation from the history list in the Chat sidebar. */
async function openSession(page, labelToOpen) {
  const history = new URL(page.url());
  history.hash = '/chat';
  await page.goto(history.href);
  const row = labelToOpen
    ? page.getByLabel(labelToOpen, { exact: true })
    : page.locator('[aria-label^="Open chat "]').first();
  await row.waitFor({ timeout: 15000 });
  const label = await row.getAttribute('aria-label');
  await row.click();
  return label;
}

async function rowInViewport(row, viewport) {
  if (await row.count() === 0) return null;
  const [box, clip] = await Promise.all([row.boundingBox(), viewport.boundingBox()]);
  if (!box || !clip) return null;
  const centerY = box.y + box.height / 2;
  return centerY >= clip.y && centerY <= clip.y + clip.height ? box : null;
}

async function verifyRestoration(page, context, frames, fixture, step, shot) {
  const composer = page.getByPlaceholder('Message Aleph', { exact: true });
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const user = page.getByText(/desktophello/i).last();
  await user.waitFor();
  await page.getByRole('button', { name: 'Copy message', exact: true }).first().click();
  assert.match(await page.evaluate(() => navigator.clipboard.readText()), /desktophello/i);
  step('message_copied_to_system_clipboard');

  let start = frames.length;
  await composer.fill(fixture.restoration.hold_prompt);
  await composer.press('Enter');
  await page.getByRole('button', { name: 'Stop', exact: true }).waitFor({ timeout: 10000 });
  const draft = 'Keep this queued text for editing';
  try {
    await composer.fill(draft);
    await page.getByRole('button', { name: 'Queue follow-up', exact: true }).click({ timeout: 8000 });
    await page.getByRole('button', { name: 'Edit draft', exact: true }).click({ timeout: 8000 });
    await waitFor(() => composer.inputValue().then(value => value === draft), 8000, 'recovered draft in composer');
    await waitFor(() => sentMethods(frames, start).includes('chat.queue.recovery.ack'), 5000, 'recovery acknowledgment');
    const queueMethods = count(sentMethods(frames, start).filter(method => method?.startsWith('chat.queue.')));
    assert.deepEqual(queueMethods, { 'chat.queue.withdraw': 1, 'chat.queue.recovery.read': 1, 'chat.queue.recovery.ack': 1 });
    await page.screenshot({ path: shot('recovered-draft') });
    step('recovered_waiting_draft', { queue_rpc_count: queueMethods });
  } finally {
    await fs.writeFile(fixture.restoration.release, 'seen');
  }
  await waitFor(() => pushedTopics(frames, start).includes('stream.run_complete'), 30000, 'held run finished');
  assert.equal(await composer.inputValue(), draft);
  await composer.fill('');
  start = frames.length;
  await page.getByRole('button', { name: 'Team chats', exact: true }).click();
  try {
    await page.getByRole('checkbox', { name: 'QA Reviewer', exact: true }).click({ timeout: 10000 });
  } catch (error) {
    const request = frames.slice(start).find((f) => f.dir === 'sent' && f.frame?.method === 'agents.list');
    const roster = frames.slice(start).find((f) => f.dir === 'received' && f.frame?.id === request?.frame?.id);
    step('roster_picker_unavailable', { count: roster?.frame?.result?.agents?.length, code: roster?.frame?.error?.code });
    await page.screenshot({ path: shot('roster-picker-unavailable') });
    throw error;
  }
  await page.getByPlaceholder('Group name (optional)', { exact: true }).fill('Chat QA group');
  start = frames.length;
  await page.getByRole('button', { name: 'Create group chat', exact: true }).click();
  await waitFor(() => sentMethods(frames, start).includes('teams.chat.history'), 15000, 'new team history');
  const sent = frames.slice(start).find(({ dir, frame }) => dir === 'sent' && frame?.method === 'teams.create_from_roster').frame;
  assert.equal(sent.params.leader_id, 'main');
  assert.deepEqual(sent.params.member_ids, ['qa-reviewer']);
  const result = frames.slice(start).find(({ dir, frame }) => dir === 'received' && frame?.id === sent.id)?.frame.result;
  assert.equal(typeof result?.team_id, 'string');
  await page.getByText('Chat QA group', { exact: true }).first().waitFor();
  await page.screenshot({ path: shot('new-group') });
  step('roster_created_in_core', { team_id: result.team_id });

  const beforeTeamRun = frames.length;
  await page.getByPlaceholder('Message team', { exact: true }).fill('Measure team model usage');
  await page.getByText('Send to team', { exact: true }).click();
  await page.getByText(fixture.reply, { exact: true }).first().waitFor({ timeout: 30000 });
  await page.getByText('Stop team reply', { exact: true }).waitFor({ state: 'hidden' });
  assert.ok(sentMethods(frames, beforeTeamRun).includes('teams.chat.send'));
  await page.evaluate(() => { location.hash = '#/dashboard/usage'; });
  await page.getByText('Per-Team Token Usage', { exact: true }).waitFor();
  await page.getByLabel('Team', { exact: true }).click();
  await page.getByText('Chat QA group', { exact: true }).last().click();
  await page.getByLabel('Usage scope', { exact: true }).click();
  await page.getByText('Team runs', { exact: true }).click();

  const teamReport = () => {
    const query = frames.slice(beforeTeamRun).find(({ dir, frame }) => dir === 'sent' &&
      frame?.method === 'teams.usage' && frame.params?.team_id === result.team_id && frame.params?.mode === 'team_runs');
    return query ? frames.find(({ dir, frame }) => dir === 'received' && frame?.id === query.frame.id)?.frame : undefined;
  };
  await waitFor(teamReport, 10000, 'team usage report over Web v1');
  const usage = teamReport()?.result;
  assert.ok(usage?.total.call_count > 0, JSON.stringify(teamReport()));
  const { total } = usage;
  assert.equal(total.input_tokens, total.call_count * 100);
  assert.equal(total.output_tokens, total.call_count * 12);
  assert.equal(total.context_tokens, total.call_count * 112);
  assert.equal(total.cost.unpriced_calls, total.call_count);
  assert.equal(total.cost.usd, undefined);
  assert.ok(usage.by_model.every((row) => row.provider === 'qa-s3' &&
    row.dispatched_model === 'qa-s3-model' && row.reported_model === 'qa-s3-model'));
  await page.getByText(/qa-s3.*qa-s3-model/).first().waitFor();
  await page.screenshot({ path: shot('team-usage') });
  step('team_usage_over_web', { team_id: result.team_id, calls: total.call_count, context_tokens: total.context_tokens });
}

async function run(fixturePath) {
  const fixture = JSON.parse(await fs.readFile(fixturePath, 'utf8'));
  assert.equal(new URL(fixture.origin).hostname, '127.0.0.1');
  const lines = readline.createInterface({ input: process.stdin })[Symbol.asyncIterator]();
  const publicKey = new X509Certificate(fixture.certificate).publicKey;
  const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({
    executablePath: process.env.ALEPH_BROWSER_LIVE_CHROME_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`],
  });
  const report = { console: [], steps: [] };
  const shot = (name) => path.join(fixture.out, `web-${name}.png`);
  const step = (name, detail = {}) => {
    report.steps.push({ name, ...detail });
    console.log(`step ${name}`);
  };
  try {
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1100, height: 760 } });
    const page = await context.newPage();
    page.on('console', (message) => {
      if (message.type() === 'error' || message.type() === 'warning') {
        report.console.push(`${message.type()}: ${message.text()}`);
      }
    });
    const frames = recordFrames(page);

    // 1. Pair with the transcript presentation negotiated alongside live events.
    await page.goto(`${fixture.origin}/v1/panel/`);
    await pair(page, fixture.ticket, () => page.getByText('Pair this browser with Aleph').waitFor({ state: 'hidden', timeout: 30000 }));
    await waitFor(() => frames.some((f) => f.dir === 'received' && f.frame?.id === 1), 10000, 'hello reply');
    const hello = frames.find((f) => f.dir === 'received' && f.frame?.id === 1).frame;
    for (const feature of ['chat_transcript', 'live_events']) {
      assert.ok(hello.result.features.includes(feature), `Gateway hello lacks ${feature}`);
    }
    step('paired_live_events_granted', { features: hello.result.features, subject: hello.result.subject });

    // 2. The session the desktop shell created: same subject, same transcript.
    // A configured system IME may transform the initial key sequence, but the
    // fixture's final ASCII marker survives composition. Reopen the exact row later.
    const desktopMarker = fixture.desktop_marker;
    assert.match(desktopMarker, /^[a-z]+$/);
    const row = await openSession(page);
    const viewport = page.getByTestId('chat-transcript');
    const jump = page.getByRole('button', { name: /^Jump to bottom(?:\s|$)/ });
    const desktopRow = viewport.getByText(new RegExp(`${desktopMarker}$`)).first();
    await desktopRow.waitFor({ timeout: 15000 });
    const desktopMessage = await desktopRow.innerText();
    const historyRequests = (from = 0) => frames.slice(from)
      .filter((f) => f.dir === 'sent' && f.frame?.method === 'chat.history')
      .map((f) => f.frame.params);
    const originalKey = historyRequests()[0]?.session_key;
    assert.ok(originalKey, 'initial Chat read had no selected session key');
    const reply = () => page.getByText(fixture.reply).first();
    await reply().waitFor({ timeout: 15000 });
    const copies = await viewport.getByText(desktopMessage, { exact: true }).count();
    assert.equal(copies, 1, `the desktop message reached Core ${copies} times`);
    await page.screenshot({ path: shot('history') });
    step('cross_surface_history', { row, desktop_message_copies: copies });
    if (fixture.continuity) {
      const oldest = page.getByText(fixture.oldest_marker, { exact: true });
      assert.equal(await oldest.count(), 0, 'oldest marker already appears in the tail');
      const pager = page.getByText('Load older messages', { exact: true });
      await pager.waitFor();
      const tail = await viewport.boundingBox();
      assert.ok(tail && tail.width > 0 && tail.height > 0, 'Chat transcript viewport is not visible');
      await page.mouse.move(tail.x + tail.width / 2, tail.y + tail.height / 2);
      const anchor = page.getByText(fixture.first_tail_marker, { exact: true });
      for (let attempt = 0; attempt < 12 && !(await rowInViewport(anchor, viewport)); attempt++) {
        await page.mouse.wheel(0, -5000);
        await page.waitForTimeout(250);
      }
      await page.mouse.wheel(0, -5000);
      await page.waitForTimeout(250);
      const bounds = await rowInViewport(anchor, viewport);
      assert.ok(bounds, 'the first row of the loaded tail never reached the viewport');
      await page.screenshot({ path: shot('before-prepend') });
      const beforePrepend = frames.length;
      await pager.click();
      // The page result lives in the scrolling header, above the preserved row.
      const pageEnd = viewport.getByText('No earlier messages', { exact: true });
      await pageEnd.waitFor({ state: 'attached', timeout: 15000 });
      const request = historyRequests(beforePrepend)[0];
      assert.equal(request?.session_key, originalKey);
      assert.ok(request?.scrollback?.before, 'no older request crossed the actual Web bridge');
      const after = await rowInViewport(anchor, viewport);
      assert.ok(after && Math.abs(after.y - bounds.y) <= 3, `anchor moved: ${bounds.y} → ${after?.y}`);
      await page.screenshot({ path: shot('after-prepend') });
      await page.mouse.move(after.x + after.width / 2, after.y + after.height / 2);
      for (let attempt = 0; attempt < 12 && !(await rowInViewport(oldest, viewport)); attempt++) {
        await page.mouse.wheel(0, -5000);
        await page.waitForTimeout(250);
      }
      assert.ok(await rowInViewport(oldest, viewport), 'oldest fixture row was not rendered inside the viewport');
      assert.ok(await rowInViewport(pageEnd, viewport), 'page end was not visible at the top of the transcript');
      await page.screenshot({ path: shot('oldest-marker') });
      step('web_prepend_preserves_anchor', { session_key: originalKey, anchor: fixture.first_tail_marker, before_y: bounds.y, after_y: after.y });
      await jump.click();
      await jump.waitFor({ state: 'hidden' });
      await reply().waitFor();
      step('browser_jumps_back_to_transcript_tail');
    }
    if (fixture.rich) {
      const detailCall = frames.find((f) => f.dir === 'sent' && f.frame?.method === 'chat.transcript_details');
      const detail = frames.find((f) => f.dir === 'received' && f.frame?.id === detailCall?.frame?.id)?.frame;
      const historyCall = frames.find((f) => f.dir === 'sent' && f.frame?.method === 'chat.history');
      const history = frames.find((f) => f.dir === 'received' && f.frame?.id === historyCall?.frame?.id)?.frame;
      step('rich_gateway_summary', {
        history: history?.result?.messages?.map((message) => ({
          role: message.role, has_run: Boolean(message.run_id),
          rich_reply: message.content.includes('S3 transcript callout'),
        })),
        replay: detail?.result?.runs?.map((run) => run.tools.map((tool) => ({
          kind: tool.change.kind, diff: Boolean(tool.change.presentation),
        }))),
      });
      await page.getByText('S3 transcript callout', { exact: true }).first().waitFor();
      await page.getByLabel('Mermaid flowchart: S3 Start, S3 Finish').first().waitFor();
      await page.getByText('https://example.com/s3-transcript', { exact: true }).first().waitFor();
      await viewport.getByText('变更摘要', { exact: true }).first().waitFor();
      await viewport.getByText('写入', { exact: true }).first().waitFor();
      const language = viewport.getByText('typescript', { exact: true }).first();
      await language.waitFor();
      await page.emulateMedia({ colorScheme: 'light' });
      await page.screenshot({ path: shot('rich-markdown') });
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      const from = await viewport.getByText('review.ts', { exact: true }).first().boundingBox();
      const to = await viewport.getByText('检查完成。', { exact: true }).first().boundingBox();
      await page.mouse.move(from.x + 1, from.y + from.height / 2);
      await page.mouse.down();
      await page.mouse.move(to.x + to.width - 1, to.y + to.height / 2, { steps: 15 });
      await page.mouse.up();
      await page.keyboard.press('ControlOrMeta+c');
      const selection = await page.evaluate(() => navigator.clipboard.readText());
      assert.match(selection, /review\.ts[\s\S]*const ready = true;[\s\S]*检查完成/);
      assert.doesNotMatch(selection, /typescript/);
      await page.evaluate(() => window.getSelection()?.removeAllRanges());
      step('code_selection_excludes_language_label');
      const diagram = viewport.getByTestId('chat-diagram').first();
      const diagramBackground = () => diagram.evaluate(node => getComputedStyle(node).backgroundColor);
      const light = await diagramBackground();
      await page.emulateMedia({ colorScheme: 'dark' });
      await waitFor(async () => (await diagramBackground()) !== light, 5000, 'diagram follows system theme');
      await page.screenshot({ path: shot('rich-markdown-dark') });
      const changeFont = async value => {
        const input = page.getByPlaceholder('Message Aleph', { exact: true });
        await input.fill('/config font desktop ' + value);
        await input.press('Enter');
      };
      const face = () => language.evaluate(node => getComputedStyle(node).fontFamily);
      const originalFace = await face();
      await changeFont('family "Georgia"');
      await waitFor(async () => /Georgia/i.test(await face()), 5000, 'custom chat font').catch(async error => {
        await page.screenshot({ path: shot('font-failure') });
        throw new Error(`${error.message}: ${originalFace} -> ${await face()}, body ${await page.evaluate(() => getComputedStyle(document.body).fontFamily)}`);
      });
      await page.setViewportSize({ width: 390, height: 844 });
      await language.evaluate(node => node.scrollIntoView({ block: 'center' }));
      assert.ok((await language.boundingBox()).width > 16, 'visible code language at 390 px');
      await page.screenshot({ path: shot('rich-markdown-compact') });
      await page.emulateMedia({ colorScheme: null });
      await page.setViewportSize({ width: 1100, height: 760 });
      await changeFont('reset');
      await waitFor(async () => (await face()) === originalFace, 5000, 'restore system font');
      await page.getByLabel(`Expand Write · ${fixture.file}`, { exact: true }).click();
      await page.getByText('s3 original line', { exact: true }).first().waitFor();
      await page.getByLabel(`Collapse Write · ${fixture.file}`, { exact: true }).click();
      const editCard = page.getByLabel(`Expand Edit · ${fixture.file}`, { exact: true });
      await editCard.scrollIntoViewIfNeeded();
      const background = (card) => card.evaluate((node) => getComputedStyle(node).backgroundColor);
      await page.mouse.move(0, 0);
      const restingBackground = await background(editCard);
      await editCard.hover();
      await waitFor(async () => (await background(editCard)) !== restingBackground, 3000, 'tool hover highlight');
      await editCard.click();
      await page.getByText('s3 edited line', { exact: true }).first().waitFor();
      const launcher = page.getByText('Open full screen', { exact: true });
      await launcher.click();
      await page.getByText('Close reader', { exact: true }).waitFor();
      await page.screenshot({ path: shot('rich-diff') });
      await page.keyboard.press('Escape');
      await launcher.waitFor();
      const launcherElement = await launcher.elementHandle();
      const restoredFocus = await page.waitForFunction((el) => el.contains(document.activeElement) ||
        (document.activeElement !== document.body && document.activeElement?.contains(el)),
      launcherElement, { timeout: 1500 }).then(() => true, () => false);
      await page.getByLabel(`Collapse Edit · ${fixture.file}`, { exact: true }).click();
      const workspaceStart = performance.now();
      const workspaceFrame = frames.length;
      const { openChatViewPicker } = require('../nsh_s2_shell/workspace-benchmark.cjs');
      const picker = await openChatViewPicker(page);
      const contextChoice = picker.getByRole('button', { name: 'Context', exact: true });
      const refreshContext = page.getByRole('button', { name: 'Refresh Context', exact: true });
      // Wait for the opening spring before measuring the position of the choice.
      const pane = await page.getByTestId('panel-workspace-pane').elementHandle();
      await page.waitForFunction(element => {
        const width = element.getBoundingClientRect().width;
        if (element.lastWidth === undefined || Math.abs(width - element.lastWidth) >= 1) {
          element.lastWidth = width;
          element.lastResize = performance.now();
        }
        return width > 0 && performance.now() - element.lastResize > 150;
      }, pane, { timeout: 5000 });
      const recordContext = async (name) => {
        // Preserve the trace format when the selected view replaces the picker.
        const active = await refreshContext.isVisible().catch(() => false);
        const control = active ? page.getByTestId('workspace-title') : contextChoice;
        const tabs = await control.evaluateAll((elements, selected) => elements.map(element => {
          const { x, y, width, height } = element.getBoundingClientRect();
          return { x, y, width, height, selected: String(selected) };
        }), active).catch(() => []);
        step(name, {
          elapsed_ms: Math.round(performance.now() - workspaceStart), tabs,
          requests: sentMethods(frames, workspaceFrame).filter(method => method === 'context.breakdown').length,
        });
      };
      await recordContext('context_before_click');
      try {
        await contextChoice.click();
        await picker.waitFor({ state: 'hidden' });
      } finally {
        await recordContext('context_after_click');
      }
      const tokens = fixture.desktop_turn_tokens;
      const lastTurnUsage = new RegExp(`^(Last completed turn · ${tokens} tokens|最近完成的回合累计 · ${tokens} 个 token)$`);
      try {
        await page.getByText(lastTurnUsage).waitFor();
      } catch (error) {
        await recordContext('context_at_timeout');
        step('turn_usage_timeout', {
          context_requested: sentMethods(frames, workspaceFrame).includes('context.breakdown'),
          context_visible: await refreshContext.isVisible().catch(() => false),
        });
        await page.screenshot({ path: shot('rich-usage-failure') }).catch(() => {});
        throw error;
      }
      await recordContext('context_usage_visible');
      step('desktop_turn_usage_replayed_over_web', { turn_tokens: tokens });
      if (fixture.continuity) {
        await page.getByText('No request measured yet.', { exact: true }).waitFor();
      } else {
        await page.getByText(/System Prompt · [0-9]+ bytes sent/).waitFor();
        await page.getByText(/Tool schemas · [0-9]+ bytes/).waitFor();
      }
      await page.screenshot({ path: shot('rich-context') });
      await page.getByRole('button', { name: 'Close workspace', exact: true }).click();
      await page.getByTestId('panel-workspace-pane').waitFor({ state: 'hidden' });
      if (!fixture.continuity) {
        await page.setViewportSize({ width: 1100, height: 480 });
        const transcript = await viewport.boundingBox();
        assert.ok(transcript && transcript.width > 0 && transcript.height > 0, 'no visible transcript after resize');
        await page.mouse.move(transcript.x + transcript.width / 2, transcript.y + transcript.height / 2);
        await page.mouse.wheel(0, -2000);
        try {
          await jump.waitFor({ timeout: 10000 });
        } catch (error) {
          await page.screenshot({ path: shot('rich-scroll-failure') });
          throw error;
        }
        await jump.click();
        await jump.waitFor({ state: 'hidden', timeout: 10000 });
        await page.setViewportSize({ width: 1100, height: 760 });
        step('browser_jumps_back_to_transcript_tail');
      }
      for (const method of ['trace.tool_output', 'chat.transcript_details', 'context.breakdown']) {
        assert.ok(sentMethods(frames).includes(method), `${method} was not called`);
      }
      assert.ok(restoredFocus, 'Escape did not return keyboard focus to the reader launcher');
      step('rich_desktop_history_in_web', { restored_focus: restoredFocus, hover_highlight: true });
    }

    if (fixture.restoration) {
      await verifyRestoration(page, context, frames, fixture, step, shot);
      report.ok = true;
      return;
    }

    // 3. Return while an input method composes does not send.
    const composer = page.getByPlaceholder('Message Aleph', { exact: true });
    try {
      await composer.click({ timeout: 15000 });
    } catch (error) {
      await page.screenshot({ path: shot('composer-unavailable') });
      throw error;
    }
    const cdp = await context.newCDPSession(page);
    const beforeIme = frames.length;
    await cdp.send('Input.imeSetComposition', { text: 'nihao', selectionStart: 5, selectionEnd: 5 });
    await page.waitForTimeout(300);
    await page.keyboard.press('Enter');
    await page.waitForTimeout(1500);
    const imeSent = sentMethods(frames, beforeIme).filter((m) => m === 'chat.send').length;
    await page.screenshot({ path: shot('ime-composing') });
    assert.equal(imeSent, 0, 'Return during a composition sent the message');
    // Commit the candidate the way an input method does.
    await cdp.send('Input.insertText', { text: '你好' });
    await page.waitForTimeout(300);
    const committed = await composer.inputValue();
    assert.equal(committed.trim(), '你好', `composer holds ${JSON.stringify(committed)}`);
    step('ime_return_does_not_send', { committed });

    // 4. Return sends; the reply streams in as live frames and lands in history.
    const beforeSend = frames.length;
    await composer.press('Enter');
    await waitFor(() => sentMethods(frames, beforeSend).includes('chat.send'), 10000, 'chat.send');
    const sendFrame = frames.slice(beforeSend).find((f) => f.dir === 'sent' && f.frame?.method === 'chat.send').frame;
    assert.equal(typeof sendFrame.params.idempotency_key, 'string');
    // Plain chat preserves the entire draft, including any newline left by CDP.
    assert.equal(sendFrame.params.message, committed);
    if (fixture.live_tool) {
      const live = fixture.live_tool;
      const proseBefore = page.getByText(live.before, { exact: true });
      const card = page.getByLabel(`Expand Write · ${live.file}`, { exact: true });
      const proseAfter = page.getByText(live.after, { exact: true });
      await proseBefore.waitFor({ timeout: 15000 });
      await card.waitFor({ timeout: 15000 });
      await proseAfter.waitFor({ timeout: 15000 });
      // Virtual-list slots may be recycled out of DOM order. Check the visible layout.
      const [first, tool, last] = await Promise.all([proseBefore, card, proseAfter].map((item) => item.boundingBox()));
      assert.ok(first && tool && last && first.y < tool.y && tool.y < last.y,
        `unexpected live layout: ${JSON.stringify({ first, tool, last })}`);
      assert.match(await card.innerText(), /Done/);
      assert.ok(await page.getByRole('button', { name: 'Stop', exact: true }).isVisible());
      const liveTopics = count(pushedTopics(frames, beforeSend));
      assert.ok(liveTopics['stream.chat_tool'] >= 2, 'missing live tool start or finish');
      assert.ok(!liveTopics['stream.run_complete']);
      await page.screenshot({ path: shot('live-tool-order') });
      step('live_text_tool_text_before_completion', { chat_tool_frames: liveTopics['stream.chat_tool'] });
      await fs.writeFile(live.release, 'seen');
    }
    await waitFor(() => pushedTopics(frames, beforeSend).includes('stream.run_complete'), 30000, 'run_complete');
    await (fixture.live_tool ? page.getByText(fixture.live_tool.after).first() : reply()).waitFor({ timeout: 15000 });
    await page.getByRole('button', { name: 'Stop', exact: true }).waitFor({ state: 'hidden' });
    const topics = count(pushedTopics(frames, beforeSend));
    assert.ok(topics['stream.response_chunk'] >= 1, `no chunks: ${JSON.stringify(topics)}`);
    assert.ok(topics['stream.run_accepted'] >= 1, `no run_accepted: ${JSON.stringify(topics)}`);
    // Only the narrowed v1 topics reach the browser.
    const allowed = new Set(['stream.run_accepted', 'stream.response_chunk', 'stream.run_complete',
      'stream.run_error', 'stream.chat_tool', 'stream.session_updated', 'stream.context_gauge',
      'stream.agent_trace', 'stream.running_set_changed', 'stream.session_receipt_changed', 'connection.warning']);
    if (topics['stream.model_resolved']) {
      const pushed = frames.slice(beforeSend).filter(({ dir }) => dir === 'received').map(({ frame }) => frame);
      const accepted = new Set(pushed.filter(f => f?.method === 'stream.run_accepted').map(f => f.params.run_id));
      const resolved = pushed.filter(f => f?.method === 'stream.model_resolved');
      assert.equal(resolved.length, topics['stream.model_resolved']);
      for (const { params } of resolved) {
        assert.ok(params.run_id && accepted.has(params.run_id), 'model resolution belongs to an accepted run');
        assert.equal(params.model_info?.provider, 'qa-s3');
        assert.equal(params.model_info.model, 'qa-s3-model');
      }
      allowed.add('stream.model_resolved');
    }
    const stray = Object.keys(topics).filter((topic) => !allowed.has(topic));
    assert.deepEqual(stray, []);
    await page.screenshot({ path: shot('streamed') });
    step('send_streams_and_completes', {
      topics,
      methods_after_send: count(sentMethods(frames, beforeSend)),
      idempotency_key_present: true,
    });

    // 5. Stop: the scripted provider can finish in under a second, so this
    // records whether Stop could be pressed in time; it is not asserted.
    const beforeStop = frames.length;
    await composer.fill('Stop probe');
    await composer.press('Enter');
    let stopOutcome = 'run_finished_before_stop';
    try {
      await page.getByRole('button', { name: 'Stop', exact: true }).click({ timeout: 1500 });
      stopOutcome = 'stop_pressed';
    } catch {
      // Already finished.
    }
    await waitFor(
      () => pushedTopics(frames, beforeStop).some((t) => t === 'stream.run_complete' || t === 'stream.run_error'),
      30000, 'second run end',
    );
    const abortReply = frames.slice(beforeStop).find((f) => f.dir === 'sent' && f.frame?.method === 'chat.abort');
    step('stop_probe', {
      outcome: stopOutcome,
      abort_sent: Boolean(abortReply),
      topics: count(pushedTopics(frames, beforeStop)),
    });

    // 6. Gateway restart: the socket drops, Reconnect lands on pairing (the
    // cookie binding was in the old Gateway's memory), pairing again brings
    // the transcript back from disk.
    const sendsBeforeRestart = sentMethods(frames).filter((method) => method === 'chat.send').length;
    console.log('RESTART_GATEWAY');
    const next = await lines.next();
    assert.ok(!next.done && next.value.startsWith('aleph-bt-'), 'run.py sent no ticket');
    await page.getByText('Disconnected from Aleph').waitFor({ timeout: 60000 });
    await page.screenshot({ path: shot('disconnected') });
    const beforeReconnect = frames.length;
    await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
    // The layout kept Chat active: the composer shows once connected.
    await pair(page, next.value.trim(), () => composer.waitFor({ timeout: 30000 }));
    let selectedKey = null;
    if (fixture.continuity) {
      await waitFor(() => historyRequests(beforeReconnect).length > 0,
        15000, 'selected conversation history after reconnect');
      selectedKey = historyRequests(beforeReconnect)[0].session_key;
      assert.equal(selectedKey, originalKey, 'reconnect read did not restore the selected conversation');
    } else {
      await openSession(page, row);
      await waitFor(() => historyRequests(beforeReconnect).some((request) => request.session_key === originalKey),
        15000, 'original session history after reconnect');
      selectedKey = originalKey;
    }
    const recoveredHistory = await waitFor(() => {
      const request = frames.slice(beforeReconnect).find((f) => f.dir === 'sent' &&
        f.frame?.method === 'chat.history' && f.frame.params.session_key === selectedKey);
      return frames.slice(beforeReconnect).find((f) => f.dir === 'received' &&
        f.frame?.id === request?.frame?.id && Array.isArray(f.frame.result?.messages))?.frame.result.messages;
    }, 15000, 'committed conversation after reconnect');
    assert.equal(recoveredHistory.filter((message) => message.role === 'user' && message.content === desktopMessage).length, 1,
      'reconnected history did not restore the desktop message exactly once');
    await page.getByText(committed.trim(), { exact: true }).first().waitFor({ timeout: 15000 });
    assert.equal(sentMethods(frames).filter((method) => method === 'chat.send').length, sendsBeforeRestart,
      'restart or reconnect created an extra user send');
    assert.equal(await page.getByText(committed.trim(), { exact: true }).count(), 1,
      'reconnect duplicated the committed user row');
    if (fixture.live_tool) {
      await page.getByLabel(`Expand Write · ${fixture.live_tool.file}`, { exact: true }).waitFor({ timeout: 15000 });
    }
    await page.screenshot({ path: shot('after-restart') });
    step('gateway_restart_repair_restores_history', {
      continuity: Boolean(fixture.continuity), selected_session_key: selectedKey,
    });
    report.ok = true;
  } finally {
    await browser.close();
    await fs.writeFile(path.join(fixture.out, 'web-report.json'), `${JSON.stringify(report, null, 2)}\n`);
  }
}

run(process.argv[2]).then(
  () => process.exit(0),
  (error) => {
    console.error(error);
    process.exit(1);
  },
);
