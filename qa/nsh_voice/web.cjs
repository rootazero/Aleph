// Drive the packaged Panel, not its callbacks. Pairing and TLS pinning follow S3 web-chat.cjs.
const { createHash, X509Certificate } = require('node:crypto');
const fs = require('node:fs/promises');
const { performance } = require('node:perf_hooks');
const { setTimeout: sleep } = require('node:timers/promises');
const { TRANSCRIBE, SYNTHESIZE, CANCEL, FORBIDDEN, MAX_PCM, observe, requests, replies, runEvents, traffic, stats } = require('./wire.cjs');

class Check extends Error {}
function check(condition, name) {
  if (!condition) throw new Check(name);
}

async function until(read, name, ms = 30000) {
  const deadline = performance.now() + ms;
  while (performance.now() < deadline) {
    const result = await read();
    if (result) return result;
    await sleep(40);
  }
  throw new Check(name);
}

function instrument({ bypassSyntheticSignalProcessing }) {
  const socketPath = '/v1/ws';
  const tracks = [], sockets = [], stopStates = [];
  const trackIds = new WeakMap();
  const state = { capture: 0, captureResolved: 0, captureError: null, denied: 0, captureGraph: 0,
    workletRequested: 0, workletSettled: 0, scriptTap: 0,
    trackStops: 0, contextCloses: 0,
    playback: 0, ended: 0, stoppedEarly: 0, recognition: 0, decodedFrames: 0 };
  const activeSources = new WeakSet();
  Object.defineProperty(window, '__voiceQa', { value: {
    snapshot: () => ({ ...state, live: tracks.filter((track) => track.readyState === 'live').length,
      trackStates: tracks.map((track, index) => ({ index, state: track.readyState })), stopStates: [...stopStates] }),
    close: () => {
      const socket = sockets.findLast((s) => s.readyState === WebSocket.OPEN && new URL(s.url).pathname === socketPath);
      if (!socket) return false;
      socket.close(4001, 'fixture socket interruption');
      return true;
    },
  } });
  const originalCapture = MediaDevices.prototype.getUserMedia;
  MediaDevices.prototype.getUserMedia = async function (constraints) {
    state.capture++;
    try {
      if (bypassSyntheticSignalProcessing) {
        // Chromium suppresses the stationary limit-fixture tone with default mic processing.
        constraints = { ...constraints, audio: {
          ...constraints.audio, echoCancellation: false, noiseSuppression: false, autoGainControl: false,
        } };
      }
      const stream = await originalCapture.call(this, constraints);
      const audioTracks = stream.getAudioTracks();
      audioTracks.forEach((track, index) => trackIds.set(track, tracks.length + index));
      tracks.push(...audioTracks);
      state.captureResolved++;
      return stream;
    } catch (error) {
      const known = ['NotAllowedError', 'NotFoundError', 'NotReadableError', 'SecurityError', 'AbortError',
        'OverconstrainedError', 'NotSupportedError', 'InvalidStateError', 'TypeError', 'ReferenceError'];
      state.captureError = known.includes(error.name) ? error.name : 'other';
      if (error.name === 'NotAllowedError') state.denied++;
      throw error;
    }
  };
  const trackStop = MediaStreamTrack.prototype.stop;
  MediaStreamTrack.prototype.stop = function (...args) {
    state.trackStops++;
    const id = trackIds.get(this) ?? null;
    const before = this.readyState;
    const result = trackStop.apply(this, args);
    stopStates.push({ id, before, after: this.readyState });
    return result;
  };
  const contextClose = AudioContext.prototype.close;
  AudioContext.prototype.close = function (...args) {
    state.contextCloses++;
    return contextClose.apply(this, args);
  };
  const captureGraph = AudioContext.prototype.createMediaStreamSource;
  AudioContext.prototype.createMediaStreamSource = function (...args) {
    state.captureGraph++;
    return captureGraph.apply(this, args);
  };
  const scriptTap = AudioContext.prototype.createScriptProcessor;
  AudioContext.prototype.createScriptProcessor = function (...args) {
    state.scriptTap++;
    return scriptTap.apply(this, args);
  };
  if (typeof AudioWorklet !== 'undefined') {
    const addModule = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = async function (...args) {
      state.workletRequested++;
      try {
        return await addModule.apply(this, args);
      } finally {
        state.workletSettled++;
      }
    };
  }
  const bufferSource = AudioBufferSourceNode.prototype;
  const scheduledSource = AudioScheduledSourceNode.prototype;
  // Chromium implements start() on the buffer source itself, not just on its parent.
  const start = bufferSource.start;
  const stop = scheduledSource.stop;
  bufferSource.start = function (...args) {
    start.apply(this, args);
    state.playback++;
    state.decodedFrames += this.buffer?.length ?? 0;
    activeSources.add(this);
    void window.__voiceQaStarted();
    this.addEventListener('ended', () => { activeSources.delete(this); state.ended++; }, { capture: true, once: true });
  };
  scheduledSource.stop = function (...args) {
    stop.apply(this, args);
    if (activeSources.has(this)) state.stoppedEarly++;
  };
  const Speech = window.SpeechRecognition ?? window.webkitSpeechRecognition;
  if (Speech) {
    Speech.prototype.start = function () {
      state.recognition++;
      throw new DOMException('Browser speech is unavailable in this fixture', 'NotAllowedError');
    };
  }
  const Socket = window.WebSocket;
  window.WebSocket = class extends Socket {
    constructor(url, ...args) {
      if (new URL(url, location.href).href !== `${location.origin.replace(/^https:/, 'wss:')}${socketPath}`) {
        throw new DOMException('Fixture only permits the selected Gateway socket', 'SecurityError');
      }
      super(url, ...args);
      sockets.push(this);
    }
  };
}

