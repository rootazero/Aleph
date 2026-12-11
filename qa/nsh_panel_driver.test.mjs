import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import test from 'node:test';

function fixture(flush = true, routerDelay = 0, inputDelay = 0, originDrift = false, message = 'probe', page = {}) {
  const events = [], callbacks = [], timers = [];
  let clock = 0;
  let originReads = 0;
  class Socket {
    listeners = new Map();
    addEventListener(kind, callback) { this.listeners.set(kind, callback); }
    send() {}
    close() {}
    message(frame) { this.listeners.get('message')({data: JSON.stringify(frame)}); }
  }
  class Textarea { set value(value) { this.text = value; } }
  const input = {getClientRects: () => [1], dispatchEvent(event) { if (event.type === 'input') clock += inputDelay; }};
  const listeners = [];
  const window = {
    WebSocket: Socket,
    addEventListener(kind, callback, options) { listeners.push({kind, callback, capture: options === true || !!options?.capture}); },
    removeEventListener(kind, callback) { const index = listeners.findIndex(item => item.kind === kind && item.callback === callback); if (index >= 0) listeners.splice(index, 1); },
    dispatchEvent(event) { [...listeners].sort((a, b) => Number(b.capture) - Number(a.capture)).filter(item => item.kind === event.type).forEach(item => item.callback(event)); },
  };
  const location = {protocol: 'http:', hostname: '127.0.0.1', pathname: '/', ...page.location};
  let composerLabel = message === 'qa:title-band:v1' ? null : 'Message';
  let panelMounted = Boolean(composerLabel);
  let connected = panelMounted;
  let overviewVisible = false;
  let sessionsVisible = false;
  let pairingVisible = false;
  const composer = selector => location.pathname === '/' && composerLabel &&
    selector.split(', ').includes(`textarea[aria-label="${composerLabel}"]`) ? input : null;
  input.closest = () => null;
  const bounds = {x: 0, y: 0, width: 1000, height: 40};
  const band = {getBoundingClientRect: () => bounds, contains: () => false};
  let sidebarExpanded = true;
  const sidebarButton = page.sidebarButton ?? {...input, parentElement: band, focus() {},
    dispatchEvent(event) { if (event.key === 'Enter') sidebarExpanded = !sidebarExpanded; },
    getAttribute: name => name === 'aria-label' ? (sidebarExpanded ? 'Hide sidebar' : 'Show sidebar') : String(sidebarExpanded)};
  const area = {...input, clientHeight: 100, clientWidth: 100, scrollTop: 0, scrollHeight: 100};
  const main = {
    ...input,
    labels: [],
    get innerText() { return this.labels.map(label => label.textContent).join(''); },
    setTextLabels(...labels) {
      this.labels = labels.map(label => {
        const texts = Array.isArray(label) ? label : [label];
        const wrapper = {...input, textContent: texts.join(' ')};
        wrapper.runs = texts.map(textContent => ({...input, parentElement: wrapper, textContent}));
        return wrapper;
      });
    },
    querySelectorAll: selector => selector === '.nsh-run' ? main.labels.flatMap(label => label.runs)
      : selector === '*' ? [area] : [composer(selector),
      overviewVisible && selector.includes('[aria-label="Open Heartbeat"]') ? input : null,
      sessionsVisible && selector.includes('[aria-label="Search conversations"]') ? input : null,
      page.mainMarker?.(selector, location.hash) ? input : null,
    ].filter(Boolean),
  };
  const alerts = {...input, get disabled() { return !connected; },
    getAttribute: name => name === 'aria-label' ? 'Alerts' : null};
  const theme = {...input, focus() {}, dispatchEvent() {},
    getAttribute: name => name === 'aria-label' ? 'Panel theme' : 'false'};
  const lightOption = {...input, checked: true};
  const context = {window, location, innerWidth: bounds.width, history: {
    back() { location.pathname = '/'; window.dispatchEvent({type: 'popstate'}); },
    pushState(_state, _title, path) { location.pathname = path; },
    replaceState(_state, _title, hash) { location.hash = hash; },
  },
    document: {
      readyState: page.readyState,
      body: page.body,
      querySelector: selector => {
        if (selector === '.chat-scroll-fade') return {textContent: 'applied transcript'};
        if (selector === 'main, [role="main"]') return page.hasMain === false ? null : main;
        if (selector.includes('input[placeholder="Pairing ticket or device token"]')) return pairingVisible ? input : null;
        if (page.sampleLayout && selector.includes('[data-testid="Panel theme light"]')) return lightOption;
        return page.querySelector?.(selector) ?? composer(selector);
      },
      querySelectorAll: selector => {
        if (selector === 'input, textarea') return page.fields ?? [];
        if (selector === '[aria-label]') return [...(panelMounted ? [sidebarButton, alerts] : []),
          ...(page.sampleLayout ? [theme] : []), ...(page.labels ?? [])];
        return [];
      },
    },
    HTMLTextAreaElement: Textarea, getComputedStyle: element => ({visibility: 'visible',
      overflowY: element === area ? 'auto' : 'visible', colorScheme: 'light'}),
    performance: {now: () => clock, get timeOrigin() { return 1000000 + (originDrift ? originReads++ : 0); }},
    requestAnimationFrame: fn => callbacks.push(fn), setTimeout: fn => { timers.push(fn); return fn; },
    clearTimeout: fn => { const index = timers.indexOf(fn); if (index >= 0) timers.splice(index, 1); },
    Event: class { constructor(type) { this.type = type; } }, PopStateEvent: class { constructor(type) { this.type = type; } },
    KeyboardEvent: class { constructor(type, options) { Object.assign(this, {type}, options); } },
    deliver: event => events.push(event)};
  runInNewContext(readFileSync(new URL('./nsh_panel_driver.js', import.meta.url), 'utf8') +
    `\ninstallAlephPanelQa({nonce:"n",qa_run_id:"qa",message:${JSON.stringify(message)}},deliver);`, context);
  if (message !== 'qa:title-band:v1') {
    window.addEventListener('popstate', () => { if (location.pathname === '/') { clock += routerDelay; events.push({kind: 'route-work'}); } });
  }
  if (flush) while (callbacks.length) callbacks.shift()();
  return {window, events, callbacks, timers, location, main, area, advance: amount => { clock += amount; },
    renderShell: () => { panelMounted = true; },
    renderPairing: () => { pairingVisible = true; },
    renderDashboard: () => { panelMounted = true; connected = true; pairingVisible = false; overviewVisible = true;
      sessionsVisible = false; composerLabel = null; },
    renderSessions: () => { panelMounted = true; connected = true; pairingVisible = false; sessionsVisible = true;
      overviewVisible = false; composerLabel = null; },
    renderChat: label => { panelMounted = true; connected = true; pairingVisible = false; composerLabel = label;
      overviewVisible = false; sessionsVisible = false; }};
}

