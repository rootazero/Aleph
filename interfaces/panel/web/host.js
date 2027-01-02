import { createTranslator, resolveLocale } from "./i18n.generated.js";

// The web host of the TSX Panel (nsh.json `web.host`). The page plays the
// embedding app: it answers the shell's `host.call(...)` over the Gateway's
// Protocol v1 WebSocket on the same origin, the way the desktop host answers
// them over local IPC.
//
// Host functions (granted in nsh.json `capabilities.host`):
//   "aleph.rpc"        { method, params, voice_binding? } -> { result } | { error: { code, message } }
//   "aleph.pair"       { bootstrap_ticket } | { device_token } -> { result: null } | { error }
//   "aleph.connect"    null -> opens a new socket (after a drop)
//   "aleph.disconnect" null -> retires this Panel's socket
//   "aleph.connection" null -> the current connection state
//   "aleph.initialRoute" null -> the current Web navigation intent, if recognized
//   "aleph.panelLanguage" locale -> use the Panel locale for the document and host messages
//   "aleph.navigate"    { section, replace? } -> navigates the Web host
// Host events:
//   "aleph.connection" { state, endpoint, subject, pairing, voice_binding? }
//   "aleph.route.changed" { section } | null — browser history changed
//   "aleph.voice.visibility" { visible }
//   "aleph.chat.foreground" boolean
//   "aleph.event"      { topic, data } — a live frame the Gateway pushed after
//                      `live_events` was negotiated: `stream.<type>` frames
//                      carry the event as `data`, `event` frames their own
//                      `{ topic, data }`. Same shape as the desktop host.
//
// Wire: binary WebSocket messages, each one frame of a 4-byte big-endian
// payload length and UTF-8 JSON (`shared/protocol/src/framing.rs`), first
// frame `system.hello`. Golden vectors: `shared/protocol/tests/fixtures/v1_frames.json`.

const SUBPROTOCOL = "aleph.protocol.v1";
const DASHBOARD_ROUTES = new Map([
  ["#/dashboard", "dashboard"],
  ["#/dashboard/overview", "overview"],
  ["#/dashboard/runtimes", "runtimes"],
  ["#/dashboard/cron", "jobs"],
  ["#/dashboard/tasks", "tasks"],
  ["#/dashboard/subagents", "subagents"],
  ["#/dashboard/heartbeat", "heartbeat"],
  ["#/dashboard/trace", "trace"],
  ["#/extensions", "extensions"],
  ["#/dashboard/logs", "logs"],
  ["#/dashboard/usage", "usage"],
  ["#/dashboard/sessions", "sessions"],
]);
const SECTION_ROUTES = new Map([...DASHBOARD_ROUTES].map(([path, section]) => [section, path]));
const SETTINGS_SECTIONS = ["all", "general", "appearance", "behavior", "shortcuts", "menu", "providers", "embedding-providers", "execution", "sessions", "skills", "memory", "browser", "network", "workspaces", "mcp", "acp", "search", "reranking-providers", "generation-providers", "policies", "security", "channels", "plugins", "commands", "capability-groups"];
const SETTINGS_ROUTES = new Map(SETTINGS_SECTIONS.map((section) => [
  section === "all" ? "#/settings" : `#/settings/${section}`, section,
]));
const SETTINGS_PATHS = new Map([...SETTINGS_ROUTES].map(([path, section]) => [section, path]));
const MODULE_ROUTES = new Map([
  ["#/agents", { module: "aleph:agents" }],
  ["#/chat", { module: "aleph:chat" }],
  ["#/chat/history", { section: "sessions" }],
  ["#/dashboard/memory", { module: "aleph:memory-nebula", view: "table" }],
  ["#/memory", { module: "aleph:memory-nebula" }],
  ["#/memory?view=table", { module: "aleph:memory-nebula", view: "table" }],
  ["#/projects", { module: "aleph:projects" }],
  ["#/teams", { module: "aleph:teams" }],
  ["#/terminal", { module: "aleph:terminal" }],
]);
const AGENT_TABS = new Set(["overview", "files", "skills", "channels", "teams"]);
const validAgentId = (id) => typeof id === "string" && id.length > 0 && id.length <= 256
  && !/[\u0000-\u001f\u007f]/.test(id);

function agentRoute(hash) {
  const match = /^#\/agents\/([^/?#]+)(?:\/([^/?#]+))?$/.exec(hash);
  if (!match) return null;
  try {
    const agent = decodeURIComponent(match[1]);
    const tab = AGENT_TABS.has(match[2]) ? match[2] : "overview";
    return validAgentId(agent) ? { module: "aleph:agents", agent, tab } : null;
  } catch {
    return null;
  }
}

const HEADER_BYTES = 4;
// The Web v1 endpoint's cap; `system.hello` limits replace it once connected.
const DEFAULT_MAX_PAYLOAD = 1024 * 1024;
// `aleph_protocol::panel::PANEL_HOST_UNAVAILABLE`: produced here, never by the Gateway.
const HOST_UNAVAILABLE = -32090;
const AUTH_REQUIRED = -32000;
const AUTH_FAILED = -32001;
const PERMISSION_DENIED = -32008;
const INVALID_PARAMS = -32602;
const INVALID_REQUEST = -32600;
const HELLO_ID = 1;
const VOICE_CANCEL = "voice.turn.cancel";
// Match Gateway's per-connection fail-closed cancellation bound.
const VOICE_CANCELLED_TURNS_MAX = 32;
const VOICE_QUEUE_MAX_REQUESTS = 4;
const VOICE_QUEUE_MAX_BYTES = DEFAULT_MAX_PAYLOAD;
const VOICE_RUN_CLEANUP_MAX_BYTES = 4096;

/** One frame: the payload's byte length, big-endian, then the payload. */
export function encodeFrame(text, maxPayload) {
  const payload = new TextEncoder().encode(text);
  if (payload.length === 0) throw new Error("empty frame");
  if (payload.length > maxPayload) throw new Error("oversize frame");
  const bytes = new Uint8Array(HEADER_BYTES + payload.length);
  new DataView(bytes.buffer).setUint32(0, payload.length);
  bytes.set(payload, HEADER_BYTES);
  return bytes;
}

/** The payload of exactly one frame; anything else throws. */
export function decodeFrame(bytes, maxPayload) {
  if (bytes.length < HEADER_BYTES) throw new Error("frame shorter than its length prefix");
  const length = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(0);
  if (length === 0) throw new Error("empty frame");
  if (length > maxPayload) throw new Error("oversize frame");
  if (bytes.length !== HEADER_BYTES + length) throw new Error("frame length does not match its prefix");
  return new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(HEADER_BYTES));
}

/** The first request on every socket. Key order is part of the golden vector. */
const HELLO_PROTOCOL = { major: 1, minor: 0 };
const HELLO_FEATURES = ["live_events", "chat_transcript", "workspace_tray", "workspace_v1", "workspace_sheet_v1", "workspace_design_v1", "workspace_design_review_v1", "workspace_document_v1", "workspace_catalog_v1", "workspace_catalog_v2", "workspace_selection_v2", "workspace_selection_v3", "workspace_selection_v4", "workspace_apps_v1", "workspace_trade_v1", "workspace_trade_time_v1"];

export function helloPayload(id) {
  return JSON.stringify({
    jsonrpc: "2.0",
    id,
    method: "system.hello",
    params: {
      protocol: HELLO_PROTOCOL,
      client: { name: "aleph-panel", version: "0.1.0", platform: "web", ui_runtime: "nsh" },
      features: HELLO_FEATURES,
    },
  });
}

// Offline retention, design review and selections require a complete grant. The live connection accepts legacy replies.
function validHello(message, chatAnswerGranted, selectionSourceGranted) {
  const { protocol, server, connection_id, features, limits, subject, first_ai_required } = message.result;
  const nonblank = value => typeof value === "string" && value.trim().length > 0;
  const granted = new Set(features);
  return message.jsonrpc === "2.0" && !("method" in message) && !("error" in message) &&
    protocol?.major === HELLO_PROTOCOL.major && Number.isInteger(protocol.minor) &&
    protocol.minor >= 0 && protocol.minor <= HELLO_PROTOCOL.minor &&
    nonblank(server?.name) && nonblank(server.version) && nonblank(connection_id) && nonblank(subject) &&
    (first_ai_required === undefined || typeof first_ai_required === "boolean") &&
    Number.isSafeInteger(limits.max_message_bytes) && limits.max_message_bytes > 0 &&
    Number.isInteger(limits.max_inflight_requests) && limits.max_inflight_requests > 0 && limits.max_inflight_requests <= 0xffffffff &&
    granted.size === features.length && features.every(feature => HELLO_FEATURES.includes(feature)) &&
    (!granted.has("workspace_apps_v1") || (granted.has("live_events") && granted.has("workspace_catalog_v2"))) &&
    (!granted.has("workspace_design_review_v1") ||
      (granted.has("live_events") && granted.has("workspace_design_v1") && granted.has("workspace_catalog_v2"))) &&
    (!(granted.has("workspace_selection_v2") || granted.has("workspace_selection_v4")) || chatAnswerGranted) &&
    (!granted.has("workspace_selection_v3") || (chatAnswerGranted && selectionSourceGranted)) &&
    (!granted.has("chat_transcript") || granted.has("live_events")) &&
    (!granted.has("workspace_catalog_v2") || (granted.has("workspace_v1") && granted.has("workspace_catalog_v1")));
}

