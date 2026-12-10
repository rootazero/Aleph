/* Debug QA observer shared by both native hosts. It never supplies RPC results. */
const ALEPH_CHAT_COMPOSER = 'textarea[aria-label="Message"], textarea[aria-label="消息"]';

function installAlephPanelQa(settings, deliver) {
  "use strict";
  if (location.protocol !== "http:" || location.hostname !== "127.0.0.1") return;
  const NativeSocket = window.WebSocket;
  let epoch = 0;
  let session = null;
  let run = null;
  let queued = null;
  let active = null;
  let submitted = false;
  let completed = false;
  let challenging = false;
  let completionFrame = null;
  let priorSocket = null;
  let invalidated = false;
  let artifactEvidence = null;
  const pending = new Map();
  const snapshots = new Set();
  // WebKit converts the monotonic origin to wall time on each getter call.
  // Capture one document identity and share it with the production QA witness.
  const browserTimeOrigin = performance.timeOrigin;
  Object.defineProperty(window, "__alephPanelQaTimeOrigin", {value: browserTimeOrigin});
  const emit = (kind, payload = {}, identity = {}) => deliver({nonce: settings.nonce,
    qa_run_id: settings.qa_run_id, kind, browser_at_ms: performance.now(), session_key: session, run_id: run,
    connection_epoch: epoch, browser_time_origin_ms: browserTimeOrigin, payload, ...identity});
  if (settings.message === "qa:title-band:v1") {
    runAlephTitleBandQa(emit).catch(error => {
      emit("title-band-error", {message: String(error), ...(error.snapshot && {snapshot: error.snapshot})});
      emit("close-requested");
    });
    return;
  }
  let reconnectRequestEpoch = null;
  window.__alephPanelQaOnReconnecting = witness => {
    if (reconnectRequestEpoch == null || witness.connection_epoch !== reconnectRequestEpoch) return;
    emit("disconnected", {production_state: true, marked_epoch: witness.connection_epoch},
      {browser_at_ms: witness.browser_at_ms, browser_time_origin_ms: witness.browser_time_origin_ms});
    reconnectRequestEpoch = null;
  };
  setTimeout(() => emit("qa-diagnostic", {path: location.pathname, ready: document.readyState,
    body: document.body?.innerText?.slice(0, 1200), composer: !!document.querySelector(ALEPH_CHAT_COMPOSER),
    artifacts: !!document.querySelector('[data-testid="workspace-tab-artifacts"]')}), 15000);
  const nextFrame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  function projection() {
    const chat = document.querySelector(".chat-scroll-fade");
    if (!chat) throw new Error("Production Chat projection was not rendered");
    // Compare rendered business values, excluding animation and elapsed-time attributes.
    return JSON.stringify({messages: chat.textContent, artifacts: Array.from(document.querySelectorAll('a[href*="/artifact/"]')).map(a => [a.textContent, a.href])});
  }
  async function challenge(socket, reason, frame, evidence = {}) {
    const before = projection();
    challenging = true;
    try { socket.dispatchEvent(new MessageEvent("message", {data: JSON.stringify(frame)})); }
    finally { challenging = false; }
    await nextFrame();
    const after = projection();
    emit(before === after ? "rejected" : "projection-violation", {reason, before, after, ...evidence});
  }
  async function reconnectChallenges() {
    if (!priorSocket || !completionFrame) return;
    const ingress = window.__alephPanelQaIngress;
    if (!Array.isArray(ingress) || ingress.length !== 2 || ingress.some(receive => typeof receive !== "function")) {
      emit("qa-error", {message: "runtime-qa Panel ingress was not installed for both receipts"});
      return;
    }
    const before = projection();
    const currentAccepted = ingress[1](JSON.stringify({method: "event", params: {topic: "qa.phase9.control", data: {}}}));
    const staleAccepted = ingress[0](JSON.stringify({method: "stream.response_chunk", params: {run_id: run, content: "PHASE9_OLD_EPOCH_MUST_NOT_RENDER", chunk_index: 999999, is_final: false}}));
    await nextFrame();
    const after = projection();
    emit(before === after && currentAccepted === true && staleAccepted === false ? "rejected" : "projection-violation",
      {reason: "old_epoch", before, after, boundary: "panel_ingress", handler_invoked: true,
        current_control_accepted: currentAccepted, stale_frame_accepted: staleAccepted});
    await challenge(active, "wrong_session", {jsonrpc: "2.0", method: "stream.run_accepted", params: {run_id: "phase9-foreign-run", session_key: "agent:phase9-foreign:main", accepted_at: new Date().toISOString()}});
    await challenge(active, "malformed_topic", {jsonrpc: "2.0", method: "event", params: {topic: {invalid: true}, data: {content: "PHASE9_MALFORMED_MUST_NOT_RENDER"}}});
    await challenge(active, "duplicate", completionFrame);
    emit("close-requested");
  }
  function observe(socket, generation, raw) {
    if (challenging || socket !== active || generation !== epoch) return;
    let frame;
    try { frame = JSON.parse(raw); } catch (_) { return; }
    if (Object.hasOwn(frame, "id")) {
      const request = pending.get(frame.id);
      const method = request?.method;
      pending.delete(frame.id);
      if (frame.error) { emit("rpc-error", {method, code: frame.error.code}); return; }
      if (method === "connect" && frame.result?.authorized === true) emit("hello");
      if (method === "chat.send" && frame.result?.run_id && frame.result?.session_key
          && (request.params?.session_key == null || request.params.session_key === frame.result.session_key)) {
        emit("send-received", {request_id: frame.id, request_session: request.params?.session_key ?? null},
          {run_id: frame.result.run_id, session_key: frame.result.session_key});
      }
      if (["sessions.list", "chat.history", "artifacts.list", "gateway.metrics.run_concurrency"].includes(method)) {
        emit("qa-diagnostic", {rpc: method, request_session: request?.params?.session_key,
          observed_session: session, result_keys: Object.keys(frame.result || {})});
      }
      const addressed = request?.params?.session_key === session;
      if (method === "sessions.list" || (addressed && ["chat.history", "artifacts.list"].includes(method))) snapshots.add(method);
      if (method === "artifacts.list" && addressed && invalidated && frame.result?.items?.length) {
        artifactEvidence = {refetched: true, count: frame.result.items.length};
        if (completed) emit("artifact-refreshed", artifactEvidence);
      }
      if (epoch > 1 && snapshots.size === 3) {
        emit("snapshot", {sessions: true, history: true, artifacts: true});
        snapshots.clear();
        const replayEpoch = epoch;
        const deadline = Date.now() + 15000;
        (async () => {
          while (epoch === replayEpoch) {
            const applied = window.__alephPanelQaHistoryApplied;
            if (applied?.connection_epoch === replayEpoch && applied.session_key === session) break;
            if (Date.now() >= deadline) throw new Error("Production history replay did not apply");
            await nextFrame();
          }
          if (epoch !== replayEpoch) return;
          await nextFrame();
          emit("reconnected", {rendered: true, applied_epoch: replayEpoch, projection: projection()});
          setTimeout(() => reconnectChallenges().catch(error => emit("qa-error", {message: String(error)})), 250);
        })().catch(error => emit("qa-error", {message: String(error)}));
      }
      return;
    }
    const data = frame.params || {};
    if (frame.method === "event" && data.topic === "session.artifact" && data.data?.session_key === session) invalidated = true;
    if (frame.method === "stream.run_queued" && submitted && !run && data.run_id && data.session_key) {
      queued = {run_id: data.run_id, session_key: data.session_key};
      emit("queued", {ahead: data.ahead}, queued);
    }
    if (frame.method === "stream.run_accepted" && submitted && !run) {
      if (queued && (queued.run_id !== data.run_id || queued.session_key !== data.session_key)) {
        emit("qa-error", {message: "queued run/session differs from acceptance"});
        return;
      }
      session = data.session_key;
      run = data.run_id;
      emit("accepted");
    }
    if (!run || data.run_id !== run || (data.session_key && data.session_key !== session)) return;
    if (frame.method === "stream.response_chunk") emit("streamed");
    if (frame.method === "stream.run_complete") {
      completed = true;
      completionFrame = frame;
      priorSocket = socket;
      emit("complete");
      if (artifactEvidence) emit("artifact-refreshed", artifactEvidence);
      setTimeout(() => {
        reconnectRequestEpoch = epoch;
        socket.close(1000, "owned QA reconnect exercise");
      }, 1000);
    }
  }
  class ObservedSocket extends NativeSocket {
    constructor(...args) {
      super(...args);
      active = this;
      const generation = ++epoch;
      pending.clear();
      snapshots.clear();
      this.addEventListener("message", event => observe(this, generation, event.data));
    }
    send(data) {
      try {
        const frame = JSON.parse(data);
        if (this === active && frame.id != null) pending.set(frame.id, {method: frame.method, params: frame.params});
      } catch (_) { /* Binary and non-JSON data remain the transport's concern. */ }
      return super.send(data);
    }
  }
  window.WebSocket = ObservedSocket;
  function rendered() {
    const input = document.querySelector(ALEPH_CHAT_COMPOSER);
    if (!input || !input.getClientRects().length) { requestAnimationFrame(rendered); return; }
    requestAnimationFrame(() => {
      emit("rendered");
      const original = location.pathname;
      // Exercise the browser router used by the canonical Panel. Some shipped
      // layouts have no mounted section menu, so drive an actual popstate path.
      history.pushState(null, "", "/dashboard");
      window.dispatchEvent(new PopStateEvent("popstate", {state: null}));
      const returnToChat = () => {
        if (location.pathname !== "/dashboard" || document.querySelector(ALEPH_CHAT_COMPOSER)?.getClientRects().length) {
          requestAnimationFrame(returnToChat); return;
        }
        requestAnimationFrame(() => {
          const returned = () => {
            if (location.pathname !== original) return;
            window.removeEventListener("popstate", returned, true);
            emit("route-requested", {from: "/dashboard", to: original});
            const awaitChat = () => {
              const composer = document.querySelector(ALEPH_CHAT_COMPOSER);
              if (!composer?.getClientRects().length) { requestAnimationFrame(awaitChat); return; }
              requestAnimationFrame(() => {
              emit("route-ready", {from: "/dashboard", via: "/dashboard", to: location.pathname});
              const pane = document.querySelector('[data-testid="workspace-panel"]');
              if (!pane?.getClientRects().length) document.querySelector('[data-testid="layout-toggle"]')?.click();
              document.querySelector('[data-testid="workspace-tab-artifacts"]')?.click();
              if (!settings.message) return;
              const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set;
              setter.call(composer, settings.message);
              submitted = true;
              emit("input");
              composer.dispatchEvent(new Event("input", {bubbles: true}));
              composer.dispatchEvent(new KeyboardEvent("keydown", {key: "Enter", code: "Enter", bubbles: true}));
              });
            };
            requestAnimationFrame(awaitChat);
          };
          window.addEventListener("popstate", returned, true);
          history.back();
        });
      };
      requestAnimationFrame(returnToChat);
    });
  }
  emit("ready");
  requestAnimationFrame(rendered);
  // Closing is requested by the collector only after it has checked its gates.
  window.__alephQaRequestClose = () => emit("close-requested");
}