test('title band mode preserves the socket and emits only scoped QA markers', async () => {
  const {window, events, timers, advance} = fixture(true, 0, 0, false, 'qa:title-band:v1');
  assert.equal(window.WebSocket.name, 'Socket');
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready']);
  assert.equal(events[0].nonce, 'n');
  assert.equal(events[0].qa_run_id, 'qa');
  advance(15001);
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-error', 'close-requested']);
  assert.match(events[1].payload.message, /connected Panel or pairing form/);
});

test('title band timeout attaches a bounded page snapshot with credentials and field values redacted', async () => {
  const pairingTicket = ['aleph', 'bt', '01234567-abcd'].join('-');
  const deviceToken = ['aleph', 'dt', '01234567-abcd'].join('-');
  const legacyToken = ['aleph', '01234567-abcd'].join('-');
  const fieldValue = 'value-copied-from-input';
  const element = (attributes, value = '') => ({getAttribute: name => attributes[name] ?? null, value});
  const {events, timers, advance} = fixture(true, 0, 0, false, 'qa:title-band:v1', {
    location: {href: `http://127.0.0.1/?ticket=${pairingTicket}#/${deviceToken}`, hash: `#/${deviceToken}`},
    readyState: 'complete',
    hasMain: false,
    labels: [element({'aria-label': `${fieldValue} ${legacyToken}`}),
      ...Array.from({length: 40}, () => element({'aria-label': 'Visible control'}))],
    fields: [element({placeholder: `Owner ${pairingTicket}`, 'aria-label': fieldValue}, fieldValue),
      element({'aria-label': 'Secondary field'}, deviceToken)],
    body: {innerText: `${fieldValue} ${deviceToken} ${'x'.repeat(450)}`},
  });
  advance(15001);
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  const {payload} = events.find(event => event.kind === 'title-band-error');
  const serialized = JSON.stringify(payload);
  for (const secret of [pairingTicket, deviceToken, legacyToken, fieldValue]) assert.ok(!serialized.includes(secret));
  assert.deepEqual(JSON.parse(serialized).snapshot, {
    href: 'http://127.0.0.1/?ticket=[redacted]#/[redacted]',
    hash: '#/[redacted]',
    readyState: 'complete',
    hasMain: false,
    ariaLabelCount: 41,
    ariaLabels: ['[redacted] [redacted]', ...Array(39).fill('Visible control')],
    fieldCount: 2,
    fields: [{placeholder: 'Owner [redacted]', ariaLabel: '[redacted]'},
      {placeholder: null, ariaLabel: 'Secondary field'}],
    hasSidebarButton: false,
    hasComposer: false,
    bodyText: `[redacted] [redacted] ${'x'.repeat(378)}`,
  });
});