const failure = (code, message, data) => ({ error: { code, message, ...(data === undefined ? {} : { data }) } });

function voiceTurnKey(id) {
  if (typeof id !== "string") return null;
  // Match Gateway UUID spellings so aliases cannot bypass local cancellation.
  if (id.length === 32 && /^[\da-f]{32}$/i.test(id)) return id.toLowerCase();
  const uuid = id.startsWith("urn:uuid:") ? id.slice(9)
    : id.startsWith("{") && id.endsWith("}") ? id.slice(1, -1) : id;
  if (uuid.length !== 36 || !/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(uuid)) return null;
  return uuid.replace(/-/g, "").toLowerCase();
}

const VIEWER_ASSET_PATH = "/v1/panel/viewer.html";
const VIEWER_PAGE_PATH = "/viewer/browser";

function createViewerHost(player, env) {
  const { location } = env;
  const lifetime = new env.AbortController();
  let socket = null;
  let timer = null;
  let initialized = false;
  let streamed = false;

  function stop(notify) {
    if (lifetime.signal.aborted) return;
    lifetime.abort();
    env.clearTimeout(timer);
    if (socket) {
      socket.onopen = socket.onmessage = socket.onclose = socket.onerror = null;
      socket.close();
      socket = null;
    }
    if (notify) player.hostEvent("aleph.viewer.closed", null);
  }
  env.addEventListener("pagehide", () => stop(true), { once: true });

  async function request({ url, body, timeout, limit }) {
    const endpoint = new URL(url);
    if (endpoint.origin !== location.origin || endpoint.search || endpoint.hash || endpoint.username || endpoint.password ||
        ![`${VIEWER_PAGE_PATH}/consume`, `${VIEWER_PAGE_PATH}/exchange`].includes(endpoint.pathname)) {
      throw new Error("invalid Viewer endpoint");
    }
    const deadline = env.AbortSignal.any([lifetime.signal, env.AbortSignal.timeout(timeout)]);
    const response = await env.fetch(endpoint.href, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
      credentials: "omit", redirect: "error", referrerPolicy: "no-referrer", cache: "no-store", signal: deadline,
    });
    if (!response.ok) {
      await response.body?.cancel();
      return { status: response.status, body: "" };
    }
    const reader = response.body?.getReader();
    if (!reader) throw new Error("missing Viewer response body");
    const decoder = new env.TextDecoder("utf-8", { fatal: true });
    let received = 0;
    let text = "";
    try {
      for (;;) {
        const chunk = await reader.read();
        if (chunk.done) return { status: response.status, body: text + decoder.decode() };
        received += chunk.value.byteLength;
        if (received > limit) {
          await reader.cancel();
          return { status: 413, body: "" };
        }
        text += decoder.decode(chunk.value, { stream: true });
      }
    } finally {
      reader.releaseLock();
    }
  }

  function stream({ url, hello, timeout, binaryLimit, textLimit }) {
    if (streamed || lifetime.signal.aborted || url !== `${location.origin.replace(/^http/, "ws")}${VIEWER_PAGE_PATH}/ws`) {
      throw new Error("invalid Viewer WebSocket");
    }
    streamed = true;
    socket = new env.WebSocket(url);
    socket.binaryType = "arraybuffer";
    timer = env.setTimeout(() => stop(true), timeout);
    socket.onopen = () => {
      try {
        socket.send(hello);
      } catch {
        stop(true);
      } finally {
        hello = null;
      }
    };
    socket.onclose = socket.onerror = () => stop(true);
    socket.onmessage = ({ data }) => {
      if (typeof data === "string") {
        if (data.length > textLimit) stop(true);
        else player.hostEvent("aleph.viewer.text", data);
        return;
      }
      if (!(data instanceof env.ArrayBuffer) || data.byteLength === 0 || data.byteLength > binaryLimit) return;
      const bytes = new Uint8Array(data);
      let binary = "";
      for (let offset = 0; offset < bytes.length; offset += 8192) {
        binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
      }
      player.hostEvent("aleph.viewer.frame", env.btoa(binary));
    };
  }

  return {
    async call(name, data) {
      switch (name) {
        case "aleph.appSurface": return "viewer";
        case "aleph.viewer.begin": {
          if (initialized) return null;
          initialized = true;
          const fragment = location.search ? "" : location.hash;
          env.history.replaceState(null, "", VIEWER_PAGE_PATH);
          return { origin: location.origin, fragment };
        }
        case "aleph.viewer.request": return request(data);
        case "aleph.viewer.stream": stream(data); return null;
        case "aleph.viewer.authenticated": env.clearTimeout(timer); return null;
        case "aleph.viewer.stop": stop(false); return null;
        default: throw new Error(`no Viewer host function ${name}`);
      }
    },
    post() {},
  };
}

export async function createHost(player, env = globalThis) {
  try {
    if (env.document?.documentElement) {
      env.document.documentElement.lang = resolveLocale(env.navigator?.language ?? "en");
    }
    return await initializeHost(player, env);
  } catch (error) {
    const t = createTranslator(() => resolveLocale(env.navigator?.language ?? "en"));
    if (env.document?.body) {
      const detail = error instanceof Error ? error.message : String(error);
      env.document.body.textContent = t("web.load_failed", { detail });
    }
    throw error;
  }
}

const compositionListeners = new WeakMap();

// NSH handles pointerdown before the browser's focus change. Waiting for click
// or cancelling mousedown lets Chromium commit the unfinished preedit first.
function protectChatComposition(player, env) {
  if (!env.document || !env.addEventListener) return;
  compositionListeners.get(env)?.abort();
  const controller = new AbortController();
  compositionListeners.set(env, controller);
  const options = { capture: true, signal: controller.signal };
  let composing = null;
  env.addEventListener("compositionstart", ({ target }) => {
    composing = target?.closest?.('[data-testid="chat-message-input"]') ? target : null;
  }, options);
  const finish = ({ target }) => {
    if (target === composing) composing = null;
  };
  env.addEventListener("compositionend", finish, options);
  env.addEventListener("blur", finish, options);
  env.addEventListener("pagehide", () => { composing = null; }, options);
  env.addEventListener("pointerdown", event => {
    if (event.button !== 0 || !composing || env.document.activeElement !== composing ||
        !event.target?.closest?.('[data-testid="panel-workspace-toggle"]')) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    player.hostEvent("aleph.workspace.compositionBlocked", null);
  }, options);
}