const step = (page, name) => page.getByRole('button', { name, exact: typeof name === 'string' });
async function clickOpen(page, tab) {
  const row = page.getByLabel(`Open ${tab}`, { exact: true });
  const switcher = page.getByLabel('Chat tools and pages', { exact: true });
  const more = page.getByLabel('More', { exact: true });
  await row.or(switcher).or(more).first().waitFor();
  if (await row.isVisible()) {
    await row.click();
  } else {
    await (await switcher.isVisible() ? switcher : more).click();
    await page.getByLabel(`More: ${tab}`, { exact: true }).click();
  }
}
const snapshot = (page) => page.evaluate(() => window.__voiceQa.snapshot());
const sttRequest = (row) => row && typeof row.turn === 'string' && row.inputPcmBytes > 0 && !row.captureId;
const hello = (rows) => requests(rows, 'system.hello').map((req) => {
  const [reply, extra] = replies(rows, req);
  return !extra && !reply?.failed && reply?.features.includes('live_events') ? reply : null;
}).find(Boolean);
const stopVoice = (page) => step(page, 'Stop voice conversation').click();

function ownsChatAbort(request, receipt, run) {
  return !!run.session && request.run === run.run && request.runOnly && !request.sessionPresent && request.socket === run.socket &&
    receipt.id === request.id && receipt.socket === request.socket && !receipt.failed && receipt.run === run.run &&
    receipt.aborted === true && receipt.dropped === 0;
}

function cancelledChatTerminal(rows, run, abort) {
  const completed = runEvents(rows, 'stream.run_complete', run);
  const errors = runEvents(rows, 'stream.run_error', run);
  if (completed.length !== 0 || errors.length !== 1) return null;
  const terminal = errors[0];
  const abortIndex = rows.indexOf(abort);
  if (abortIndex < 0 || rows.indexOf(terminal) <= abortIndex || terminal.runErrorCode !== 'CANCELLED' ||
    (terminal.session !== undefined && terminal.session !== run.session)) {
    return null;
  }
  return { run_complete: completed.length, run_error: errors.length };
}

function chatReceipt(rows, handshake) {
  const [send, extra] = requests(rows, 'chat.send');
  const [reply, duplicate] = replies(rows, send);
  if (!handshake || send?.socket !== handshake.socket || extra || duplicate || reply?.failed || !reply?.run || !reply.session ||
      (send.sessionPresent && send.session !== reply.session)) return null;
  return { send, reply };
}