test('title band mode navigates from the mounted default dashboard to Chat', async () => {
  const {window, events, timers, location, renderDashboard, renderChat} = fixture(
    true, 0, 0, false, 'qa:title-band:v1', {location: {hash: ''}},
  );
  renderDashboard();
  let routedToChat = false;
  window.addEventListener('popstate', () => {
    assert.equal(location.hash, '#/chat');
    routedToChat = true;
  });
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(routedToChat, true);
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready']);

  renderChat('Message');
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-mounted']);
});

test('title band mode detects a connected Sessions start and mounts Chat', async () => {
  const {events, timers, location, renderSessions, renderChat} = fixture(
    true, 0, 0, false, 'qa:title-band:v1', {location: {hash: '#/dashboard/sessions'}},
  );
  renderSessions();
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(location.hash, '#/chat');
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready']);

  renderChat('Message');
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-mounted']);
});

test('title band samples wait for loading to finish and scrollMax to stabilize', async () => {
  const panel = fixture(true, 0, 0, false, 'qa:title-band:v1', {sampleLayout: true});
  const {window, events, timers, callbacks, main, area} = panel;
  window.innerHeight = 800;
  const tick = () => new Promise(resolve => setImmediate(resolve));
  const draw = async () => { callbacks.shift()(); await tick(); };
  const samples = () => events.filter(event => event.kind === 'title-band-sample');
  window.addEventListener('popstate', () => panel.renderChat('Message'));
  panel.renderDashboard();
  main.setTextLabels('New conversation', 'Loading conversation…', 'Message');
  timers.shift()();
  await tick();
  for (let frame = 0; frame < 4 && callbacks.length; frame++) await draw();

  assert.equal(samples().length, 0, 'do not sample a page that is still loading');

  main.setTextLabels('Conversation ready');
  area.scrollHeight = 110;
  await draw();
  area.scrollHeight = 130;
  await draw();
  assert.equal(samples().length, 0, 'wait for the changed scrollMax to stabilize');
  for (let frame = 0; frame < 5 && !samples().length; frame++) await draw();
  assert.equal(samples()[0].payload.position, 'rest');
  assert.equal(samples()[0].payload.scrollMax, 30);
  assert.equal(samples()[0].payload.viewportHeight, 800);

  main.setTextLabels('Sessions', '刷新', '团队群聊', '正在加载会话…', 'New conversation');
  area.scrollHeight = 100;
  timers.shift()();
  await tick();
  for (let frame = 0; frame < 4 && callbacks.length; frame++) await draw();

  assert.equal(samples().length, 1, 'wait again before the middle sample');
  main.setTextLabels('Conversation ready');
  area.scrollHeight = 140;
  for (let frame = 0; frame < 5 && samples().length === 1; frame++) await draw();
  assert.equal(samples()[1].payload.position, 'middle');
  assert.equal(samples()[1].payload.scrollTop, 20);
  assert.equal(samples()[1].payload.scrollMax, 40);
});

async function drawSettlingFrames(callbacks) {
  for (let frame = 0; frame < 4 && callbacks.length; frame++) {
    callbacks.shift()();
    await new Promise(resolve => setImmediate(resolve));
  }
}