async function initializeHost(player, env) {
  if (env.location?.pathname === VIEWER_ASSET_PATH) return createViewerHost(player, env);
  let panelLocale;
  const t = createTranslator(() => panelLocale ?? resolveLocale(env.navigator?.language ?? "en"));
  protectChatComposition(player, env);
  const cancelledVoiceTurn = () => failure(HOST_UNAVAILABLE, t("web.cancelled"));
  // Without a page origin or WebSocket (an embedding runtime that is not a
  // browser) the host loads, reports "unavailable" and never connects.
  const supported = typeof env.WebSocket === "function" && typeof env.location?.origin === "string";
  const endpoint = supported ? env.location.origin : "";
  const location = env.location;
  const currentRoute = () => {
    if (location?.pathname !== "/v1/panel/" || location.search) return null;
    if (location.hash === "#/dashboard/memory" || location.hash === "#/dashboard/memory?view=table") {
      env.history.replaceState(null, "", "/v1/panel/#/memory?view=table");
    }
    if (location.hash === "#/more" || location.hash === "#/more/") return { overlay: "more" };
    if (location.hash === "#/more/alerts") return { overlay: "alerts" };
    const settings = SETTINGS_ROUTES.get(location.hash) ?? /^#\/settings\/(channels\/[a-z0-9_]+)$/.exec(location.hash)?.[1];
    if (settings) return { settings };
    const section = DASHBOARD_ROUTES.get(location.hash);
    if (section) return { section };
    const moduleRoute = MODULE_ROUTES.get(location.hash) ?? agentRoute(location.hash);
    if (moduleRoute) return moduleRoute;
    if (location.hash.startsWith("#/panel/")) return { community: location.hash.slice(1) };
    const canvas = /^#\/canvas\/([a-zA-Z0-9_-]{1,128})$/.exec(location.hash)?.[1];
    if (canvas) return { canvas };
    // An ordinary entry without a fragment preserves the saved layout. An
    // explicit but unknown fragment falls back to Overview instead.
    return location.hash ? { section: "overview" } : null;
  };
  const url = `${endpoint.replace(/^http/, "ws")}/v1/ws`;

  let socket = null;
  let state = { state: supported ? "connecting" : "unavailable", endpoint, subject: null, pairing: false };
  let maxPayload = DEFAULT_MAX_PAYLOAD;
  let maxInflight = 1;
  let nextId = HELLO_ID + 1;
  // Calls not yet sent, and calls sent and not yet answered (by request id).
  let queued = [];
  let voiceQueuedCount = 0;
  let voiceQueuedBytes = 0;
  let inflight = new Map();
  let cancelling = null;
  let runCleanupReserved = false;
  const cancelledTurns = new Set();
  let cancellationOverflow = false;
  let pageHidden = false;
  const isVisible = () => !pageHidden && env.document?.visibilityState !== "hidden";
  const voice = createVoiceIo(player, env, () => state.state === "connected" && isVisible());
  async function readDownloadChunks(data, current) {
    const chunkSize = 700 * 1024;
    const chunks = [];
    let filename;
    let offset = 0;
    do {
      const { result } = await rpc(data.source === "tray"
        ? { method: "artifacts.tray", params: { op: "read", id: data.id, offset } }
        : { method: "memory.sessions.preview", params: {
          session_id: data.session_key, section: "attachment_chunk", attachment_id: data.id, offset,
        } });
      const expected = Math.min(chunkSize, data.size - offset);
      const encoded = data.source === "tray" && Array.isArray(result?.data) && result.data.every((part) => typeof part === "string")
        ? result.data.join("") : result?.data;
      if (!current() || result?.size !== data.size || result.offset !== offset ||
          typeof result.filename !== "string" || !result.filename || /[\\/:\x00-\x1f]/.test(result.filename) ||
          (filename !== undefined && filename !== result.filename) ||
          typeof encoded !== "string" || encoded.length !== Math.ceil(expected / 3) * 4) {
        throw new Error("Invalid file download chunk");
      }
      filename = result.filename;
      const bytes = Uint8Array.from(env.atob(encoded), (char) => char.charCodeAt(0));
      if (bytes.byteLength !== expected) throw new Error("Invalid file download length");
      chunks.push(bytes);
      offset += expected;
    } while (offset < data.size);
    return { blob: new Blob(chunks), filename };
  }

  function downloadBlob(blob, filename) {
    const url = env.URL.createObjectURL(blob);
    const link = env.document.createElement("a");
    try {
      link.href = url;
      link.download = filename;
      env.document.body.append(link);
      link.click();
    } finally {
      link.remove();
      env.setTimeout(() => env.URL.revokeObjectURL(url), 1_000);
    }
    return { ok: true };
  }

  function saveGeneratedExport(data, kind) {
    if (state.state !== "connected" || !isVisible() || !env.document?.body || typeof data?.content !== "string") {
      return failure(HOST_UNAVAILABLE, t("web.export_unavailable"));
    }
    const limit = 8 * 1024 * 1024;
    try {
      let blob, filename;
      if (kind === "memory" && (data.format == null || data.format === "json")) {
        blob = new Blob([data.content], { type: "application/json" });
        filename = "aleph-memory.json";
      } else if (kind === "memory" && data.format === "markdown") {
        blob = new Blob([data.content], { type: "text/markdown;charset=utf-8" });
        filename = "aleph-memory.md";
      } else if (kind === "canvas" && data.format === "svg") {
        blob = new Blob([data.content], { type: "image/svg+xml" });
        filename = "aleph-canvas.svg";
      } else if (kind === "canvas" && data.format === "png" && data.content.length <= 4 * Math.ceil(limit / 3)) {
        const bytes = Uint8Array.from(atob(data.content), (character) => character.charCodeAt(0));
        blob = new Blob([bytes], { type: "image/png" });
        filename = "aleph-canvas.png";
      } else {
        return failure(HOST_UNAVAILABLE, kind === "canvas" ? t("web.invalid_canvas") : t("web.invalid_memory"));
      }
      if (blob.size > limit) return failure(HOST_UNAVAILABLE, t("web.export_large"));
      return downloadBlob(blob, filename);
    } catch {
      return failure(HOST_UNAVAILABLE, t("web.export_unavailable"));
    }
  }

  async function downloadArtifact(data) {
    const boundSocket = socket;
    const current = () => state.state === "connected" && socket === boundSocket && isVisible();
    if (!current() || !data || (data.source !== "tray" && typeof data.session_key !== "string") || typeof data.id !== "string" ||
        !Number.isSafeInteger(data.size) || data.size < 0 || !env.document?.body) {
      return failure(HOST_UNAVAILABLE, t("web.download_unavailable"));
    }
    try {
      let blob, filename;
      if (data.source === "archive" || data.source === "tray") {
        if (data.size > 50 * 1024 * 1024) return failure(HOST_UNAVAILABLE, t("web.file_large"));
        ({ blob, filename } = await readDownloadChunks(data, current));
      } else {
        const response = await env.fetch("/v1/artifacts/download", {
          method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ session_key: data.session_key, id: data.id }),
        });
        const disposition = response.headers.get("content-disposition");
        const encodedName = /^attachment;.*; filename\*=UTF-8''([^;]+)$/.exec(disposition ?? "")?.[1];
        if (!current() || !response.ok || !encodedName || response.headers.get("content-length") !== String(data.size)) {
          await response.body?.cancel();
          return failure(HOST_UNAVAILABLE, t("web.download_unavailable"));
        }
        filename = decodeURIComponent(encodedName);
        blob = await response.blob();
      }
      if (!current() || blob.size !== data.size) return failure(HOST_UNAVAILABLE, t("web.file_unavailable"));
      return downloadBlob(blob, filename);
    } catch {
      return failure(HOST_UNAVAILABLE, t("web.download_unavailable"));
    }
  }

  const publishForeground = () => {
    if (typeof env.document?.hasFocus === "function") {
      player.hostEvent("aleph.chat.foreground", isVisible() && env.document.hasFocus());
    }
  };
  env.addEventListener?.("focus", publishForeground);
  env.addEventListener?.("blur", publishForeground);
  const publishVisibility = (reason) => {
    publishForeground();
    const visible = isVisible();
    if (!visible) {
      dropQueuedMedia();
      voice.close(reason);
    }
    player.hostEvent("aleph.voice.visibility", { visible });
  };
  env.addEventListener?.("pagehide", () => {
    pageHidden = true;
    publishVisibility("voice page disposed");
  });
  env.addEventListener?.("pageshow", () => {
    if (pageHidden) voice.forgetPlaybackReceipt();
    pageHidden = false;
    publishVisibility("voice page hidden");
  });
  env.document?.addEventListener?.("visibilitychange", () => publishVisibility("voice page hidden"));

  const publish = (next) => {
    state = { ...state, ...next };
    if (next.transportInterrupted !== true) delete state.transportInterrupted;
    if (state.state !== "connected") {
      delete state.voice_binding;
      delete state.workspace_tray;
      delete state.workspace_v1;
      delete state.workspace_selection_v2;
      delete state.workspace_selection_v3;
      delete state.workspace_selection_v3_paragraph;
      delete state.workspace_selection_v3_time;
      delete state.workspace_selection_v4;
      delete state.workspace_apps_v1;
      delete state.workspace_design_review_v1;
      delete state.max_message_bytes;
      delete state.live_events;
      delete state.can_disconnect;
    }
    player.hostEvent("aleph.connection", state);
  };

  const failAll = (message) => {
    const waiting = [...queued, ...inflight.values()];
    if (cancelling) waiting.push(cancelling);
    queued = [];
    voiceQueuedCount = voiceQueuedBytes = 0;
    cancelledTurns.clear();
    cancellationOverflow = false;
    voice.forgetPlaybackReceipt();
    inflight = new Map();
    cancelling = null;
    for (const call of waiting) call.resolve(failure(HOST_UNAVAILABLE, message));
  };

  const bindingMatches = (boundSocket, binding) => state.state === "connected" &&
    !!boundSocket && boundSocket === socket && typeof binding === "string" && binding === state.voice_binding;
  function rememberCancellation(turnKey) {
    if (cancelledTurns.has(turnKey)) return;
    if (cancelledTurns.size === VOICE_CANCELLED_TURNS_MAX) cancellationOverflow = true;
    else cancelledTurns.add(turnKey);
  }
  const releaseQueueBudget = (call) => {
    if (call.bytes && !call.runCleanup) {
      voiceQueuedCount--;
      voiceQueuedBytes -= call.bytes.byteLength;
    }
  };
  function dropQueuedMedia(turnKey) {
    if (!voiceQueuedCount) return;
    queued = queued.filter((call) => {
      if (!call.turnKey || (turnKey !== undefined && call.turnKey !== turnKey) ||
          !bindingMatches(call.boundSocket, call.binding)) return true;
      rememberCancellation(call.turnKey);
      releaseQueueBudget(call);
      call.resolve(cancelledVoiceTurn());
      return false;
    });
  }
  const requestFrame = (id, method, params) => encodeFrame(JSON.stringify({ jsonrpc: "2.0", id, method, params }), maxPayload);
  const oversizedRequest = () => failure(INVALID_REQUEST, t("web.request_large"));
  const send = (call, control = false) => {
    const current = socket;
    if (call.boundSocket && !bindingMatches(call.boundSocket, call.binding)) {
      call.resolve(failure(HOST_UNAVAILABLE, t("web.binding_changed")));
      return;
    }
    const id = call.id ?? nextId++;
    let bytes;
    try {
      bytes = call.bytes ?? requestFrame(id, call.method, call.params);
    } catch {
      call.resolve(oversizedRequest());
      return;
    }
    if (control) cancelling = { id, resolve: call.resolve };
    else inflight.set(id, { resolve: call.resolve });
    current.send(bytes);
  };
  const pump = () => {
    while (state.state === "connected" && queued.length > 0 && inflight.size < maxInflight) {
      const call = queued.shift();
      releaseQueueBudget(call);
      send(call);
    }
  };

  // A pushed frame: a notification (no id) after hello. Anything without a
  // topic is unreadable and ends the connection, like any other bad frame.
  let toolPresentationGranted = false;
  let chatAnswerGranted = false;
  let interruptionBlocked = false;
  const deliver = (message) => {
    const params = message.params;
    const event =
      message.method === "event"
        ? { topic: params?.topic, data: params?.data ?? null }
        : { topic: message.method, data: params ?? null };
    if (typeof event.topic !== "string") throw new Error("event without a topic");
    if (message.method === "stream.chat_answer") {
      if (message.jsonrpc !== "2.0" || !chatAnswerGranted || params?.type !== "chat_answer" || "topic" in params) return;
    } else if (params?.topic === "stream.chat_answer" || params?.type === "chat_answer" ||
               event.data?.type === "chat_answer") {
      return;
    }
    if (event.topic === "stream.chat_tool" && !toolPresentationGranted) return;
    player.hostEvent("aleph.event", event);
  };

  const answer = (message) => {
    if (state.state === "connected" && typeof message.method === "string" && !("id" in message)) {
      deliver(message);
      return;
    }
    if (state.state === "connecting") {
      if (message.id !== HELLO_ID) throw new Error("answer before hello");
      if (message.error) {
        // The Gateway refuses hello only for its own reasons; pairing again can't fix them.
        publish({ state: "unavailable", subject: null, pairing: message.error.code === AUTH_REQUIRED });
        socket.close();
        return;
      }
      maxPayload = Math.min(DEFAULT_MAX_PAYLOAD, message.result.limits.max_message_bytes);
      maxInflight = Math.max(1, message.result.limits.max_inflight_requests);
      const features = message.result.features;
      if (!Array.isArray(features) || !features.every(feature => typeof feature === "string")) throw new Error("invalid hello features");
      const live_events = features.includes("live_events");
      toolPresentationGranted = live_events && features.includes("chat_transcript");
      chatAnswerGranted = toolPresentationGranted && features.includes("workspace_v1") &&
        features.includes("workspace_catalog_v1") && features.includes("workspace_catalog_v2");
      const paragraph = features.includes("workspace_document_v1");
      const time = features.includes("workspace_trade_v1") && features.includes("workspace_trade_time_v1");
      const valid = validHello(message, chatAnswerGranted, paragraph || time);
      if (!valid) interruptionBlocked = true;
      const workspace_design_review_v1 = valid && features.includes("workspace_design_review_v1");
      const workspace_selection_v2 = valid && features.includes("workspace_selection_v2");
      const workspace_apps_v1 = valid && features.includes("workspace_apps_v1");
      const workspace_selection_v4 = valid && features.includes("workspace_selection_v4");
      const workspace_selection_v3 = valid && features.includes("workspace_selection_v3");
      const connectionId = message.result.connection_id;
      // Gateway v1 issues a fresh ID per socket. This binding never enters RPC params.
      const voiceBinding = typeof connectionId === "string" && connectionId ? { voice_binding: connectionId } : {};
      const workspaceTray = Array.isArray(features) && features.includes("workspace_tray") ? { workspace_tray: true } : {};
      publish({ state: "connected", subject: message.result.subject ?? null, pairing: false, live_events, ...voiceBinding, ...workspaceTray, max_message_bytes: maxPayload, workspace_v1: features.includes("workspace_v1"), workspace_selection_v2,
        workspace_selection_v3, workspace_selection_v3_paragraph: workspace_selection_v3 && paragraph,
        workspace_selection_v3_time: workspace_selection_v3 && time, workspace_selection_v4, workspace_apps_v1, workspace_design_review_v1, can_disconnect: true });
      pump();
      return;
    }
    const control = cancelling?.id === message.id;
    const call = control ? cancelling : inflight.get(message.id);
    if (!call) throw new Error(`answer to unknown request ${message.id}`);
    if ([AUTH_REQUIRED, AUTH_FAILED, PERMISSION_DENIED].includes(message.error?.code)) interruptionBlocked = true;
    if (control) cancelling = null;
    else inflight.delete(message.id);
    call.resolve(message.error ? failure(message.error.code, message.error.message, message.error.data) : { result: message.result });
    pump();
  };

  const requestLegacySession = async (token) => {
    const refusedState = state;
    try {
      const response = await env.fetch("/v1/session", {
        method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ legacy_device_token: token }),
        signal: env.AbortSignal?.timeout?.(5000),
      });
      if (state !== refusedState) return;
      // Another tab may have established a session since our first handshake.
      if (response.status === 204 || response.status === 409) {
        connect();
        return;
      }
    } catch {
      if (state !== refusedState) return;
    }
    publish({ state: "unavailable", subject: null, pairing: true });
  };

  const retireSocket = (message) => {
    interruptionBlocked = false;
    const retired = socket;
    socket = null;
    if (retired) {
      retired.onopen = retired.onmessage = retired.onclose = retired.onerror = null;
      retired.close();
    }
    voice.close(message);
    failAll(message);
    toolPresentationGranted = false;
    chatAnswerGranted = false;
  };

  const disconnect = () => {
    if (state.state === "disconnected" && !socket && !state.transportInterrupted) return;
    retireSocket(t("web.user_disconnect"));
    publish({ state: "disconnected", subject: null, pairing: false });
  };

  const connect = (allowLegacyHandoff = false) => {
    retireSocket(t("web.reconnecting"));
    maxPayload = DEFAULT_MAX_PAYLOAD;
    nextId = HELLO_ID + 1;
    if (!supported) {
      publish({ state: "unavailable", subject: null, pairing: false });
      return;
    }
    publish({ state: "connecting", subject: null, pairing: false });

    const current = new env.WebSocket(url, SUBPROTOCOL);
    current.binaryType = "arraybuffer";
    let opened = false;
    current.onopen = () => {
      if (socket !== current) return;
      opened = true;
      current.send(encodeFrame(helloPayload(HELLO_ID), maxPayload));
    };
    current.onmessage = (event) => {
      if (socket !== current) return;
      try {
        answer(JSON.parse(decodeFrame(new Uint8Array(event.data), maxPayload)));
      } catch {
        // A frame this client cannot read ends the connection, as the Gateway does.
        voice.close("voice disconnected");
        interruptionBlocked = true;
        current.close();
      }
    };
    current.onclose = (event) => {
      if (socket !== current) return;
      const interrupted = event?.code === 1006 && state.state === "connected" && !interruptionBlocked;
      socket = null;
      toolPresentationGranted = false;
      chatAnswerGranted = false;
      voice.close("voice disconnected");
      failAll(t("web.disconnected"));
      if (state.state === "unavailable") return;
      if (!opened && allowLegacyHandoff) {
        let token;
        try { token = env.localStorage?.getItem("aleph_device_token"); } catch { /* Storage disabled. */ }
        if (token) {
          void requestLegacySession(token);
          return;
        }
      }
      if (interrupted) publish({ state: "disconnected", transportInterrupted: true });
      else publish(opened ? { state: "disconnected" } : { state: "unavailable", subject: null, pairing: true });
    };
    socket = current;
  };

  const rpc = (data) =>
    new Promise((resolve) => {
      const method = data?.method;
      if (typeof method !== "string") {
        resolve(failure(INVALID_PARAMS, t("web.rpc_shape")));
        return;
      }
      const bound = method.startsWith("voice.turn.") || "voice_binding" in data;
      if (bound && !bindingMatches(socket, data.voice_binding)) {
        resolve(failure(HOST_UNAVAILABLE, t("web.binding_missing")));
        return;
      }
      const call = { method, params: data.params ?? null, resolve };
      if (bound) {
        call.boundSocket = socket;
        call.binding = data.voice_binding;
      }
      const media = method === "voice.turn.transcribe" || method === "voice.turn.synthesize";
      const turnKey = media || method === VOICE_CANCEL ? voiceTurnKey(call.params?.turn_id) : null;
      if ((media || method === VOICE_CANCEL) && !turnKey) {
        resolve(failure(INVALID_PARAMS, t("web.turn_id")));
        return;
      }
      if (method === VOICE_CANCEL) {
        // Revoke unsent local work even if the independent Gateway control slot is busy.
        rememberCancellation(turnKey);
        dropQueuedMedia(turnKey);
        if (cancelling) resolve(failure(HOST_UNAVAILABLE, t("web.cancel_busy")));
        else send(call, true);
      } else if (bound && method === "chat.abort") {
        const keys = Object.keys(call.params ?? {});
        const run_id = call.params?.run_id;
        if (keys.length !== 2 || !keys.includes("run_id") || !keys.includes("run_only") ||
            call.params.run_only !== true || typeof run_id !== "string" ||
            !run_id.length || run_id.length > VOICE_RUN_CLEANUP_MAX_BYTES) {
          resolve(failure(INVALID_PARAMS, t("web.cleanup_params")));
          return;
        }
        if (runCleanupReserved) {
          resolve(failure(HOST_UNAVAILABLE, t("web.cleanup_busy")));
          return;
        }
        const id = nextId;
        let bytes;
        try { bytes = requestFrame(id, method, { run_id, run_only: true }); }
        catch { resolve(oversizedRequest()); return; }
        if (bytes.byteLength > VOICE_RUN_CLEANUP_MAX_BYTES) {
          resolve(oversizedRequest());
          return;
        }
        // Prioritize exact run cleanup without exceeding the ordinary wire limit.
        nextId++;
        runCleanupReserved = true;
        queued.unshift({
          id, bytes, boundSocket: call.boundSocket, binding: call.binding, runCleanup: true, resolve(result) {
            runCleanupReserved = false;
            resolve(result);
          },
        });
        pump();
      } else if (media && (cancellationOverflow || cancelledTurns.has(turnKey))) {
        resolve(cancelledVoiceTurn());
      } else if (media && !isVisible()) {
        rememberCancellation(turnKey);
        resolve(failure(HOST_UNAVAILABLE, t("web.hidden")));
      } else if (state.state === "connected" || state.state === "connecting") {
        if (bound) {
          // Reserve the wire id before encoding so the queued bytes are exactly what will be sent.
          const id = nextId;
          let bytes;
          try { bytes = requestFrame(id, call.method, call.params); }
          catch { resolve(oversizedRequest()); return; }
          if (voiceQueuedCount >= VOICE_QUEUE_MAX_REQUESTS || voiceQueuedBytes + bytes.byteLength > VOICE_QUEUE_MAX_BYTES) {
            resolve(failure(HOST_UNAVAILABLE, t("web.queue_full")));
            return;
          }
          nextId++;
          voiceQueuedCount++;
          voiceQueuedBytes += bytes.byteLength;
          queued.push({ id, bytes, boundSocket: call.boundSocket, binding: call.binding, turnKey, resolve });
        } else queued.push(call);
        pump();
      } else {
        resolve(failure(HOST_UNAVAILABLE, t("web.offline", { state: state.state })));
      }
    });

  const pair = async (data) => {
    const keys = Object.keys(data ?? {});
    const kind = keys.length === 1 ? keys[0] : null;
    if ((kind !== "bootstrap_ticket" && kind !== "device_token") || typeof data[kind] !== "string") {
      return failure(INVALID_PARAMS, t("web.pair_params"), { key: "web.pair_params" });
    }
    interruptionBlocked = true;
    if (state.transportInterrupted) publish({ state: "disconnected", subject: null });
    const pairingState = state;
    let response;
    try {
      response = await env.fetch("/v1/session", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ [kind]: data[kind] }),
      });
    } catch {
      return failure(HOST_UNAVAILABLE, t("web.pair_failed"), { key: "web.pair_failed" });
    }
    if (response.status !== 204) {
      const status = String(response.status);
      return failure(AUTH_REQUIRED, t("web.pair_refused", { status }), {
        key: "web.pair_refused", args: { status },
      });
    }
    if (state !== pairingState) return failure(HOST_UNAVAILABLE, t("web.pair_changed"), { key: "web.pair_changed" });
    connect();
    return { result: null };
  };

  // Unsupported embeddings start unavailable without a state transition.
  // The initial query reports that state; do not emit a synthetic event.
  if (supported) connect(true);

  // NSH 0.8 divides the computed root size by 16 and rounds to hundredths.
  // MessageBody renders nsh-base TextView (BODY_SIZE = 15). Scale its body
  // to the requested CSS points, leaving other text sizes proportional.
  const chatBodyPx = 15;
  const genericFace = /^(?:serif|sans-serif|monospace|cursive|fantasy|system-ui|ui-(?:serif|sans-serif|monospace|rounded)|math|emoji|fangsong|-apple-system|BlinkMacSystemFont)$/i;
  let fontStyle;
  const setFontScale = async (data) => {
    const root = env.document?.documentElement;
    if (!root) throw new Error("text size is not supported here");
    const settings = data !== null && typeof data === "object";
    const { family, points, factor } = settings ? data : { family: null, points: null, factor: data };
    if (family !== null && (typeof family !== "string" || !family.trim() || /["'\\,;{}\p{Cc}]/u.test(family))) {
      throw new Error("expected a single font family");
    }
    if (points !== null && (!Number.isInteger(points) || points < 6 || points > 72)) {
      throw new Error("font size must be 6 to 72 whole points");
    }
    if (factor !== null && (!Number.isFinite(factor) || factor < 0.5 || factor > 3)) {
      throw new Error("font scale must be a number from 0.5 to 3");
    }
    if (factor !== null && points !== null) throw new Error("choose a font scale or a point size");

    // Only supply defaults. NSH sets explicit faces (including monospace)
    // on measured text runs and input wrappers via the shared theme.
    const bodySize = points !== null ? `${points}pt` : settings && factor !== null ? `${chatBodyPx * factor}px` : null;
    if (family !== null || bodySize !== null) {
      const face = genericFace.test(family) ? family : `"${family}"`;
      if (!fontStyle) {
        fontStyle = env.document.createElement("style");
        env.document.head.append(fontStyle);
      }
      fontStyle.textContent = `:where(body) {
        ${family === null ? "" : `font-family: ${face}, system-ui, sans-serif;`}
        ${bodySize === null ? "" : `font-size: ${bodySize};`}
      }
      :where(input, textarea, select, button) {
        ${family === null ? "" : "font-family: inherit;"}
        ${bodySize === null ? "" : "font-size: inherit;"}
      }`;
    } else {
      fontStyle?.remove();
      fontStyle = undefined;
    }
    root.style.fontSize = points !== null ? `calc(${points}pt * 16 / ${chatBodyPx})` : factor === null ? "" : `${16 * factor}px`;
    player.environmentChanged?.();
    if (!settings) return null;
    const pixels = parseFloat(env.getComputedStyle?.(root).fontSize) || 16;
    // FontFaceSet.check also succeeds for an unavailable local font.
    return {
      factor: Math.round(pixels / 16 * 100) / 100,
      family: family === null ? "inherited" : "unverified",
      size: bodySize === null ? "inherited" : "applied",
    };
  };

  const openChat = (replace = false) => {
    env.history?.[replace ? "replaceState" : "pushState"]?.(null, "", "/v1/panel/#/chat");
    player.hostEvent("aleph.route.changed", { module: "aleph:chat" });
  };
  env.addEventListener?.("popstate", () => player.hostEvent("aleph.route.changed", currentRoute()));
  const shell = env.__alephShellBridge;
  const documentId = shell?.document;
  if (typeof documentId === "string" && /^[a-f0-9]{32}$/.test(documentId)
      && typeof shell.reply === "function") {
    env.addEventListener?.("message", (event) => {
      if (event.source !== null || event.origin !== ""
          || typeof event.data !== "string" || event.data.length > 256) return;
      let message;
      try { message = JSON.parse(event.data); } catch { return; }
      const request = message?.request;
      if (!Number.isInteger(request) || request < 0 || request > 0xffffffff) return;
      const fields = Object.keys(message).length;
      if (message.kind === "probe" && fields === 2) {
        shell.reply(JSON.stringify({ kind: "ready", request, document: documentId }));
      } else if (message.kind === "open-chat" && fields === 3 && message.document === documentId) {
        if (location.hash !== "#/chat") openChat();
        shell.reply(JSON.stringify({ kind: "chat-opened", request, document: documentId }));
      }
    });
  }

  return {
    call(name, data) {
      switch (name) {
        case "aleph.appSurface":
          return Promise.resolve("panel");
        case "aleph.panelLanguage":
          if (typeof data === "string") {
            panelLocale = resolveLocale(data);
            if (env.document?.documentElement) env.document.documentElement.lang = panelLocale;
          }
          return Promise.resolve(null);
        case "aleph.canvasFrameOrigin":
          return Promise.resolve(location.origin);
        case "aleph.rpc":
          return rpc(data);
        case "aleph.pair":
          return pair(data);
        case "aleph.connect":
          connect();
          return Promise.resolve(null);
        case "aleph.disconnect":
          if (data != null) return Promise.resolve(failure(INVALID_PARAMS, t("web.disconnect_params")));
          disconnect();
          return Promise.resolve(null);
        case "aleph.connection":
          publishForeground();
          return Promise.resolve(state);
        case "aleph.initialRoute":
          return Promise.resolve(currentRoute());
        case "aleph.navigate": {
          if (data?.module === "aleph:chat") {
            openChat(data.replace === true);
            return Promise.resolve({ result: null });
          }
          if (data?.module === "aleph:agents") {
            let path = "/v1/panel/#/agents";
            if (data.agent !== undefined || data.tab !== undefined) {
              if (!validAgentId(data.agent) || !AGENT_TABS.has(data.tab)) {
                return Promise.resolve(failure(INVALID_PARAMS, t("web.agent_route")));
              }
              try {
                path += `/${encodeURIComponent(data.agent)}/${data.tab}`;
              } catch {
                return Promise.resolve(failure(INVALID_PARAMS, t("web.agent_id")));
              }
            }
            env.history?.[data.replace === true ? "replaceState" : "pushState"]?.(null, "", path);
            player.hostEvent("aleph.route.changed", currentRoute());
            return Promise.resolve({ result: null });
          }
          if (data?.overlay === "more" || data?.overlay === "alerts") {
            const path = data.overlay === "alerts" ? "/v1/panel/#/more/alerts" : "/v1/panel/#/more";
            env.history?.[data.replace === true ? "replaceState" : "pushState"]?.(null, "", path);
            player.hostEvent("aleph.route.changed", { overlay: data.overlay });
            return Promise.resolve({ result: null });
          }
          if (data?.settings !== undefined) {
            const path = SETTINGS_PATHS.get(data.settings) ?? (/^channels\/[a-z0-9_]+$/.test(data.settings) ? `#/settings/${data.settings}` : null);
            if (!path) return Promise.resolve(failure(INVALID_PARAMS, t("web.settings_section")));
            env.history?.[data.replace === true ? "replaceState" : "pushState"]?.(null, "", path);
            player.hostEvent("aleph.route.changed", { settings: data.settings });
            return Promise.resolve({ result: null });
          }
          if (data?.section === null) {
            env.history?.[data.replace === true ? "replaceState" : "pushState"]?.(null, "", "/v1/panel/");
            player.hostEvent("aleph.route.changed", null);
            return Promise.resolve({ result: null });
          }
          const path = SECTION_ROUTES.get(data?.section);
          if (!path) return Promise.resolve(failure(INVALID_PARAMS, t("web.section")));
          env.history?.[data.replace === true ? "replaceState" : "pushState"]?.(null, "", path);
          player.hostEvent("aleph.route.changed", { section: data.section });
          return Promise.resolve({ result: null });
        }
        case "aleph.legacyBrowserPrefs": {
          const storage = env.localStorage;
          return Promise.resolve({
            mode: storage?.getItem("aleph-theme"),
            material: storage?.getItem("aleph-material"),
            fontScale: storage?.getItem("aleph-font-scale"),
            roundness: storage?.getItem("aleph-roundness"),
            density: storage?.getItem("aleph-density"),
            workspaceWidth: storage?.getItem("aleph.panel.workspace_w"),
          });
        }
        case "aleph.fontScale":
          return setFontScale(data);
        case "aleph.downloadArtifact":
          return downloadArtifact(data);
        case "aleph.saveMemoryExport":
          return saveGeneratedExport(data, "memory");
        case "aleph.saveCanvasExport":
          return saveGeneratedExport(data, "canvas");
        case "aleph.voice.availability":
        case "aleph.voice.capture":
        case "aleph.voice.finish":
        case "aleph.voice.cancel":
        case "aleph.voice.vadReply":
        case "aleph.voice.play":
        case "aleph.voice.stop":
        case "aleph.voice.dispose":
          return voice.call(name, data);
        default:
          throw new Error(`no host function ${name}`);
      }
    },
    post() {},
  };
}

// `nsh package --target web` copies only the named host file, not its imports.
// Load the same hashed module in the AudioWorklet realm (no blob/CSP exception).
const VOICE_PROCESSOR = "aleph-voice-capture";
const VOICE_FRAME_CREDITS = 4;
const VOICE_IO_TIMEOUT_MS = 2000;
const VOICE_PLAYBACK_LEASE_MS = 120_000;
const VOICE_PLAYBACK_MAX_PCM_BYTES = 48 * 1024 * 1024;

if (typeof AudioWorkletProcessor !== "undefined") {
  registerProcessor(VOICE_PROCESSOR, class extends AudioWorkletProcessor {
    constructor({ processorOptions: { sample_rate_hz, frame_samples } }) {
      super();
      this.rate = sample_rate_hz;
      this.frameSamples = frame_samples;
      this.frame = new Int16Array(frame_samples);
      this.offset = 0;
      this.left = sampleRate;
      this.sum = 0;
      this.credits = VOICE_FRAME_CREDITS;
      this.hasInput = false;
      this.port.onmessage = () => { this.credits++; };
    }
    fail() {
      this.port.postMessage(null);
      return false;
    }
    process(inputs) {
      const mono = inputs[0]?.[0];
      if (!mono?.length) return this.hasInput ? this.fail() : true;
      if (sampleRate < this.rate) return this.fail();
      this.hasInput = true;
      for (const sample of mono) {
        if (!Number.isFinite(sample)) return this.fail();
        // Integrate source samples over exact target periods, retaining the
        // fractional period across render quanta (including 44.1kHz input).
        let ticks = this.rate;
        while (ticks > 0) {
          const take = Math.min(ticks, this.left);
          this.sum += Math.max(-1, Math.min(1, sample)) * take;
          this.left -= take;
          ticks -= take;
          if (this.left > 0) continue;
          this.frame[this.offset++] = Math.min(32767, Math.round(this.sum / sampleRate * 32768));
          this.left = sampleRate;
          this.sum = 0;
          if (this.offset !== this.frameSamples) continue;
          if (this.credits-- <= 0) return this.fail();
          this.port.postMessage(this.frame.buffer, [this.frame.buffer]);
          this.frame = new Int16Array(this.frameSamples);
          this.offset = 0;
        }
      }
      // The connected output stays silent; a destination keeps the worklet pulled.
      return true;
    }
  });
}

function voiceId(id) {
  if (typeof id !== "string" || id.length === 0 || id.length > 128 || new TextEncoder().encode(id).length > 128) {
    throw new Error("invalid voice audio ID");
  }
  return id;
}

function voiceConfig(value) {
  const { sample_rate_hz, frame_samples, max_utterance_samples } = value ?? {};
  if (sample_rate_hz !== 16000 || !Number.isInteger(frame_samples) || frame_samples < 1 || frame_samples > 1024 ||
      !Number.isInteger(max_utterance_samples) || max_utterance_samples < frame_samples || max_utterance_samples > 320000) {
    throw new Error("invalid voice VAD bridge configuration");
  }
  return { sample_rate_hz, frame_samples, max_utterance_samples };
}

function voiceWav(env, capture, decision) {
  const { first_sample: start, end_sample: end, limit_reached } = decision;
  const { pcm, observed, config } = capture;
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < Math.max(0, observed - pcm.length) ||
      end <= start || end > observed || end - start > config.max_utterance_samples ||
      typeof limit_reached !== "boolean") throw new Error("invalid voice VAD clip range");
  const len = (end - start) * 2;
  const wav = new Uint8Array(44 + len);
  const header = new DataView(wav.buffer);
  header.setUint32(0, 0x52494646); // RIFF
  header.setUint32(4, 36 + len, true);
  header.setUint32(8, 0x57415645); // WAVE
  header.setUint32(12, 0x666d7420); // fmt
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true); // PCM
  header.setUint16(22, 1, true); // mono
  header.setUint32(24, config.sample_rate_hz, true);
  header.setUint32(28, config.sample_rate_hz * 2, true);
  header.setUint16(32, 2, true);
  header.setUint16(34, 16, true);
  header.setUint32(36, 0x64617461); // data
  header.setUint32(40, len, true);
  for (let sample = start; sample < end; sample++) {
    header.setInt16(44 + (sample - start) * 2, pcm[sample % pcm.length], true);
  }
  let binary = "";
  for (let offset = 0; offset < wav.length; offset += 8192) {
    binary += String.fromCharCode(...wav.subarray(offset, offset + 8192));
  }
  return { audio_base64: env.btoa(binary), limit_reached };
}