function completedChat(rows, handshake) {
  const chat = chatReceipt(rows, handshake);
  if (!chat) return null;
  const { send, reply } = chat;
  const [accepted, extraAccepted] = runEvents(rows, 'stream.run_accepted', reply);
  const [terminal, extraTerminal] = runEvents(rows, 'stream.run_complete', reply);
  // Acceptance proves the session; completion can precede the RPC reply and does not name the session.
  if (!accepted || extraAccepted || accepted.session !== reply.session || accepted.at < send.at ||
      !terminal?.final || extraTerminal || terminal.at < accepted.at || runEvents(rows, 'stream.run_error', reply).length) return null;
  return { ...chat, accepted, terminal };
}

function completedVoiceTurn(rows, handshake, fingerprint) {
  const chat = completedChat(rows, handshake);
  const [capture, extraCapture] = requests(rows, TRANSCRIBE);
  const [stt, extraStt] = replies(rows, capture);
  const [synth, extraSynth] = requests(rows, SYNTHESIZE);
  const [audio, extraAudio] = replies(rows, synth);
  if (!chat || extraCapture || extraStt || extraSynth || extraAudio || !stt?.text || stt.failed || !sttRequest(capture) ||
      capture.socket !== handshake.socket || synth?.socket !== handshake.socket ||
      !chat.send.voice || !chat.send.runOnly || chat.send.idempotencyKey !== capture.turn ||
      chat.send.text !== stt.text || chat.send.at < stt.at ||
      synth.turn !== capture.turn || synth.text !== chat.terminal.final || synth.at < Math.max(chat.terminal.at, chat.reply.at) ||
      !audio?.outputAudioBytes || audio.outputAudioFingerprint !== fingerprint || audio.failed) return null;
  return { ...chat, capture, stt, synth, audio };
}

function sampleReceipt(rows, badge, stt, send, accepted, terminal, tts, player, firstStart) {
  return {
    temperature: badge, matched_terminal: true, chat_idempotency_key_present: Boolean(send.req.idempotencyKey),
    input_pcm_bytes: stt.req.inputPcmBytes, input_pcm_sample_rate_hz: stt.req.inputSampleRate,
    input_base64_bytes: stt.req.inputAudioBytes, output_base64_bytes: tts.reply.outputAudioBytes,
    player,
    timings_ms: {
      transcribe_frame_to_reply: stt.reply.at - stt.req.at,
      stt_reply_to_run_accepted_frame: accepted.at - stt.reply.at,
      stt_reply_to_chat_send_receipt: send.reply.at - stt.reply.at,
      final_frame_to_player_start_hook: firstStart - terminal.at,
      transcribe_frame_to_player_start_hook: firstStart - stt.req.at,
    },
    wire: traffic(rows),
  };
}

function playerReceipt(before, after, firstStart, audio) {
  const decoded = after.decodedFrames - before.decodedFrames;
  check(Number.isFinite(firstStart), 'browser_player_start_timestamp');
  check(firstStart >= audio.at, 'player_hook_after_wire_reply_observation');
  check(after.playback - before.playback === 1 && decoded > 0, 'one_nonempty_source_start');
  check(after.ended - before.ended === 1, 'one_source_end');
  check(after.stoppedEarly === before.stoppedEarly, 'no_stop_before_source_end');
  check(after.recognition === 0 && after.denied === before.denied && after.live === 0, 'no_browser_speech_or_live_track_left');
  return { scheduled_starts: 1, ended: 1, decoded_frames: decoded, fixture_reply_bytes_match: true, real_audible: null };
}

async function successfulTurn(page, rows, before, playbackTimes, badge, fingerprint, handshake, timeout) {
  await until(() => completedVoiceTurn(rows(), handshake, fingerprint), 'paired_voice_stt_chat_terminal_tts', timeout);
  await until(async () => (await snapshot(page)).playback > before.playback, 'scheduled_audio_start');
  await until(async () => (await snapshot(page)).ended > before.ended, 'scheduled_source_ended');
  await until(async () => (await snapshot(page)).capture > before.capture + 1, 'rearm_after_playback');
  await stopVoice(page);
  await until(async () => (await snapshot(page)).live === 0, 'stop_releases_browser_tracks');
  const after = await snapshot(page);
  const turn = completedVoiceTurn(rows(), handshake, fingerprint);
  check(turn, 'paired_voice_stt_chat_terminal_tts_once');
  const { capture, stt, send, reply, accepted, terminal, synth, audio } = turn;
  const firstStart = playbackTimes[before.playback];
  const player = playerReceipt(before, after, firstStart, audio);
  check(!await page.getByText('Fixture voice input.', { exact: true }).isVisible() &&
    !await page.getByText('PHASE9_RUNTIME_PROOF', { exact: true }).isVisible(), 'no_transcript_or_reply_rendered_in_voice');
  return { ...sampleReceipt(rows(), badge, { req: capture, reply: stt }, { req: send, reply }, accepted, terminal,
    { req: synth, reply: audio }, player, firstStart), paired_send_chat_audio: true };
}