test('title band waits for Overview status labels and samples a loaded job with a loading phrase in its name', async () => {
  const panel = fixture(true, 0, 0, false, 'qa:title-band:v1', {sampleLayout: true});
  const {window, events, timers, callbacks, main, location} = panel;
  const tick = () => new Promise(resolve => setImmediate(resolve));
  const samples = () => events.filter(event => event.kind === 'title-band-sample');
  window.addEventListener('popstate', () => {
    if (location.hash === '#/dashboard/overview') {
      panel.renderDashboard();
      main.setTextLabels('Gateway', 'Checking…', 'Open Heartbeat');
    } else {
      panel.renderChat('Message');
      main.setTextLabels('Conversation ready');
    }
  });
  panel.renderDashboard();
  timers.shift()();
  await tick();
  for (let sample = 1; sample <= 4; sample++) {
    await drawSettlingFrames(callbacks);
    assert.equal(samples().length, sample);
    assert.equal(samples().at(-1).payload.tab, 'chat');
    timers.shift()();
    await tick();
  }

  assert.equal(location.hash, '#/dashboard/overview');
  for (const status of ['Checking…', 'Loading scheduled activity…', '正在加载定时任务活动…',
    ['Loading run', 'history…'], '正在加载运行历史…']) {
    main.setTextLabels('Gateway', status, 'Open Heartbeat');
    await drawSettlingFrames(callbacks);
    assert.equal(samples().length, 4, `wait while Overview shows ${status}`);
  }

  main.setTextLabels('Gateway', 'Scheduled activity', ['Loading run history…', 'audit'], 'Open Heartbeat');
  await drawSettlingFrames(callbacks);
  assert.equal(samples().length, 5, 'sample Overview when the loading phrase is part of a job name');
  assert.equal(samples().at(-1).payload.tab, 'overview');
  assert.equal(samples().at(-1).payload.position, 'rest');
});

test('title band waits for Agents status labels and samples a loaded agent with a loading phrase in its name', async () => {
  const panel = fixture(true, 0, 0, false, 'qa:title-band:v1', {
    sampleLayout: true,
    mainMarker: (selector, hash) => hash === '#/terminal' && selector.includes('[aria-label="Terminal"]')
      || hash === '#/agents' && selector.includes('[aria-label="Agents"]'),
  });
  const {window, events, timers, callbacks, main, location} = panel;
  const tick = () => new Promise(resolve => setImmediate(resolve));
  const samples = () => events.filter(event => event.kind === 'title-band-sample');
  window.addEventListener('popstate', () => {
    if (location.hash === '#/chat') panel.renderChat('Message');
    if (location.hash === '#/dashboard/overview') panel.renderDashboard();
    main.setTextLabels();
  });
  panel.renderDashboard();
  timers.shift()();
  await tick();
  for (const tab of ['chat', 'overview', 'terminal']) {
    for (let sample = 0; sample < 4; sample++) {
      const count = samples().length;
      await drawSettlingFrames(callbacks);
      assert.equal(samples().length, count + 1);
      assert.equal(samples().at(-1).payload.tab, tab);
      timers.shift()();
      await tick();
    }
  }

  assert.equal(location.hash, '#/agents');
  for (const status of ['Loading agent details…', 'Loading configured models…', '正在加载已配置模型…',
    'Loading users…', '正在加载用户…']) {
    main.setTextLabels('Agents', status, 'Model Configuration');
    await drawSettlingFrames(callbacks);
    assert.equal(samples().length, 12, `wait while Agents shows ${status}`);
  }

  main.setTextLabels('Agents', 'Loading users… demo', 'Model Configuration');
  await drawSettlingFrames(callbacks);
  assert.equal(samples().length, 13, 'sample Agents when the loading phrase is part of an agent name');
  assert.equal(samples().at(-1).payload.tab, 'agents');
});