const invalidPlayback = () => new Error("invalid inline voice playback audio");

function inspectPlaybackWav(binary, view) {
  const length = view.byteLength;
  if (length < 12 || binary.slice(0, 4) !== "RIFF" || binary.slice(8, 12) !== "WAVE" ||
      view.getUint32(4, true) !== length - 8) throw invalidPlayback();
  let format, frames, fact;
  for (let pos = 12; pos < length;) {
    if (pos + 8 > length) throw invalidPlayback();
    const chunk = binary.slice(pos, pos + 4);
    const size = view.getUint32(pos + 4, true);
    const data = pos + 8;
    pos = data + size + (size & 1);
    if (pos > length) throw invalidPlayback();
    switch (chunk) {
      case "fmt ": {
        if (format || size < 16) throw invalidPlayback();
        let codec = view.getUint16(data, true);
        const channels = view.getUint16(data + 2, true);
        const rate = view.getUint32(data + 4, true);
        const align = view.getUint16(data + 12, true);
        const bits = view.getUint16(data + 14, true);
        if (codec === 0xfffe) {
          if (size !== 40 || view.getUint16(data + 16, true) !== 22 ||
              binary.slice(data + 28, data + 40) !== "\x00\x00\x10\x00\x80\x00\x00\xaa\x00\x38\x9b\x71") throw invalidPlayback();
          codec = view.getUint32(data + 24, true);
          const validBits = view.getUint16(data + 18, true);
          const mask = view.getUint32(data + 20, true);
          if (!validBits || validBits > bits || (codec === 3 && validBits !== bits) ||
              (mask !== 0 && !(channels === 1 ? mask === 1 || mask === 4 : mask === 3))) throw invalidPlayback();
        } else if (size !== 16 && !(size === 18 && view.getUint16(data + 16, true) === 0)) throw invalidPlayback();
        if (!(codec === 1 ? [8, 16, 24, 32].includes(bits) : codec === 3 && [32, 64].includes(bits)) ||
            (channels !== 1 && channels !== 2) || rate < 8000 || rate > 192000 || align !== channels * bits / 8 ||
            view.getUint32(data + 8, true) !== rate * align) throw invalidPlayback();
        format = { rate, channels, align };
        break;
      }
      case "data":
        if (!format || frames !== undefined || !size || size % format.align !== 0) throw invalidPlayback();
        frames = size / format.align;
        break;
      case "fact":
        if (fact !== undefined || size !== 4) throw invalidPlayback();
        fact = view.getUint32(data, true);
        break;
      case "LIST":
        if (size < 4 || binary.slice(data, data + 4) !== "INFO") throw invalidPlayback();
        break;
      case "JUNK":
      case "PAD ":
      case "bext":
        break;
      default: throw invalidPlayback();
    }
  }
  if (!frames || (fact !== undefined && fact !== frames)) throw invalidPlayback();
  return { ...format, frames, first: 0, end: length };
}