async function runAlephTitleBandQa(emit) {
  const overviewMarker = '[aria-label="Open Heartbeat"], [aria-label="打开 Heartbeat"]';
  const tabs = [
    ["chat", "#/chat", ALEPH_CHAT_COMPOSER, /^(?:Loading (?:conversation|sessions|teams|team chats)|正在加载(?:会话|群聊))…$/],
    // interfaces/panel/modules/DashboardScheduledActivity.tsx:50,71 can show loading after metrics finish.
    ["overview", "#/dashboard/overview", overviewMarker, /^(?:checking|正在读取|Loading scheduled activity|正在加载定时任务活动|Loading run history|正在加载运行历史)…$/i],
    ["terminal", "#/terminal", '[aria-label="Terminal"], [aria-label="终端"]', /^(?:Loading history|正在加载历史记录)…$/],
    // interfaces/panel/modules/AgentSettings.tsx:259,268 can show loading after agent details finish.
    ["agents", "#/agents", '[aria-label="Agents"], [aria-label="智能体"]', /^(?:Loading agents|Loading agent details|正在加载智能体(?:详情)?|Loading configured models|正在加载已配置模型|Loading users|正在加载用户)…$/],
    ["sessions", "#/dashboard/sessions", '[aria-label="Search conversations"], [aria-label="搜索对话"]', /^(?:Loading (?:sessions|teams|team chats)|正在加载(?:会话|群聊))…$/],
    ["projects", "#/projects", '[aria-label="Projects"], [aria-label="项目"]', /^(?:Loading projects|正在加载项目)…$/],
    ["teams", "#/teams", '[data-testid="teams-workspace"]', /^(?:Loading (?:teams|tasks)|正在加载(?:团队|任务))…$/],
    ["memory-nebula", "#/memory", '[aria-label="Curated memory"]', /^(?:Loading (?:graph|curated memory)|正在加载星图)…$/],
    ["settings", "#/settings", '[aria-label="Settings overview"], [aria-label="设置概览"]', /^(?:Checking|正在检查)…$/],
  ];
  const height = 40;
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
  async function waitFor(find, label, timeout = 15000) {
    const end = performance.now() + timeout;
    while (performance.now() < end) {
      const result = find();
      if (result) return result;
      await delay(50);
    }
    const error = new Error(`Timed out waiting for ${label}`);
    error.snapshot = pageSnapshot();
    throw error;
  }
  const label = element => element.getAttribute("aria-label") || element.title || element.textContent.trim().slice(0, 80);
  const rectangle = ({x, y, width, height}) => ({x, y, width, height});
  const visible = element => element.getClientRects().length && getComputedStyle(element).visibility === "visible"
    && !element.closest('[inert], [aria-hidden="true"]');
  const labeled = pattern => [...document.querySelectorAll('[aria-label]')]
    .find(element => pattern.test(element.getAttribute("aria-label")) && visible(element));
  const sidebarButton = () => labeled(/^(Show sidebar|Hide sidebar|显示侧栏|隐藏侧栏)$/);
  const isExpanded = button => button.getAttribute("aria-expanded") === "true";
  function press(control) {
    // NSH handles Return on a focused control through its press pipeline.
    control.focus({preventScroll: true});
    control.dispatchEvent(new KeyboardEvent("keydown", {
      key: "Enter", code: "Enter", bubbles: true, cancelable: true,
    }));
  }
  const sidebar = async expanded => {
    const button = await waitFor(sidebarButton, "title band sidebar button");
    if (isExpanded(button) !== expanded) press(button);
    await waitFor(() => sidebarButton() && isExpanded(sidebarButton()) === expanded, `sidebar expanded=${expanded}`);
  };
  async function setScheme(scheme) {
    await sidebar(true);
    const picker = () => labeled(/^(Panel theme|Panel 主题)$/);
    const choice = () => document.querySelector(`[data-testid="Panel theme ${scheme}"], [data-testid="Panel 主题 ${scheme}"]`);
    const select = () => waitFor(() => {
      const option = choice();
      return option && visible(option) && option;
    }, `theme ${scheme}`);
    const theme = await waitFor(picker, "Panel theme picker");
    const checked = option => option.checked === true || option.getAttribute("aria-checked") === "true";
    press(theme);
    const option = await select();
    if (!checked(option)) {
      press(option);
      await waitFor(() => !isExpanded(picker()), "closed theme picker after selection");
      press(picker());
      if (!checked(await select())) throw new Error(`Theme selection did not switch to ${scheme}`);
    }
    press(picker());
    await waitFor(() => !isExpanded(picker()), "closed theme picker");
  }
  const mainPane = () => document.querySelector('main, [role="main"]');
  const pageMarker = selector => [...(mainPane()?.querySelectorAll(selector) ?? [])].find(visible);
  function hasLoadingLabel(pattern) {
    // NSH puts each Text's runs and their line-break characters in one wrapper.
    const runs = mainPane()?.querySelectorAll('.nsh-run') ?? [];
    const labels = new Set(Array.from(runs, run => run.parentElement));
    return [...labels].some(element => pattern.test(element.textContent.trim()) && visible(element));
  }
  function pageSnapshot() {
    const labeledElements = document.querySelectorAll('[aria-label]');
    const fields = [...document.querySelectorAll('input, textarea')];
    const fieldValues = [...new Set(fields.map(field => field.value).filter(Boolean))]
      .sort((left, right) => right.length - left.length);
    const redact = (text, limit = 200) => {
      if (text == null) return null;
      let safe = text.replace(/aleph-(bt|dt)?-?[0-9a-f-]{8,}/gi, '[redacted]');
      for (const value of fieldValues) safe = safe.replaceAll(value, '[redacted]');
      return safe.slice(0, limit);
    };
    return {
      href: redact(location.href),
      hash: redact(location.hash),
      readyState: document.readyState,
      hasMain: Boolean(mainPane()),
      ariaLabelCount: labeledElements.length,
      ariaLabels: Array.from(labeledElements).slice(0, 40).map(element => redact(element.getAttribute('aria-label'))),
      fieldCount: fields.length,
      fields: fields.slice(0, 40).map(field => ({
        placeholder: redact(field.getAttribute('placeholder')),
        ariaLabel: redact(field.getAttribute('aria-label')),
      })),
      hasSidebarButton: Boolean(sidebarButton()),
      hasComposer: Boolean(document.querySelector(ALEPH_CHAT_COMPOSER)),
      bodyText: redact(document.body?.innerText, 400),
    };
  }
  function scroller() {
    const main = mainPane();
    if (!main) throw new Error("Panel main region missing");
    // Prefer the largest visible vertical scroller in the main pane.
    return [main, ...main.querySelectorAll('*')]
      .filter(element => visible(element) && element.clientHeight > 0
        && element.scrollHeight > element.clientHeight && /^(auto|scroll)$/.test(getComputedStyle(element).overflowY))
      .sort((a, b) => b.clientHeight * b.clientWidth - a.clientHeight * a.clientWidth)[0];
  }
  async function settleScroll(marker, loading, position) {
    let timer;
    let stopped = false;
    const timeout = new Promise(resolve => { timer = setTimeout(() => resolve(null), 10000); });
    const settle = async () => {
      let previous;
      let placed = false;
      let settledFrames = 0;
      while (!stopped) {
        await frame();
        if (stopped) return null;
        if (!pageMarker(marker) || (loading && hasLoadingLabel(loading))) {
          previous = undefined;
          placed = false;
          settledFrames = 0;
          continue;
        }
        const area = scroller();
        const max = area ? area.scrollHeight - area.clientHeight : 0;
        if (previous?.area !== area || previous?.max !== max) {
          previous = {area, max};
          placed = false;
          settledFrames = 0;
          continue;
        }
        if (!placed) {
          if (area) area.scrollTop = position === "rest" ? 0 : max / 2;
          placed = true;
        } else if (++settledFrames === 2) {
          return {scrollTop: area?.scrollTop ?? 0, scrollMax: max};
        }
      }
      return null;
    };
    try {
      return await Promise.race([settle(), timeout]);
    } finally {
      stopped = true;
      clearTimeout(timer);
    }
  }
  function bandSample() {
    const button = sidebarButton();
    let band = button?.parentElement;
    while (band) {
      const bounds = band.getBoundingClientRect();
      if (Math.abs(bounds.y) < 1 && Math.abs(bounds.height - height) < 1 && Math.abs(bounds.width - innerWidth) < 1) break;
      band = band.parentElement;
    }
    if (!band) throw new Error("40pt title band not found");
    const selector = 'button, a[href], input, select, textarea, summary, [contenteditable="true"],'
      + ' [role="button"], [role="link"], [role="tab"], [role="menuitem"], [role="radio"], [role="checkbox"],'
      + ' [role="combobox"], [role="textbox"], [role="option"], [role="slider"], [role="switch"], [tabindex="0"]';
    const controls = [...document.querySelectorAll(selector)].filter(visible);
    const describe = element => ({label: label(element), tag: element.tagName, role: element.getAttribute("role"),
      testID: element.getAttribute("data-testid"), rect: rectangle(element.getBoundingClientRect())});
    const overlap = controls.filter(element => {
      if (band.contains(element) || element.contains(band)) return false;
      const bounds = element.getBoundingClientRect();
      if (bounds.width <= 0 || bounds.height <= 0 || bounds.top >= height || bounds.bottom <= 0
          || bounds.right <= 0 || bounds.left >= innerWidth) return false;
      // A scroller can hide the portion of a child whose DOM rect reaches the band.
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        if (getComputedStyle(parent).overflowY !== "visible" && parent.getBoundingClientRect().top >= height) return false;
      }
      return true;
    });
    return {rect: rectangle(band.getBoundingClientRect()), controls: controls.filter(element => band.contains(element)).map(describe),
      overlap: overlap.map(describe), sidebarExpanded: isExpanded(button), scheme: getComputedStyle(document.documentElement).colorScheme};
  }
  const navigate = hash => {
    history.replaceState(null, "", hash);
    window.dispatchEvent(new PopStateEvent("popstate", {state: null}));
  };
  emit("title-band-ready");
  // Shell enables the title-band Alerts control only after the connection and live slots are ready.
  const connected = () => {
    const alerts = labeled(/^(Alerts|通知)$/);
    return sidebarButton() && alerts && !alerts.disabled && alerts.getAttribute("aria-disabled") !== "true";
  };
  const pairing = () => document.querySelector('input[placeholder="Pairing ticket or device token"], input[placeholder="aleph-bt-… or aleph-…"]');
  let pairingSeen = false;
  const checkConnection = () => {
    if (pairing()) {
      if (!pairingSeen) {
        pairingSeen = true;
        emit("title-band-pairing");
      }
      return false;
    }
    return connected();
  };
  await waitFor(() => checkConnection() || pairingSeen, "connected Panel or pairing form");
  await waitFor(checkConnection, "connected Panel", 45000);
  navigate("#/chat");
  await waitFor(() => pageMarker(ALEPH_CHAT_COMPOSER), "rendered chat page");
  emit("title-band-mounted");
  for (const scheme of ["light", "dark"]) {
    await setScheme(scheme);
    for (const [tab, hash, marker, loading] of tabs) {
      navigate(hash);
      for (const expanded of [true, false]) {
        await sidebar(expanded);
        for (const position of ["rest", "middle"]) {
          const scroll = await settleScroll(marker, loading, position);
          if (!scroll) {
            const side = expanded ? "open" : "closed";
            emit("title-band-incomplete", {message: `${tab}/${scheme}/sidebar-${side}/${position}: `
              + "timed out after 10 s waiting for page content to finish loading and scrollMax to stabilize",
              snapshot: pageSnapshot()});
            emit("close-requested");
            return;
          }
          emit("title-band-sample", {tab, hash: location.hash, scheme, expanded, position,
            renderedTab: tab, ...scroll, viewportHeight: window.innerHeight,
            page: mainPane()?.innerText.slice(0, 200), band: bandSample()});
          // Give the synchronous window capture time to finish before changing the UI.
          await delay(1600);
        }
      }
    }
  }
  emit("title-band-complete");
  emit("close-requested");
}