async function negative(page, kind, rows, wire, fixture, before, handshake) {
  const inFlight = () => until(() => fs.access(fixture.provider_inflight).then(() => true, () => false), 'provider_http_request_in_flight');
  let evidence;
  if (kind === 'permission') {
    await until(async () => (await snapshot(page)).denied === 1, 'permission_rejected_by_chromium');
    evidence = { browser_denial: 'NotAllowedError' };
  } else {
    const stt = await until(() => requests(rows(), TRANSCRIBE)[0], 'negative_transcribe_request');
    check(sttRequest(stt) && stt.socket === handshake.socket, 'negative_paired_canonical_audio_envelope');
    if (kind === 'config-only') {
      const receipt = await until(() => replies(rows(), stt)[0], 'config_only_rpc_reply');
      check(receipt.errorKind === 'not_configured', 'web_never_uses_offline_fallback');
      evidence = { stt_error: 'not_configured' };
    } else if (kind === 'cancel-stt') {
      await inFlight();
      check(replies(rows(), stt).length === 0, 'stt_is_in_flight');
      await stopVoice(page);
      const request = await until(() => requests(rows(), CANCEL)[0], 'voice_cancel_request');
      const receipt = await until(() => replies(rows(), request)[0], 'voice_cancel_receipt');
      const interrupted = await until(() => replies(rows(), stt)[0], 'interrupted_stt_rpc_reply');
      check(request.turn === stt.turn && request.socket === stt.socket && receipt.cancelled === true &&
        interrupted.errorKind === 'cancelled', 'exact_stt_cancel');
      evidence = { exact_turn_cancelled: true, stt_error: 'cancelled' };
    } else if (kind === 'cancel-chat') {
      const { send, reply } = await until(() => chatReceipt(rows(), handshake), 'chat_cancel_send_receipt');
      check(send.voice && send.runOnly && send.idempotencyKey === stt.turn, 'chat_cancel_exact_opt_in');
      await inFlight();
      const beforeStop = rows();
      check(!runEvents(beforeStop, 'stream.run_complete', reply).length &&
        !runEvents(beforeStop, 'stream.run_error', reply).length, 'chat_is_in_flight');
      await stopVoice(page);
      const request = await until(() => requests(rows(), 'chat.abort')[0], 'chat_abort_request');
      const receipt = await until(() => replies(rows(), request)[0], 'chat_abort_receipt');
      check(ownsChatAbort(request, receipt, reply), 'owned_run_aborted');
      await until(() => cancelledChatTerminal(rows(), reply, request), 'observed_cancelled_run_terminal');
      evidence = { exact_run_aborted: true, abort_dropped: receipt.dropped, ownedRun: reply, ownedAbort: request };
    } else {
      await inFlight();
      check(replies(rows(), stt).length === 0, 'disconnect_while_stt_in_flight');
      check(await page.evaluate(() => window.__voiceQa.close()), 'close_real_web_v1_socket');
      await until(() => wire.closures.includes(stt.socket), 'observed_real_socket_close');
      const reconnect = page.getByText('Reconnect', { exact: true });
      const newConnection = () => hello(wire.frames.filter((f) => f.socket !== stt.socket));
      await until(async () => newConnection() || await reconnect.isVisible(), 'reconnect_available');
      if (!newConnection()) await reconnect.click();
      await until(newConnection, 'new_connection_live_events');
      check(new URL(page.url()).origin === fixture.origin, 'reconnect_stayed_paired_loopback');
      evidence = { closed_owned_websocket: true, new_live_connection: true };
    }
  }
  // Cover the synthetic provider's full bounded hold, not just the button callback.
  await sleep(['cancel-stt', 'cancel-chat', 'disconnect'].includes(kind) ? 9000 : 750);
  const after = await snapshot(page);
  check(after.live === 0 && after.capture === before.capture + 1 && after.playback === before.playback &&
    after.recognition === 0, 'negative_no_live_capture_rearm_or_playback');
  const allowed = { [TRANSCRIBE]: kind === 'permission' ? 0 : 1, [SYNTHESIZE]: 0, [CANCEL]: kind === 'cancel-stt' ? 1 : 0,
    'chat.send': kind === 'cancel-chat' ? 1 : 0, 'chat.abort': kind === 'cancel-chat' ? 1 : 0 };
  // In chat cancellation an idempotent turn cancel may accompany chat.abort; the abort is the authority.
  if (kind === 'cancel-chat') {
    const calls = requests(rows(), CANCEL);
    check(calls.length <= 1 && (!calls.length || (calls[0].socket === handshake.socket &&
      calls[0].turn === requests(rows(), TRANSCRIBE)[0].turn)), 'bounded_same_turn_cancel');
    delete allowed[CANCEL];
  }
  check(Object.entries(allowed).every(([method, count]) => requests(rows(), method).length === count), 'negative_not_retried');
  const { ownedRun, ownedAbort, ...projected } = evidence;
  if (ownedRun) {
    const terminals = cancelledChatTerminal(rows(), ownedRun, ownedAbort);
    check(terminals, 'aborted_chat_has_one_cancelled_terminal');
    projected.matching_terminals = terminals;
  }
  return { ...projected, wire: traffic(rows()) };
}