const MP3_BITRATES = [
  [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
  [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
];
const MP3_RATES = [44100, 48000, 32000];

function skipPlaybackId3(binary, view) {
  if (!binary.startsWith("ID3")) return 0;
  if (view.byteLength < 10) throw invalidPlayback();
  const version = view.getUint8(3);
  const flags = view.getUint8(5);
  if (version < 2 || version > 4 || view.getUint8(4) === 255 || flags & (0xff >> version)) throw invalidPlayback();
  let size = 0;
  for (let pos = 6; pos < 10; pos++) {
    const digit = view.getUint8(pos);
    if (digit >= 128) throw invalidPlayback();
    size = size * 128 + digit;
  }
  const end = 10 + size;
  if (version !== 4 || !(flags & 0x10)) return end;
  if (binary.slice(end, end + 3) !== "3DI" || binary.slice(end + 3, end + 10) !== binary.slice(3, 10)) throw invalidPlayback();
  return end + 10;
}

function inspectPlaybackMp3(binary, view) {
  const first = skipPlaybackId3(binary, view);
  const length = view.byteLength;
  let end = first, count = 0, rate, channels, frameSamples, declaredFrames, declaredBytes;
  while (end < length) {
    if (length - end === 128 && binary.slice(end, end + 3) === "TAG") break;
    if (end + 4 > length) throw invalidPlayback();
    const header = view.getUint32(end);
    const version = (header >>> 19) & 3;
    const mpeg1 = version === 3;
    const bitrate = MP3_BITRATES[Number(mpeg1)][(header >>> 12) & 15];
    const frequency = MP3_RATES[(header >>> 10) & 3] / (mpeg1 ? 1 : version === 2 ? 2 : 4);
    const sourceChannels = ((header >>> 6) & 3) === 3 ? 1 : 2;
    if (header >>> 21 !== 0x7ff || version === 1 || ((header >>> 17) & 3) !== 1 ||
        !bitrate || !frequency || (header & 3) === 2 ||
        (count && (rate !== frequency || channels !== sourceChannels))) throw invalidPlayback();
    const frameEnd = end + Math.floor((mpeg1 ? 144000 : 72000) * bitrate / frequency) + ((header >>> 9) & 1);
    const afterSideInfo = end + 4 + ((header >>> 16) & 1 ? 0 : 2) +
      (mpeg1 ? (sourceChannels === 1 ? 17 : 32) : (sourceChannels === 1 ? 9 : 17));
    if (frameEnd < afterSideInfo || frameEnd > length) throw invalidPlayback();
    const xing = binary.slice(afterSideInfo, afterSideInfo + 4);
    const vbri = end + 36;
    if (afterSideInfo + 4 <= frameEnd && (xing === "Xing" || xing === "Info")) {
      if (count || afterSideInfo + 8 > frameEnd) throw invalidPlayback();
      const flags = view.getUint32(afterSideInfo + 4);
      const fields = afterSideInfo + 8;
      if (flags > 15 || fields + (flags & 1 ? 4 : 0) + (flags & 2 ? 4 : 0) +
          (flags & 4 ? 100 : 0) + (flags & 8 ? 4 : 0) > frameEnd) throw invalidPlayback();
      if (flags & 1) declaredFrames = view.getUint32(fields);
      if (flags & 2) declaredBytes = view.getUint32(fields + (flags & 1 ? 4 : 0));
    } else if (vbri + 4 <= frameEnd && binary.slice(vbri, vbri + 4) === "VBRI") {
      if (count || vbri + 26 > frameEnd || view.getUint16(vbri + 4) !== 1) throw invalidPlayback();
      declaredBytes = view.getUint32(vbri + 10);
      declaredFrames = view.getUint32(vbri + 14);
      const entrySize = view.getUint16(vbri + 22);
      if (!entrySize || entrySize > 4 || vbri + 26 + view.getUint16(vbri + 18) * entrySize > frameEnd) throw invalidPlayback();
    }
    rate = frequency;
    channels = sourceChannels;
    frameSamples = mpeg1 ? 1152 : 576;
    count++;
    end = frameEnd;
  }
  if (!count || (declaredFrames !== undefined &&
      (!declaredFrames || declaredFrames < count - 1 || declaredFrames > count)) ||
      (declaredBytes !== undefined && (!declaredBytes || declaredBytes > end - first))) throw invalidPlayback();
  return { rate, channels, frames: count * frameSamples, first, end };
}

function createVoiceIo(player, env, canStart) {
  let recording = null;
  let playing = null;
  let closing = null;
  // Retain one exact attempt, not a history or a promise that unknown work stopped.
  let latestPlayback = null;
  const closeContext = (owner) => {
    const context = owner.context;
    owner.context = null;
    if (!context || context.state === "closed") return owner.closed;
    closing = owner;
    owner.closed = (async () => {
      try { await context.close(); }
      catch { throw new Error("voice audio context could not close"); }
      closing = null;
    })();
    // An unsuccessful release retains the fence and is reported by an explicit stop.
    void owner.closed.catch(() => {});
    return owner.closed;
  };
  // These browser operations are not abortable. Retain their leases until
  // settlement even if the owning turn already rejected and closed its audio.
  let permissionPending = false;
  let decodePending = false;
  let nextSeq = 0;

  const availability = () => {
    const context = typeof env.AudioContext === "function";
    return {
      capture: context && typeof env.AudioWorkletNode === "function" && typeof env.btoa === "function" &&
        typeof env.navigator?.mediaDevices?.getUserMedia === "function",
      playback: context && typeof env.atob === "function",
      capture_transport: "web",
    };
  };
  const stopTracks = (stream) => { for (const track of stream.getTracks()) track.stop(); };
  const closeMic = (capture) => {
    env.clearTimeout(capture.clock);
    if (capture.worklet) {
      capture.worklet.port.onmessage = capture.worklet.onprocessorerror = null;
      capture.worklet.port.close();
      capture.worklet.disconnect();
    }
    capture.source?.disconnect();
    if (capture.stream) {
      for (const track of capture.stream.getAudioTracks()) {
        track.removeEventListener("ended", capture.onLoss);
        track.removeEventListener("mute", capture.onLoss);
      }
      stopTracks(capture.stream);
    }
    capture.context?.removeEventListener("statechange", capture.onContextState);
    closeContext(capture);
    capture.worklet = capture.source = capture.stream = null;
    capture.frames.length = 0;
  };
  const settleCapture = (capture, error, result) => {
    if (recording !== capture) return;
    recording = null;
    closeMic(capture);
    capture.pcm = null;
    if (capture.vad) {
      env.clearTimeout(capture.vad.timer);
      capture.vad.reject(new Error(error ?? "voice capture closed"));
      capture.vad = null;
    }
    if (error) capture.reject(new Error(error));
    else if (capture.closed) capture.closed.then(() => capture.resolve(result), capture.reject);
    else capture.resolve(result);
    return capture.closed;
  };

  // NSH's player has no host-to-Rust module call. The surface answers this
  // one correlated control request at a time through its Rust module instance.
  const askVad = (capture, op, fields) => new Promise((resolve, reject) => {
    const seq = ++nextSeq;
    const timer = env.setTimeout(() => settleCapture(capture, "voice VAD bridge timed out"), VOICE_IO_TIMEOUT_MS);
    capture.vad = { seq, timer, resolve, reject };
    player.hostEvent("aleph.voice.vad", { id: capture.id, seq, op, ...fields });
  });
  const answerVad = (data) => {
    const capture = recording;
    if (capture?.id === data?.id && capture?.vad && capture.vad.seq === data.seq) {
      const { timer, resolve } = capture.vad;
      capture.vad = null;
      env.clearTimeout(timer);
      resolve(data.value);
    }
    return null;
  };
  const applyDecision = (capture, decision, finishing = false) => {
    switch (decision?.kind) {
      case "continue":
        if (!finishing) return;
        break;
      case "seal":
        settleCapture(capture, null, voiceWav(env, capture, decision));
        return;
      case "no_speech":
        settleCapture(capture, "voice capture detected no speech");
        return;
    }
    settleCapture(capture, "invalid voice VAD decision");
  };
  const finishCapture = async (capture) => {
    if (!capture.config || capture.busy || recording !== capture) return;
    capture.busy = true;
    try {
      const decision = await askVad(capture, "finish");
      if (recording === capture) applyDecision(capture, decision, true);
    } catch (err) { settleCapture(capture, err.message); }
  };
  const pumpFrames = async (capture) => {
    if (capture.busy) return;
    capture.busy = true;
    try {
      while (recording === capture && !capture.finishing && capture.frames.length > 0) {
        const frame = new Int16Array(capture.frames.shift());
        let squares = 0;
        for (const value of frame) {
          squares += value * value;
          capture.pcm[capture.observed++ % capture.pcm.length] = value;
        }
        // A pre-speech wait plus one full clip, rounded to a frame. If the
        // endpoint keeps returning Continue beyond this bound, fail closed.
        const limit = 2 * capture.config.max_utterance_samples + capture.config.frame_samples;
        if (capture.observed > limit) throw new Error("voice VAD did not end bounded capture");
        const decision = await askVad(capture, "observe", {
          end_sample: capture.observed, rms: Math.sqrt(squares / frame.length) / 32768,
        });
        if (recording !== capture) return;
        applyDecision(capture, decision);
        if (recording !== capture || capture.finishing) break;
        if (!capture.ready) {
          capture.ready = true;
          player.hostEvent("aleph.voice.ready", { id: capture.id });
        }
        capture.worklet?.port.postMessage(null);
      }
    } catch (err) { settleCapture(capture, err.message); }
    capture.busy = false;
    if (capture.finishing) await finishCapture(capture);
  };

  const armMicClock = (capture) => {
    env.clearTimeout(capture.clock);
    capture.clock = env.setTimeout(() => settleCapture(capture, "voice microphone sample clock lost"), VOICE_IO_TIMEOUT_MS);
  };
  const openMic = async (capture) => {
    try {
      const config = voiceConfig(await askVad(capture, "probe"));
      if (recording !== capture) return;
      capture.config = config;
      capture.pcm = new Int16Array(config.max_utterance_samples + config.frame_samples);
      if (capture.finishing) return await finishCapture(capture);
      permissionPending = true;
      let stream;
      try {
        stream = await env.navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 }, video: false });
      } catch {
        throw new Error("voice microphone permission or device unavailable");
      } finally { permissionPending = false; }
      if (recording !== capture || capture.finishing) return stopTracks(stream);
      capture.stream = stream;
      capture.onLoss = () => settleCapture(capture, "voice microphone device lost");
      const tracks = stream.getAudioTracks();
      if (!tracks.length || tracks.some((track) => track.readyState !== "live" || track.muted)) return capture.onLoss();
      for (const track of tracks) {
        track.addEventListener("ended", capture.onLoss);
        track.addEventListener("mute", capture.onLoss);
      }
      armMicClock(capture);
      const context = capture.context = new env.AudioContext();
      await Promise.all([context.resume(), context.audioWorklet.addModule(import.meta.url)]);
      if (recording !== capture || capture.finishing) return;
      capture.onContextState = () => { if (context.state !== "running") capture.onLoss(); };
      if (context.state !== "running") return capture.onLoss();
      context.addEventListener("statechange", capture.onContextState);
      const source = capture.source = context.createMediaStreamSource(stream);
      const worklet = capture.worklet = new env.AudioWorkletNode(context, VOICE_PROCESSOR, {
        numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [1],
        channelCount: 1, channelCountMode: "explicit", processorOptions: config,
      });
      worklet.onprocessorerror = capture.onLoss;
      worklet.port.onmessage = ({ data }) => {
        if (recording !== capture || capture.finishing) return;
        if (!(data instanceof ArrayBuffer) || data.byteLength !== config.frame_samples * 2 ||
            capture.frames.length >= VOICE_FRAME_CREDITS) return capture.onLoss();
        armMicClock(capture);
        capture.frames.push(data);
        void pumpFrames(capture);
      };
      source.connect(worklet);
      worklet.connect(context.destination);
    } catch (err) { settleCapture(capture, err.message); }
  };
  const startCapture = ({ id }) => {
    voiceId(id);
    if (!canStart() || !availability().capture) throw new Error("voice microphone unavailable");
    if (recording || permissionPending || playing || closing) throw new Error("voice microphone busy");
    return new Promise((resolve, reject) => {
      const capture = recording = { id, resolve, reject, observed: 0, frames: [] };
      void openMic(capture);
    });
  };
  const finish = (id) => {
    const capture = recording;
    if (capture?.id !== voiceId(id) || capture.finishing) return null;
    capture.finishing = true;
    closeMic(capture);
    void finishCapture(capture);
    return null;
  };

  const releasePlayback = (playback, stopSource) => {
    const { context, source, onState } = playback;
    context?.removeEventListener("statechange", onState);
    if (source) {
      source.onended = null;
      if (stopSource && playback.started) source.stop();
      source.disconnect();
      playback.source = null;
    }
    return closeContext(playback);
  };
  const settlePlayback = (playback, error) => {
    if (playing !== playback) return;
    playing = null;
    env.clearTimeout(playback.startupTimer);
    env.clearTimeout(playback.leaseTimer);
    const closed = playback.receipt.closed = releasePlayback(playback, !!error);
    if (error) playback.reject(new Error(error));
    else playback.resolve(null);
    return closed;
  };
  const playbackEnded = async (playback) => {
    if (playing !== playback || playback.closed) return;
    try {
      await releasePlayback(playback, false);
      settlePlayback(playback);
    } catch (err) { settlePlayback(playback, err.message); }
  };
  const fitsPcm = ({ frames, rate, channels }, targetRate) => Number.isFinite(targetRate) && targetRate > 0 &&
    Math.ceil(frames * targetRate / rate) * channels * Float32Array.BYTES_PER_ELEMENT <= VOICE_PLAYBACK_MAX_PCM_BYTES;
  const decodeInline = ({ audio_base64: base64, mime_type: mime }) => {
    if ((mime !== "audio/wav" && mime !== "audio/mpeg") || typeof base64 !== "string" ||
        base64.length === 0 || base64.length > DEFAULT_MAX_PAYLOAD || base64.length % 4 !== 0 ||
        /[^A-Za-z0-9+/=]/.test(base64)) throw invalidPlayback();
    let binary;
    try { binary = env.atob(base64); } catch { throw invalidPlayback(); }
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    const view = new DataView(bytes.buffer);
    const audio = mime === "audio/wav" ? inspectPlaybackWav(binary, view) : inspectPlaybackMp3(binary, view);
    if (audio.frames * 1000 > VOICE_PLAYBACK_LEASE_MS * audio.rate || !fitsPcm(audio, audio.rate)) {
      throw new Error("voice playback budget exceeded");
    }
    // Exclude MP3 tags so the decoder only sees the validated audio stream.
    return { ...audio, bytes: bytes.buffer.slice(audio.first, audio.end) };
  };
  const openPlayback = async (playback, audio) => {
    try {
      const context = playback.context = new env.AudioContext();
      if (!fitsPcm(audio, context.sampleRate)) return settlePlayback(playback, "voice playback budget exceeded");
      // Resume asynchronously, but retain a separate decode lease even if
      // autoplay becomes unavailable or the caller stops while decoding.
      const resumed = context.resume();
      const decoded = (async () => {
        decodePending = true;
        try { return await context.decodeAudioData(audio.bytes); } finally { decodePending = false; }
      })();
      const [, buffer] = await Promise.all([resumed, decoded]);
      if (playing !== playback) return;
      if (context.state !== "running") throw new Error("voice playback output unavailable");
      const source = playback.source = context.createBufferSource();
      source.buffer = buffer;
      source.onended = () => { void playbackEnded(playback); };
      source.connect(context.destination);
      playback.onState = () => {
        if (context.state !== "running") settlePlayback(playback, "voice playback output lost");
      };
      context.addEventListener("statechange", playback.onState);
      source.start();
      playback.started = true;
      env.clearTimeout(playback.startupTimer);
    } catch { settlePlayback(playback, "voice playback could not decode or start audio"); }
  };
  const play = (data) => {
    const id = voiceId(data.playback_id);
    if (latestPlayback?.id === id || playing?.id === id || (closing?.isPlayback && closing.id === id)) {
      throw new Error("voice playback ID already registered");
    }
    const receipt = latestPlayback = { id, closed: undefined };
    if (!canStart() || !availability().playback) throw new Error("voice playback unavailable");
    if (playing || decodePending || recording || closing) throw new Error("voice playback busy");
    const audio = decodeInline(data);
    return new Promise((resolve, reject) => {
      const playback = playing = { id, receipt, resolve, reject, isPlayback: true };
      playback.startupTimer = env.setTimeout(() => settlePlayback(playback, "voice playback startup timed out"), VOICE_IO_TIMEOUT_MS);
      playback.leaseTimer = env.setTimeout(() => settlePlayback(playback, "voice playback terminal lease expired"), VOICE_PLAYBACK_LEASE_MS);
      void openPlayback(playback, audio);
    });
  };
  const close = (reason, id) => {
    if (recording && (id === undefined || recording.id === id)) settleCapture(recording, reason);
    if (playing && (id === undefined || playing.id === id)) settlePlayback(playing, reason);
    return closing && (id === undefined || closing.id === id) ? closing.closed : undefined;
  };
  return {
    close,
    forgetPlaybackReceipt() { latestPlayback = null; },
    async call(name, data) {
      switch (name) {
        case "aleph.voice.availability": return availability();
        case "aleph.voice.capture": return startCapture(data ?? {});
        case "aleph.voice.finish": return finish(data?.id);
        case "aleph.voice.cancel": {
          const id = voiceId(data?.id);
          if (recording?.id === id) await settleCapture(recording, "voice capture cancelled");
          else if (closing && !closing.isPlayback && closing.id === id) await closing.closed;
          return null;
        }
        case "aleph.voice.vadReply": return answerVad(data);
        case "aleph.voice.play": return play(data ?? {});
        case "aleph.voice.stop": {
          const id = voiceId(data?.playback_id);
          if (playing?.id === id) await settlePlayback(playing, "voice playback stopped");
          else if (closing?.isPlayback && closing.id === id) await closing.closed;
          else if (latestPlayback?.id === id) await latestPlayback.closed;
          else throw new Error("unknown voice playback ID");
          return null;
        }
        case "aleph.voice.dispose":
          await close("voice surface disposed", voiceId(data?.id));
          return null;
      }
    },
  };
}