test('title band reports incomplete when the layout never settles even without frames', async () => {
  const panel = fixture(true, 0, 0, false, 'qa:title-band:v1', {sampleLayout: true});
  const {window, events, timers, main} = panel;
  const tick = () => new Promise(resolve => setImmediate(resolve));
  window.addEventListener('popstate', () => panel.renderChat('Message'));
  panel.renderDashboard();
  main.setTextLabels('Loading conversation…');
  timers.shift()();
  await tick();

  timers.shift()();
  await tick();
  assert.deepEqual(events.map(event => event.kind), [
    'title-band-ready', 'title-band-mounted', 'title-band-incomplete', 'close-requested',
  ]);
  assert.match(events[2].payload.message, /chat\/light\/sidebar-open\/rest: timed out after 10 s .*scrollMax/);
});

for (const delayed of [false, true]) {
  test(`title band mode waits for pairing ${delayed ? 'after the Shell appears' : 'with the Shell already visible'}`, async () => {
    const {events, timers, location, renderShell, renderPairing, renderDashboard, renderChat} = fixture(
      true, 0, 0, false, 'qa:title-band:v1', {location: {hash: ''}},
    );
    const poll = async () => {
      timers.shift()();
      await new Promise(resolve => setImmediate(resolve));
    };
    renderShell();
    if (delayed) {
      await poll();
      assert.deepEqual(events.map(event => event.kind), ['title-band-ready']);
      assert.equal(location.hash, '');
    }
    renderPairing();
    await poll();
    await poll();
    assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-pairing']);
    assert.equal(location.hash, '');

    renderDashboard();
    await poll();
    assert.equal(location.hash, '#/chat');
    renderChat('Message');
    await poll();
    assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-pairing', 'title-band-mounted']);
  });
}

for (const label of ['Message', '消息']) {
  test(`title band mode detects the mounted ${label} composer`, async () => {
    const {events, timers, renderChat} = fixture(true, 0, 0, false, 'qa:title-band:v1');
    assert.deepEqual(events.map(event => event.kind), ['title-band-ready']);
    renderChat(label);
    timers.shift()();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-mounted']);
  });
}

test('title band mode opens the sidebar and selects a theme through NSH keyboard presses', async () => {
  const activated = [];
  let focused, sidebarExpanded = false, pickerExpanded = false, scheme = 'dark';
  const control = (label, state, activate) => ({
    getClientRects: () => [1],
    closest: () => null,
    getAttribute: name => name === 'aria-label' ? label() : state(name),
    click() {}, // The NSH Web renderer does not route a DOM click to onPress.
    focus() { focused = this; },
    dispatchEvent(event) {
      assert.equal(focused, this);
      assert.equal(event.type, 'keydown');
      assert.equal(event.key, 'Enter');
      assert.equal(event.code, 'Enter');
      assert.equal(event.bubbles, true);
      assert.equal(event.cancelable, true);
      activated.push(label());
      activate();
    },
  });
  const sidebarButton = control(() => sidebarExpanded ? 'Hide sidebar' : 'Show sidebar',
    name => name === 'aria-expanded' ? String(sidebarExpanded) : null,
    () => { sidebarExpanded = !sidebarExpanded; });
  const picker = control(() => 'Panel 主题', name => name === 'aria-expanded' ? String(pickerExpanded) : null,
    () => { pickerExpanded = !pickerExpanded; });
  const light = control(() => '浅色', name => name === 'aria-checked' ? String(scheme === 'light') : null,
    () => { scheme = 'light'; pickerExpanded = false; });
  const {events, timers, callbacks, renderChat} = fixture(true, 0, 0, false, 'qa:title-band:v1', {
    sidebarButton, labels: [picker],
    querySelector: selector => sidebarExpanded && pickerExpanded &&
      selector.split(', ').includes('[data-testid="Panel theme light"]') ? light : null,
  });
  renderChat('消息');
  timers.shift()();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events.map(event => event.kind), ['title-band-ready', 'title-band-mounted']);
  assert.deepEqual(activated, ['Show sidebar', 'Panel 主题', '浅色', 'Panel 主题', 'Panel 主题']);
  assert.equal(scheme, 'light');
  assert.equal(pickerExpanded, false);
  assert.equal(callbacks.length, 1); // The driver reached the first capture frame.
});