async function ordinaryChat(page, rows, handshake) {
  await clickOpen(page, 'Chat');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Fixture ordinary Chat.');
  await composer.press('Enter');
  await until(() => completedChat(rows(), handshake), 'paired_ordinary_chat_terminal');
  await page.getByText('PHASE9_RUNTIME_PROOF', { exact: true }).first().waitFor();
  const chat = completedChat(rows(), handshake);
  check(chat && !chat.send.voice && !chat.send.runOnly && chat.send.idempotencyKey &&
    requests(rows(), SYNTHESIZE).length === 0 && requests(rows(), TRANSCRIBE).length === 0, 'ordinary_chat_unchanged');
  return traffic(rows());
}

async function run(fixturePath) {
  const fixture = JSON.parse(await fs.readFile(fixturePath, 'utf8'));
  const origin = new URL(fixture.origin);
  check(origin.protocol === 'https:' && origin.hostname === '127.0.0.1' && origin.port && origin.port !== '18790' &&
    fixture.origin === origin.origin, 'isolated_origin');
  const report = { passed: false, phase: 'browser_launch', samples: [] };
  let browser, wire, page;
  try {
    const { chromium } = require('playwright');
    const publicKey = new X509Certificate(fixture.certificate).publicKey;
    const spki = createHash('sha256').update(publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
    browser = await chromium.launch({
      executablePath: fixture.chrome ?? undefined,
      args: [`--ignore-certificate-errors-spki-list=${spki}`, '--no-proxy-server', '--disable-background-networking',
        // Deliver one fixture utterance per capture.
        '--use-fake-device-for-media-stream', `--use-file-for-fake-audio-capture=${fixture.clip}%noloop`],
    });
    report.engine = { name: 'Chromium', version: browser.version() };
    const context = await browser.newContext({ viewport: { width: 1100, height: 760 }, locale: fixture.locale, serviceWorkers: 'block' });
    await context.route('**/*', (route) => new URL(route.request().url()).origin === fixture.origin ? route.continue() : route.abort());
    await context.grantPermissions(fixture.case === 'permission' ? [] : ['microphone'], { origin: fixture.origin });
    page = await context.newPage();
    page.setDefaultTimeout(12000);
    const playbackTimes = [];
    await page.exposeFunction('__voiceQaStarted', () => { playbackTimes.push(performance.now()); });
    await page.addInitScript(instrument, { bypassSyntheticSignalProcessing: fixture.case === 'limit' });
    wire = observe(page, fixture.origin);
    report.phase = 'pair';
    const response = await page.goto(`${fixture.origin}/v1/panel/`);
    check(response?.ok(), 'served_panel_response');
    const servedIndex = await response.text();
    const bootTag = /(<script type="module") nonce="([A-Za-z0-9+/]{32})"( data-aleph-nsh-boot src="nsh-start\.)/;
    const nonce = servedIndex.match(bootTag)?.[2];
    check(nonce && response.headers()['content-security-policy']?.includes(`'nonce-${nonce}'`),
      'served_panel_boot_nonce');
    const index = servedIndex.replace(bootTag, '$1$3');
    check(createHash('sha256').update(index).digest('hex') === fixture.panel_index_sha256,
      'served_panel_matches_fixture');
    await page.getByText('Pair this browser with Aleph').waitFor();
    await page.getByPlaceholder('Pairing ticket or device token').fill(fixture.ticket);
    await page.getByText('Pair with ticket').click();
    const handshake = await until(() => hello(wire.frames), 'paired_hello_live_events');
    report.authorization = 'paired_web_v1_live_events';
    report.locale = await page.evaluate(() => navigator.language);
    report.phase = 'open_voice';
    await clickOpen(page, 'Voice');
    const start = step(page, /^(start|start listening|start voice conversation)$/i);
    await start.waitFor();
    check((await snapshot(page)).capture === 0, 'voice_does_not_open_microphone_on_mount');
    const n = fixture.case === 'success' ? 1 + fixture.warm : 1;
    for (let i = 0; i < n; i++) {
      report.phase = `voice_${fixture.case}`;
      const before = await snapshot(page);
      const mark = wire.frames.length;
      const rows = () => wire.frames.slice(mark);
      await start.click();
      if (['success', 'limit'].includes(fixture.case)) {
        const sample = await successfulTurn(page, rows, before, playbackTimes, i === 0 ? 'cold' : 'warm',
          fixture.reply_fingerprint, handshake, fixture.case === 'limit' ? 45000 : undefined);
        if (fixture.case === 'limit') {
          check(sample.input_pcm_bytes === MAX_PCM, 'duration_limit_uploads_exact_bounded_clip');
        }
        report.samples.push(sample);
      } else {
        report.negative = await negative(page, fixture.case, rows, wire, fixture, before, handshake);
      }
    }
    if (fixture.case === 'success') {
      report.phase = 'ordinary_chat';
      const mark = wire.frames.length;
      report.ordinary_chat = await ordinaryChat(page, () => wire.frames.slice(mark), handshake);
    }
    report.phase = 'check_wire';
    check(wire.valid(), 'bounded_expected_wire');
    check(!wire.frames.some((row) => FORBIDDEN.test(row.topic ?? '')), 'bounded_web_v1_no_legacy_voice_frames');
    report.strata = Object.fromEntries(['cold', 'warm'].map((temperature) => {
      const samples = report.samples.filter((s) => s.temperature === temperature);
      const metrics = ['transcribe_frame_to_reply', 'stt_reply_to_chat_send_receipt', 'stt_reply_to_run_accepted_frame', 'final_frame_to_player_start_hook',
        'transcribe_frame_to_player_start_hook'];
      return [temperature, { n: samples.length, timings_ms: Object.fromEntries(metrics.map((m) => [m, stats(samples.map((s) => s.timings_ms[m]))])) }];
    }));
    report.passed = true;
  } catch (error) {
    // Do not store Playwright exceptions or console text; they can contain arguments and DOM content.
    report.failure = error instanceof Check ? error.message : error.name;
    if (page) report.browser_audio = await snapshot(page).catch(() => null);
  } finally {
    if (wire) report.all_wire = traffic(wire.frames);
    try {
      await browser?.close();
    } finally {
      await fs.writeFile(fixture.observation, JSON.stringify(report, null, 2));
    }
  }
  return report.passed;
}

module.exports = { hello, stopVoice, ownsChatAbort, cancelledChatTerminal, completedChat, completedVoiceTurn };
if (require.main === module) {
  run(process.argv[2]).then((passed) => { process.exitCode = passed ? 0 : 1; }, () => { process.exitCode = 1; });
}