test('one document retains its captured origin when the WebKit getter drifts', () => {
  const {window, events} = fixture(true, 0, 0, true);
  const socket = new window.WebSocket('ws://127.0.0.1');
  socket.message({method: 'stream.run_accepted', params: {run_id: 'r', session_key: 's'}});
  assert.equal(new Set(events.filter(e => e.browser_time_origin_ms != null).map(e => e.browser_time_origin_ms)).size, 1);
  assert.equal(window.__alephPanelQaTimeOrigin, events[0].browser_time_origin_ms);
});

test('reconnect begins at production reconnecting state after delayed socket close', () => {
  const {window, events, timers, advance} = fixture();
  const socket = new window.WebSocket('ws://127.0.0.1');
  socket.message({method: 'stream.run_accepted', params: {run_id: 'r', session_key: 's'}});
  socket.message({method: 'stream.run_complete', params: {run_id: 'r', session_key: 's'}});
  timers.pop()();
  assert.equal(events.some(e => e.kind === 'disconnected'), false);
  advance(250);
  window.__alephPanelQaOnReconnecting({connection_epoch: 1, browser_at_ms: 250, browser_time_origin_ms: 1000000});
  const start = events.find(e => e.kind === 'disconnected');
  assert.equal(start.browser_at_ms, 250);
  assert.equal(start.payload.production_state, true);
});

test('input timestamp precedes synchronous input dispatch handlers', () => {
  const {window, events} = fixture(true, 0, 90);
  const socket = new window.WebSocket('ws://127.0.0.1');
  socket.send(JSON.stringify({id: 7, method: 'chat.send', params: {session_key: null}}));
  socket.message({id: 7, result: {session_key: 's', run_id: 'r'}});
  const input = events.find(e => e.kind === 'input');
  const receipt = events.find(e => e.kind === 'send-received');
  assert.equal(receipt.browser_at_ms - input.browser_at_ms, 90);
});
test('route event timestamps include synchronous router work before delivery', () => {
  const {events} = fixture(true, 80);
  const start = events.find(e => e.kind === 'route-requested');
  const end = events.find(e => e.kind === 'route-ready');
  assert.equal(end.browser_at_ms - start.browser_at_ms, 80);
});
test('reconnect waits for production history application and a rendered frame', async () => {
  const {window, events, callbacks} = fixture();
  const old = new window.WebSocket('ws://127.0.0.1');
  old.message({method: 'stream.run_accepted', params: {run_id: 'r', session_key: 's'}});
  const socket = new window.WebSocket('ws://127.0.0.1');
  ['sessions.list', 'chat.history', 'artifacts.list'].forEach((method, index) => {
    socket.send(JSON.stringify({id: index + 1, method, params: {session_key: 's'}}));
    socket.message({id: index + 1, result: {}});
  });
  assert.equal(events.some(e => e.kind === 'reconnected'), false);
  if (callbacks.length) callbacks.shift()();
  await Promise.resolve();
  assert.equal(events.some(e => e.kind === 'reconnected'), false);
  window.__alephPanelQaHistoryApplied = {connection_epoch: 2, session_key: 's'};
  for (let i = 0; i < 8; i++) {
    if (callbacks.length) callbacks.shift()();
    await Promise.resolve();
  }
  assert.equal(events.find(e => e.kind === 'reconnected')?.payload.rendered, true);
});

test('route observation follows navigation and return before input', () => {
  const {events} = fixture();
  const route = events.find(e => e.kind === 'route-ready');
  assert.equal(route.payload.via, '/dashboard');
  assert.equal(route.payload.to, '/');
  assert.ok(events.indexOf(route) < events.findIndex(e => e.kind === 'input'));
});

test('route start excludes dashboard preparation and follows accepted return navigation', () => {
  const {events, callbacks, location} = fixture(false);
  callbacks.shift()();
  callbacks.shift()();
  assert.equal(location.pathname, '/dashboard');
  assert.equal(events.some(e => e.kind === 'route-requested'), false);
  while (callbacks.length) callbacks.shift()();
  const start = events.find(e => e.kind === 'route-requested');
  assert.equal(start.payload.from, '/dashboard');
  assert.equal(start.payload.to, '/');
  assert.ok(events.indexOf(start) < events.findIndex(e => e.kind === 'route-ready'));
});

test('route start precedes router work in the navigation event before the next frame', () => {
  const {events, callbacks, location} = fixture(false);
  while (location.pathname !== '/dashboard') callbacks.shift()();
  while (location.pathname === '/dashboard') callbacks.shift()();
  const start = events.findIndex(event => event.kind === 'route-requested');
  const work = events.findIndex(event => event.kind === 'route-work');
  assert.ok(start >= 0 && start < work);
  assert.equal(events.some(event => event.kind === 'route-ready'), false);
  while (callbacks.length) callbacks.shift()();
  assert.ok(work < events.findIndex(event => event.kind === 'route-ready'));
});

test('addressed chat.send receipt is independent of acceptance order and unrelated replies', () => {
  for (const acceptedFirst of [true, false]) {
    const {window, events} = fixture();
    const socket = new window.WebSocket('ws://127.0.0.1');
    socket.send(JSON.stringify({id: 7, method: 'chat.send', params: {session_key: 's'}}));
    socket.message({id: 8, result: {run_id: 'r', session_key: 's'}});
    assert.equal(events.some(e => e.kind === 'send-received'), false);
    const acceptance = () => socket.message({method: 'stream.run_accepted', params: {run_id: 'r', session_key: 's'}});
    if (acceptedFirst) acceptance();
    socket.message({id: 7, result: {run_id: 'r', session_key: 's'}});
    const receipt = events.find(e => e.kind === 'send-received');
    assert.equal(receipt?.run_id, 'r');
    assert.equal(receipt?.session_key, 's');
    assert.equal(receipt?.payload.request_id, 7);
    assert.equal(receipt?.payload.request_session, 's');
    if (!acceptedFirst) acceptance();
    assert.equal(events.filter(e => e.kind === 'send-received').length, 1);
  }
});

test('new chat receipt binds the RPC id when the server assigns the canonical session', () => {
  const {window, events} = fixture();
  const socket = new window.WebSocket('ws://127.0.0.1');
  socket.send(JSON.stringify({id: 7, method: 'chat.send', params: {session_key: null, message: 'new'}}));
  socket.message({id: 8, result: {run_id: 'foreign', session_key: 'other'}});
  assert.equal(events.some(e => e.kind === 'send-received'), false);
  socket.message({id: 7, result: {run_id: 'r', session_key: 'assigned'}});
  const receipt = events.find(e => e.kind === 'send-received');
  assert.equal(receipt?.payload.request_id, 7);
  assert.equal(receipt?.payload.request_session, null);
  assert.equal(receipt?.session_key, 'assigned');
  assert.equal(receipt?.run_id, 'r');
});

test('queued is not acceptance and rejected connect is not hello', () => {
  const {window, events} = fixture();
  const socket = new window.WebSocket('ws://127.0.0.1');
  socket.send(JSON.stringify({id: 1, method: 'connect'}));
  socket.message({id: 1, result: {authorized: false}});
  socket.message({method: 'stream.run_queued', params: {run_id: 'r', session_key: 's'}});
  assert.equal(events.some(e => e.kind === 'hello' || e.kind === 'accepted'), false);
  const queued = events.find(e => e.kind === 'queued');
  assert.equal(queued.run_id, 'r');
  assert.equal(queued.session_key, 's');
  socket.message({method: 'stream.run_accepted', params: {run_id: 'foreign', session_key: 's'}});
  assert.equal(events.some(e => e.kind === 'accepted'), false);
  assert.ok(events.some(e => e.kind === 'qa-error'));
});

test('stream observations correlate to the accepted run and current socket epoch', () => {
  const {window, events} = fixture();
  const old = new window.WebSocket('ws://127.0.0.1');
  old.send(JSON.stringify({id: 1, method: 'connect'}));
  old.message({id: 1, result: {authorized: true}});
  old.message({method: 'stream.run_accepted', params: {run_id: 'r', session_key: 's'}});
  old.message({method: 'stream.response_chunk', params: {run_id: 'foreign', session_key: 's'}});
  assert.equal(events.some(e => e.kind === 'streamed'), false);
  old.message({method: 'stream.response_chunk', params: {run_id: 'r', session_key: 's'}});
  assert.equal(events.filter(e => e.kind === 'streamed').length, 1);
  new window.WebSocket('ws://127.0.0.1');
  old.message({method: 'stream.response_chunk', params: {run_id: 'r', session_key: 's'}});
  assert.equal(events.filter(e => e.kind === 'streamed').length, 1);
});
