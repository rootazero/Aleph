import type { OfflineAnswer } from "../modules/chat/ChatAnswer";
import type { AppearanceReceipt } from "./appearance";
import type { TradeMemory } from "../modules/chat/TradePanel";
import type { SheetMemory } from "../modules/chat/workbenchDraft";
import type { WorkspaceViewSpec } from "./view";
import type { DraftFile, ExpiredResearch } from "../modules/chat/draftAttachments";
// The SDK one mounted Panel module gets. It is bound to one tab key and one
// connection generation: after `dispose()` (the module went away) or once the
// shell moved to a newer generation (a new socket), results of earlier calls
// and live events are dropped instead of reaching the module.
//
// No `nsh` import: the shell lends everything through `ShellAccess`, so the
// rules here are tested on their own (`sdk.test.ts`).

export type ResearchDrafts = { fields: Map<string, string> };
export type ComposerId = { generation: number; target: { session: string } | { draft: string } };
export function composerKey({ generation, target }: ComposerId): string {
  return JSON.stringify([generation, "session" in target ? "session" : "draft", "session" in target ? target.session : target.draft]);
}

type ChatDraftChoice = { draft: string; status: "failed" | "unknown" | "saved"; summary?: string };

export function createChatSends(generation: () => number, connected: () => boolean, changed: () => void) {
  let nextDraft = 0;
  let draft = "0";
  const detached = new Map<string, ChatDraftChoice>();
  type Pending = { id: ComposerId; pending: boolean; unknown: boolean; attempt?: string; feedback?: FeedbackRequest; preflight?: boolean };
  const sends = new Map<string, Pending>();
  const composerId = (key: string | null): ComposerId => ({
    generation: generation(), target: key === null ? { draft } : { session: key },
  });
  return {
    composerId,
    chatDrafts: () => [...detached.values()],
    newChatDraft(restore?: string, saveCurrent = false) {
      const current = sends.get(composerKey(composerId(null)));
      if (restore === undefined ? !current && !saveCurrent : !detached.delete(restore)) return false;
      if (!current?.pending && (current?.unknown || saveCurrent)) {
        detached.set(draft, { draft, status: current?.unknown ? "unknown" : "saved" });
      }
      draft = restore ?? String(++nextDraft);
      changed();
      return true;
    },
    beginChatSend(id: ComposerId, attempt?: string, feedback?: FeedbackRequest) {
      const key = composerKey(id);
      const prior = sends.get(key);
      if (!connected() || id.generation !== generation() || prior?.pending) return null;
      if (prior?.unknown && attempt && prior.attempt !== attempt) return null;
      const entry = { id, pending: true, unknown: prior?.unknown ?? false, attempt: attempt ?? prior?.attempt,
        feedback: prior?.feedback ?? feedback, preflight: !!feedback && !prior?.unknown };
      sends.set(key, entry);
      changed();
      return (unknown: boolean, refused = false) => {
        if (sends.get(key) !== entry || !entry.pending) return;
        entry.pending = false;
        entry.unknown = unknown || (entry.unknown && (!attempt || refused));
        if (!entry.unknown) sends.delete(key);
        if ("draft" in id.target && id.target.draft !== draft && (entry.unknown || refused)) {
          detached.set(id.target.draft, { draft: id.target.draft, status: entry.unknown ? "unknown" : "failed" });
        }
        changed();
      };
    },
    dispatchFeedback(id: ComposerId) {
      const entry = sends.get(composerKey(id));
      if (entry?.preflight) entry.preflight = false;
    },
    feedbackRequest(id: ComposerId) {
      const entry = sends.get(composerKey(id));
      return entry?.unknown && id.generation === generation() ? entry.feedback : undefined;
    },
    chatSendPending: (id: ComposerId) => sends.get(composerKey(id))?.pending === true,
    chatSendUnknown(id: ComposerId, attempt?: string) {
      const entry = sends.get(composerKey(id));
      return entry?.unknown === true && (!attempt || entry.attempt === attempt);
    },
    dismissChatSendUnknown(id: ComposerId, attempt?: string) {
      const key = composerKey(id);
      const entry = sends.get(key);
      if (!entry?.unknown || (entry.pending && (attempt || entry.feedback)) || (attempt && entry.attempt !== attempt)) return;
      entry.unknown = false;
      if (!entry.pending) sends.delete(key);
      changed();
    },
    reconnect(sameTarget: boolean) {
      const interrupted = [...sends.values()];
      sends.clear();
      if (!sameTarget) detached.clear();
      else {
        for (const { id: { target }, attempt, pending, preflight } of interrupted) {
          if (pending && preflight) continue;
          if ("draft" in target && target.draft !== draft) detached.set(target.draft, { draft: target.draft, status: "unknown" });
          const id = { generation: generation(), target };
          sends.set(composerKey(id), { id, pending: false, unknown: true, attempt });
        }
      }
      changed();
    },
  };
}

export type TeamCommand = { request: string; body: string };

export type ConnectionState = {
  live_events?: boolean;
  native_browser_workspace?: true;
  workspace_tray?: true;
  workspace_v1?: boolean;
  workspace_apps_v1?: true;
  workspace_selection_v2?: boolean;
  workspace_selection_v3?: boolean;
  workspace_selection_v3_paragraph?: boolean;
  workspace_selection_v3_time?: boolean;
  workspace_selection_v4?: boolean;
  workspace_design_review_v1?: boolean;
  max_message_bytes?: number;
  state: "connecting" | "connected" | "disconnected" | "unavailable";
  endpoint: string;
  subject: string | null;
  pairing: boolean;
  can_disconnect?: boolean;
  transportInterrupted?: true;
  /** Desktop Remote uses device tokens stored in NSH Storage. */
  token_authorization?: true;
  durable_layout_storage?: true;
  shell_enrollment?: true;
  /** Public browser origin of the native connection, without credentials. */
  browser_origin?: string;
  /** Opaque host-issued identity for this actual live connection. */
  voice_binding?: string;
};

export const HOST_UNAVAILABLE = -32090;
export const AUTH_REQUIRED = -32000;
export const AUTH_FAILED = -32001;
export const PERMISSION_DENIED = -32008;
export const RESOURCE_NOT_FOUND = -32009;
export const SESSION_BUSY = -32032;
// These reads race each other when the desktop remounts Chat after reconnect.
const chatRestoreReads = new Set([
  "chat.history", "clarification.pending", "sessions.list", "thinking.get", "config.get_tool_permissions",
  "agents.list", "agents.teams", "teams.list", "chat.transcript_details",
  "exec.approvals.pending", "artifacts.summary",
]);

const CHAT_TAB = "aleph:chat";
const TEAMS_TAB = "aleph:teams";

export type ObservationPosition = { target: string; cursor: string };

/** Draft state retained across Chat mounts of the same live connection. */
export type ChatComposerState = {
  binding?: AgentBinding | null;
  selectedCommand?: { word: string; identity: string } | null;
  text: string;
  files: unknown[];
  firstTurn?: { agent: string | null; mode: string | null; tier: string | null; directory?: string | null };
  revision?: number;
  attachmentRevision?: number;
  textOwner?: string;
  failedFeedback?: FailedFeedback[];
  transferred?: boolean;
  transferFiles?: (files: unknown[]) => void;
};
export type FailedFeedback = (FeedbackRequest & { textOwner: string }) | { text: string; textOwner: string; files: ExpiredResearch[] };
export type FeedbackRequest = {
  textOwner: string | null;
  params: Record<string, unknown>; owner: string; binding: AgentBinding | null;
  text: string; files: DraftFile[];
};
type ChatSubmission = { text: string; files: DraftFile[]; binding: AgentBinding | null; attempt?: string; feedback?: FeedbackRequest; canRestoreFeedback?: (textOnly: boolean) => boolean };
export type ChatSendLease = {
  clearSubmittedText(): void;
  finish(outcome: "accepted" | "refused" | "unknown", sessionKey?: string, failure?: RpcError): void;
};
const switchBlocks = ["shared", "unknown_origin", "read_only", "running", "approval", "queue", "uncertain", "continuation"] as const;
export type SwitchBlock = typeof switchBlocks[number];
export type SwitchAgent = { session_key: string; agent_id: string; expected_revision: number; request_id: string };
export type AgentBinding = { agent_id: string; revision: number; blocked?: SwitchBlock | null };
type ChatSendAcknowledgement = ChatRunReceipt & { workflow_answer?: { run_id: string; task_id: string }; message_id?: string; queue_controls?: boolean };

export function readAgentBinding(value: unknown): AgentBinding | null {
  if (value == null) return null;
  const binding = value as AgentBinding;
  if (typeof binding.agent_id !== "string" || !binding.agent_id.trim() || !Number.isSafeInteger(binding.revision) ||
      binding.revision < 0 || (binding.blocked != null && !switchBlocks.includes(binding.blocked))) {
    throw new Error("Invalid chat agent binding");
  }
  return binding;
}

function checkSendBinding(result: Partial<ChatRunReceipt>, params: Record<string, unknown>, expected?: AgentBinding | null) {
  const binding = readAgentBinding(result.agent_binding);
  if (!binding) return;
  const wrongTarget = params.independent_chat && binding.agent_id !== params.agent_id;
  const wrongBinding = params.expected_revision != null && (binding.revision !== params.expected_revision ||
    binding.agent_id !== expected?.agent_id || binding.revision !== expected.revision);
  if (wrongTarget || wrongBinding) {
    throw new Error("Mismatched chat.send binding");
  }
}

export function selectionDenied(failure: unknown) {
  return failure instanceof RpcError && failure.code === -32602 && failure.message === "Workspace selection unavailable or expired";
}

/** A JSON-RPC error answer, or a host failure (`code` -32090). */
export class RpcError extends Error {
  readonly code: number;
  constructor(code: number, message: string, readonly data?: unknown) {
    super(message);
    this.code = code;
  }
}

/**
 * A live frame the host forwarded (`aleph.event`): `stream.<type>` with the
 * stream event as `data`, a Gateway topic such as `connection.warning`, or the
 * desktop host's own `connection.stale` after it dropped frames. Live only:
 * nothing is replayed, so a module refetches when it sees a warning or stale.
 */
export type PanelEvent = { topic: string; data: unknown };

/** What a module that navigated here handed over, e.g. `{ session_key }`. */
export type Intent = Record<string, unknown>;
export type ProjectRoom = Readonly<{
  room_project_id: string;
  worktree_id?: string;
  session_key: string;
  roomGeneration: number;
  current(): boolean;
}>;
export const DASHBOARD_SECTIONS = ["dashboard", "overview", "runtimes", "jobs", "usage", "logs", "subagents", "heartbeat", "trace", "tasks", "extensions", "sessions"] as const;
export type DashboardSection = (typeof DASHBOARD_SECTIONS)[number];
export function readDashboardSection(value: unknown): DashboardSection | undefined {
  return DASHBOARD_SECTIONS.find((section) => section === value);
}
export const AGENT_TABS = ["overview", "files", "skills", "channels", "teams"] as const;
export type AgentTab = typeof AGENT_TABS[number];
export type AgentRoute = { module: "aleph:agents" } & (
  | { agent: string; tab: AgentTab }
  | { agent?: never; tab?: never }
);

export type PanelRoute =
  | AgentRoute
  | { section: DashboardSection }
  | { community: string }
  | { canvas: string }
  | { module: "aleph:memory-nebula" | "aleph:projects"; view?: "table" }
  | { module: "aleph:chat" | "aleph:teams" | "aleph:terminal" };

/**
 * An action with an optional default shortcut. Module commands
 * get the tab key as an id prefix (`aleph:chat/stop`), so two modules cannot
 * claim one id.
 */
export type CommandSpec = {
  id: string;
  label: string;
  defaultKey?: string;
  run(): void;
};

/** What the shell lends a module's SDK; read at call time, never cached. */
export type OfflineReader = () => OfflineAnswer | null;
export type ShellAccess = {
  registerOfflineReader?(read: OfflineReader): () => void;
  quitClient?(): Promise<void>;
  rpc(method: string, params: Record<string, unknown>, voiceBinding?: string): Promise<unknown>;
  teamCommands: Map<string, TeamCommand>;
  generation(): number;
  workspaceGeneration?(): number;
  catalogGrantGeneration?(): number;
  sheetGrantGeneration?(): number;
  sourceGrantGeneration?(source: "document" | "trade" | "research"): number;
  workspaceViews?(): readonly WorkspaceViewSpec[];
  chatForeground?(): boolean;
  hasBoundChatCommands?(): boolean;
  runAppearanceCommand?(input: string): Promise<AppearanceReceipt>;
  connection(): ConnectionState;
  navigate(key: string, intent?: Intent, fromWebRoute?: boolean): boolean;
  /** `from` is the module key that asked; an in-place Overview action queues no landing intent. */
  navigateSection(section: DashboardSection | null, from?: string): void;
  /** The intent last handed to the module `key`, if any. */
  intent(key: string): Intent | null;
  rememberChat(sessionKey: string | null): boolean;
  /** The composer kept for `sessionKey` on this live connection, if any. */
  chatComposer(sessionKey: string | null): ChatComposerState | null;
  dropSheets?(sessionKey: string): void;
  tradeMemory?(sessionKey: string, instance: string): TradeMemory | null;
  sheetMemory?(sessionKey: string, id: string): SheetMemory | null;
  researchDrafts(sessionKey: string): ResearchDrafts | null;
  rememberChatComposer(sessionKey: string | null, state: ChatComposerState | null): void;
  restoreFeedbackDraft(sessionKey: string, request: FailedFeedback): void;
  chatAttachmentReservations?(sessionKey: string | null): DraftFile[];
  observationPosition(module: string): ObservationPosition | null;
  rememberObservation(module: string, position: ObservationPosition | null): void;
  composerId(key: string | null): ComposerId;
  chatDrafts(): ChatDraftChoice[];
  newChatDraft(restore?: string, fresh?: boolean): boolean;
  chatSendPending(id: ComposerId): boolean;
  beginChatSend(id: ComposerId, attempt?: string, feedback?: FeedbackRequest): ((unknown: boolean, refused?: boolean) => void) | null;
  acquireChatSend(sessionKey: string | null, submitted: ChatSubmission): ChatSendLease | null;
  feedbackRequest(id: ComposerId): FeedbackRequest | undefined;
  chatSendUnknown(id: ComposerId, attempt?: string): boolean;
  dismissChatSendUnknown(id: ComposerId, attempt?: string): void;
  onConnection(listener: (state: ConnectionState) => void): () => void;
  onEvent(listener: (event: PanelEvent) => void): () => void;
  /** Register a shortcut action and return its cleanup. */
  registerCommand(spec: CommandSpec): () => void;
};

export type ChatRunReceipt = { run_id: string; session_key: string; agent_binding?: AgentBinding | null };
export type ChatTerminalRun = { run_id: string; session_key?: string };

export function readChatTerminalRun(event: PanelEvent): ChatTerminalRun | undefined {
  if (event.topic !== "stream.run_complete" && event.topic !== "stream.run_error") return;
  const data = event.data as Partial<ChatTerminalRun> | null;
  if (typeof data?.run_id !== "string" || !data.run_id) return;
  if (data.session_key !== undefined && (typeof data.session_key !== "string" || !data.session_key)) return;
  return { run_id: data.run_id, session_key: data.session_key };
}

export function matchesChatTerminal(terminal: ChatTerminalRun, run: ChatRunReceipt): boolean {
  // Standard stream terminals have only a unique run id; an explicit session must agree too.
  return terminal.run_id === run.run_id && (terminal.session_key === undefined || terminal.session_key === run.session_key);
}

export type OwnedChatSend = {
  receipt: Promise<ChatRunReceipt>;
  dispatched(): boolean;
  /** Drop a waiting send, or abort once using the receipt and its original live connection. */
  abort(): void;
  /** Report a terminal matching this send's receipt; any dispatched abort must also be acknowledged. */
  release(): void;
};

type OwnedChatJob = { dispatch(): void; retire(): void };
type OwnedChatLane = {
  binding: string;
  owner?: OwnedChatJob | "unknown-run";
  waiting?: OwnedChatJob;
  close(): void;
};

// The shell outlives tab SDKs. Keep only one owner and one waiting send for its physical binding.
const ownedChatLanes = new WeakMap<ShellAccess, OwnedChatLane>();
const MAX_EARLY_CLEANUP_TERMINALS = 8;
const MAX_CLEANUP_TERMINAL_ID_LENGTH = 1024;

function ownedChatLane(shell: ShellAccess, binding: string): OwnedChatLane {
  const previous = ownedChatLanes.get(shell);
  if (previous?.binding === binding) return previous;
  previous?.close();
  const lane: OwnedChatLane = {
    binding,
    close() {
      if (ownedChatLanes.get(shell) !== lane) return;
      stop();
      ownedChatLanes.delete(shell);
      if (lane.owner !== "unknown-run") lane.owner?.retire();
      lane.waiting?.retire();
      lane.owner = lane.waiting = undefined;
    },
  };
  const stop = shell.onConnection(() => {
    const state = shell.connection();
    if (state.state !== "connected" || state.voice_binding !== binding) lane.close();
  });
  ownedChatLanes.set(shell, lane);
  return lane;
}

type VoiceRpcParams = {
  "voice.turn.capture": { capture_id: string };
  "voice.turn.capture_ready": { capture_id: string };
  "voice.turn.capture_finish": { capture_id: string };
  "voice.turn.capture_cancel": { capture_id: string };
  "voice.turn.transcribe": { turn_id: string; language?: string } & (
    { capture_id: string; audio_base64?: never } | { audio_base64: string; capture_id?: never }
  );
  "voice.turn.synthesize": { turn_id: string; text: string };
  "voice.turn.cancel": { turn_id: string };
};

export type SessionRefresh = { readonly queued: boolean; result: Promise<unknown> };

export type PanelSdk = {
  quitClient?(): Promise<void>;
  readonly key: string;
  readonly generation: number;
  registerOfflineReader?(read: OfflineReader): () => void;
  chatForeground(): boolean;
  hasBoundChatCommands(): boolean;
  revokeViewerGrant(id: string): Promise<void>;
  /** Local notice for a directly submitted /config command. */
  runAppearanceCommand?(input: string): Promise<AppearanceReceipt>;
  active(): boolean;
  workspaceGeneration(): number;
  catalogGrantGeneration(): number;
  sheetGrantGeneration(): number;
  sourceGrantGeneration(source: "document" | "trade" | "research"): number;
  workspaceViews(): readonly WorkspaceViewSpec[];
  invoke(method: string, params?: Record<string, unknown>): Promise<unknown>;
  refreshSession(method: "sessions.list" | "thinking.get" | "chat.history", params?: Record<string, unknown>, needed?: () => boolean): SessionRefresh;
  /** Stable identity for the live shell connection generation, shared across module remounts. */
  connectionScope(): object;
  teamCommand(team: string): TeamCommand | undefined;
  rememberTeamCommand(team: string, command: TeamCommand | undefined): void;
  /** A started request may finish after this module unmounts, while its shell generation remains current. */
  invokeOnConnection(method: string, params?: Record<string, unknown>): Promise<unknown>;
  /** Release a viewer on its original connection, including after Chat unmounts. */
  tradeViewerCloser(sessionKey: string): (id: string, instance: string, viewerId: string) => Promise<void>;
  designPreviewCloser(sessionKey: string): (viewerId: string) => Promise<void>;
  voiceActive(): boolean;
  invokeVoice<M extends keyof VoiceRpcParams>(method: M, params: VoiceRpcParams[M]): Promise<unknown>;
  sendOwnedChat(params: Record<string, unknown>, canDispatch?: () => boolean, expected?: AgentBinding | null): OwnedChatSend;
  /** One-shot: on voice connection loss or just before this SDK is disposed. */
  onInvalidate(listener: () => void): () => void;
  subscribe(listener: (state: ConnectionState) => void): () => void;
  /** Live events whose topic starts with `topicPrefix` (`"stream."`, `"connection."`). */
  on(topicPrefix: string, listener: (event: PanelEvent) => void): () => void;
  connection(): ConnectionState;
  navigate(key: string, intent?: Intent): boolean;
  navigateSection(section: DashboardSection | null): void;
  /** What the module that navigated here handed over, if any. */
  intent(): Intent | null;
  rememberChat(sessionKey: string | null): boolean;
  chatComposer(sessionKey: string | null): ChatComposerState | null;
  dropSheets?(sessionKey: string): void;
  tradeMemory?(sessionKey: string, instance: string): TradeMemory | null;
  sheetMemory?(sessionKey: string, id: string): SheetMemory | null;
  researchDrafts(sessionKey: string): ResearchDrafts | null;
  rememberChatComposer(sessionKey: string | null, state: ChatComposerState | null): void;
  restoreFeedbackDraft(sessionKey: string, request: FailedFeedback): void;
  chatAttachmentReservations?(sessionKey: string | null): DraftFile[];
  acquireChatSend(sessionKey: string | null, submitted: ChatSubmission): ChatSendLease | null;
  observationPosition(): ObservationPosition | null;
  rememberObservation(position: ObservationPosition | null): void;
  switchChatAgent(change: SwitchAgent): Promise<AgentBinding>;
  sendChat(params: Record<string, unknown>, lease?: ChatSendLease, expected?: AgentBinding | null): Promise<ChatSendAcknowledgement>;
  chatDrafts(): ChatDraftChoice[];
  newChatDraft(restore?: string, fresh?: boolean): boolean;
  chatSendPending(key: string | null): boolean;
  feedbackRequest(key: string | null): FeedbackRequest | undefined;
  chatSendUnknown(key: string | null, attempt?: string): boolean;
  dismissChatSendUnknown(key: string | null, attempt?: string): void;
  /** Commands this module offers while it is mounted. */
  commands: {
    /** `id` is local to the module; the shell sees `<tab key>/<id>`. */
    register(spec: CommandSpec): () => void;
  };
  dispose(): void;
};

const connectionScopes = new WeakMap<ShellAccess, { generation: number; scope: object }>();
function scopeForConnection(shell: ShellAccess, generation: number): object {
  const existing = connectionScopes.get(shell);
  if (existing?.generation === generation) return existing.scope;
  const scope = {};
  connectionScopes.set(shell, { generation, scope });
  return scope;
}

export function createSdk(key: string, generation: number, shell: ShellAccess, room?: ProjectRoom): PanelSdk {
  let disposed = false;
  let roomPosition: ObservationPosition | null = null;
  let disposing = false;
  const releases = new Set<() => void>();
  const invalidators = new Set<() => void>();
  const current = () => !disposed && shell.generation() === generation && (!room || room.current());
  const initialConnection = shell.connection();
  const binding = initialConnection.state === "connected" ? initialConnection.voice_binding : undefined;
  const voiceBinding = typeof binding === "string" && binding.trim() ? binding : undefined;
  const bound = () => {
    const state = shell.connection();
    return voiceBinding !== undefined && shell.generation() === generation &&
      state.state === "connected" && state.voice_binding === voiceBinding;
  };
  const voiceActive = () => !disposed && bound();
  const dispatchVoice = (method: string, params: Record<string, unknown>) => {
    if (voiceBinding === undefined || !bound()) throw new Error("Voice connection unavailable");
    return shell.rpc(method, params, voiceBinding);
  };
  const ownsChat = () => key === CHAT_TAB && current();
  const runAppearanceCommand = shell.runAppearanceCommand;
  const ownsChatSession = (sessionKey: string | null) => ownsChat() && (!room || sessionKey === room.session_key);
  const ownsObservation = () => current() && (key === CHAT_TAB || key === TEAMS_TAB);
  // A listener registration the SDK releases on `dispose()`.
  const hold = (stop: () => void) => {
    const release = () => {
      stop();
      releases.delete(release);
    };
    releases.add(release);
    return release;
  };

  const pendingReads = new Map<string, SessionRefresh & { readers: (() => boolean)[] }>();
  const sdk: PanelSdk = {
    key,
    generation,
    active: current,
    workspaceGeneration: () => room?.roomGeneration ?? shell.workspaceGeneration?.() ?? 0,
    catalogGrantGeneration: () => shell.catalogGrantGeneration?.() ?? 0,
    sheetGrantGeneration: () => shell.sheetGrantGeneration?.() ?? 0,
    sourceGrantGeneration: source => shell.sourceGrantGeneration?.(source) ?? 0,
    workspaceViews() {
      if (!current()) return [];
      const views = shell.workspaceViews?.() ?? [];
      if (room?.worktree_id) return [];
      if (!room) return views;
      // A room claim scopes built-ins only. It never selects a project for community modules.
      const scope = { projectId: room.room_project_id, sessionKey: room.session_key,
        roomGeneration: room.roomGeneration, connectionGeneration: generation };
      return views.map(view => ({ ...view, room: scope }));
    },
    registerOfflineReader: read => ownsChat() && !room && shell.registerOfflineReader
      ? hold(shell.registerOfflineReader(() => ownsChat() && shell.chatForeground?.() ? read() : null))
      : () => {},
    chatForeground: () => current() && (shell.chatForeground?.() ?? false),
    hasBoundChatCommands: () => current() && !!shell.hasBoundChatCommands?.(),
    async revokeViewerGrant(grant_id) {
      if (shell.generation() === generation) await shell.rpc("browser.viewer.grant.revoke", { grant_id });
    },
    runAppearanceCommand: key === CHAT_TAB && runAppearanceCommand ? async (input) => {
      if (!ownsChat()) throw new Error("disposed");
      return runAppearanceCommand(input);
    } : undefined,
    quitClient: key === CHAT_TAB && shell.quitClient ? async () => {
      if (!ownsChat() || !shell.quitClient) throw new Error("disposed");
      await shell.quitClient();
    } : undefined,
    connectionScope: () => scopeForConnection(shell, generation),
    teamCommand: team => current() && key === CHAT_TAB ? shell.teamCommands.get(team) : undefined,
    rememberTeamCommand(team, command) {
      if (!current() || key !== CHAT_TAB) return;
      if (command) shell.teamCommands.set(team, command);
      else shell.teamCommands.delete(team);
    },
    refreshSession(method, params = {}, needed = () => true) {
      const id = JSON.stringify([method, params]);
      const pending = pendingReads.get(id);
      if (pending) {
        pending.readers.push(needed);
        return pending;
      }
      // A turn can invalidate the same snapshot across several animation frames.
      // Bound the wait from the first event and retain invalidations after dispatch.
      const read = {
        readers: [needed],
        queued: true,
        result: new Promise<unknown>(resolve => setTimeout(() => {
          read.queued = false;
          pendingReads.delete(id);
          // A later snapshot or a conversation change may supersede every reader.
          resolve(read.readers.some(wants => wants()) ? sdk.invoke(method, params) : null);
        }, 400)),
      };
      pendingReads.set(id, read);
      return read;
    },
    async invoke(method, params = {}) {
      const directory = key === CHAT_TAB && method === "sessions.directory" ? { ...params } : undefined;
      for (let attempt = 0; ; attempt++) {
        if (!current()) throw new Error("disposed");
        try {
          return await shell.rpc(method, directory ?? params);
        } catch (error) {
          // Only the host's pre-dispatch refusal is safe to replay. Never retry an ambiguous failure.
          const retryableRead = key === "shell:identity" ? method === "users.me" :
            ownsChat() && (chatRestoreReads.has(method) || directory?.action === "inspect");
          if (attempt >= 2 || !retryableRead ||
              !(error instanceof RpcError) || error.code !== HOST_UNAVAILABLE ||
              error.message !== "the ordinary RPC queue is full") throw error;
        } finally {
          if (!current()) throw new Error("disposed");
        }
        await new Promise(resolve => setTimeout(resolve, attempt === 0 ? 16 : 64));
      }
    },
    async invokeOnConnection(method, params = {}) {
      if (!current()) throw new Error("disposed");
      try {
        const result = await shell.rpc(method, params);
        if (shell.generation() !== generation) throw new Error("connection changed");
        return result;
      } catch (error) {
        if (shell.generation() !== generation) throw new Error("connection changed");
        throw error;
      }
    },
    tradeViewerCloser(sessionKey) {
      const ownedSession = ownsChatSession(sessionKey);
      return async (id, instance, viewerId) => {
        const params = {
          key: { session: sessionKey, kind: "simulation", id }, session_instance: instance,
          command: { type: "detach", view_id: viewerId },
        };
        // Detach is idempotent. A lost reply must not leave the last viewer playing.
        let delay = 150;
        while (ownedSession && shell.generation() === generation && shell.connection().state === "connected") {
          try { await shell.rpc("workbench.trade", params); return; }
          catch (error) {
            if (shell.generation() !== generation || (error instanceof RpcError &&
                [-32601, -32602, -32008, -32009].includes(error.code))) return;
            await new Promise(resolve => setTimeout(resolve, delay));
            delay = Math.min(5000, delay * 2);
          }
        }
      };
    },
    designPreviewCloser(sessionKey) {
      const ownedSession = ownsChatSession(sessionKey);
      return async (viewerId) => {
        if (!ownedSession || shell.generation() !== generation) return;
        await shell.rpc("browser.design_preview", {
          session_key: sessionKey, operation: { action: "close", viewer_id: viewerId },
        });
      };
    },
    voiceActive,
    async invokeVoice(method, params) {
      if (!voiceActive()) throw new Error("Voice connection unavailable");
      try {
        return await dispatchVoice(method, params);
      } finally {
        if (!voiceActive()) throw new Error("Voice connection unavailable");
      }
    },
    sendOwnedChat(params, canDispatch, expected) {
      if (voiceBinding === undefined || !voiceActive() || disposing) throw new Error("Voice connection unavailable");
      if (room && (params.session_key !== room.session_key || params.project_id !== room.room_project_id)) {
        throw new Error("Voice send does not match the selected project room");
      }
      const target = typeof params.session_key === "string" ? params.session_key : null;
      const id = shell.composerId(target);
      const lane = ownedChatLane(shell, voiceBinding);
      if (lane.waiting) throw new Error("Voice Chat already has a waiting send");
      let sendParams: Record<string, unknown> | undefined = { ...params, run_only: true };
      let run: ChatRunReceipt | undefined;
      let dispatched = false;
      let abandoned = false;
      let terminalSeen = false;
      let abortState: "not-sent" | "unconfirmed" | "confirmed-noop" = "not-sent";
      let stopInvalidation: (() => void) | undefined;
      let stopTerminals: (() => void) | undefined;
      const early: ChatTerminalRun[] = [];
      let resolve!: (run: ChatRunReceipt) => void;
      let reject!: (error: unknown) => void;
      const receipt = new Promise<ChatRunReceipt>((yes, no) => { resolve = yes; reject = no; });
      // A queued send can be cancelled synchronously during disposal, before its caller awaits.
      void receipt.catch(() => {});

      const detach = () => {
        stopInvalidation?.();
        stopTerminals?.();
        stopInvalidation = stopTerminals = undefined;
        early.length = 0;
        sendParams = undefined;
      };
      const release = () => {
        if (lane.owner !== job) return;
        detach();
        const next = lane.waiting;
        lane.waiting = undefined;
        lane.owner = next;
        if (next) next.dispatch();
        else lane.close();
      };
      const recordTerminal = () => {
        if (!run) return;
        terminalSeen = true;
        // A terminal proves the run stopped, not that a dispatched abort freed the host slot.
        if (abortState !== "unconfirmed") release();
      };
      const abortRun = async () => {
        if (!run || !bound() || abortState !== "not-sent" || lane.owner !== job) return;
        abortState = "unconfirmed";
        const { run_id } = run;
        try {
          const ack = (await dispatchVoice("chat.abort", { run_id, run_only: true })) as {
            run_id?: unknown; aborted?: unknown; dropped?: unknown;
          } | null;
          if (ack?.run_id !== run_id || ack.dropped !== 0 || typeof ack.aborted !== "boolean") return;
          if (ack.aborted) release();
          else {
            abortState = "confirmed-noop";
            if (terminalSeen) release();
          }
        } catch {
          // The host slot is unconfirmed even if a terminal arrived. Only retirement can recover.
        }
      };
      const abort = () => {
        if (lane.waiting === job) {
          lane.waiting = undefined;
          detach();
          reject(new Error("Voice Chat send cancelled before dispatch"));
        } else if (lane.owner === job && !abandoned) {
          abandoned = true;
          stopInvalidation?.();
          if (!bound()) return;
          stopTerminals = shell.onEvent((event) => {
            if (lane.owner !== job || !bound()) return;
            const terminal = readChatTerminalRun(event);
            if (!terminal) return;
            if (run) {
              if (matchesChatTerminal(terminal, run)) recordTerminal();
            } else if (early.length < MAX_EARLY_CLEANUP_TERMINALS && terminal.run_id.length <= MAX_CLEANUP_TERMINAL_ID_LENGTH &&
              (terminal.session_key?.length ?? 0) <= MAX_CLEANUP_TERMINAL_ID_LENGTH &&
              !early.some((entry) => entry.run_id === terminal.run_id && entry.session_key === terminal.session_key)) {
              early.push(terminal);
            }
          });
          void abortRun();
        }
      };
      const dispatch = async () => {
        if (!voiceActive() || disposing) {
          reject(new Error("disposed"));
          release();
          return;
        }
        const finish = shell.beginChatSend(id);
        if (!finish) {
          reject(new Error("A send is already pending"));
          release();
          return;
        }
        let unknown = true;
        try {
          if (canDispatch && !canDispatch()) throw new Error("Voice Chat submission expired");
          dispatched = true;
          const sending = dispatchVoice("chat.send", sendParams!);
          sendParams = undefined;
          const result = (await sending) as Partial<ChatRunReceipt> | null;
          if (lane.owner !== job) return;
          if (typeof result?.run_id !== "string" || !result.run_id || typeof result.session_key !== "string" || !result.session_key ||
              (target !== null && result.session_key !== target)) {
            throw new Error("Invalid chat.send receipt");
          }
          checkSendBinding(result, params, expected);
          run = { run_id: result.run_id, session_key: result.session_key,
            ...(result.agent_binding ? { agent_binding: result.agent_binding } : {}) };
          unknown = false;
          finish(false);
          if (!voiceActive()) abort();
          const received = run;
          if (abandoned) {
            if (bound() && early.some((terminal) => matchesChatTerminal(terminal, received))) recordTerminal();
            else void abortRun();
          }
          if (voiceActive()) resolve({ ...received });
          else reject(new Error("disposed"));
        } catch (error) {
          if (!dispatched) {
            unknown = false;
            reject(error);
            release();
            return;
          }
          // A failed send may already have reached Core. Without its receipt only retirement is safe.
          if (error instanceof RpcError && error.code !== HOST_UNAVAILABLE) unknown = false;
          if (lane.owner === job) lane.owner = "unknown-run";
          detach();
          reject(voiceActive() ? error : new Error("disposed"));
        } finally {
          finish(unknown);
          early.length = 0;
        }
      };
      const job: OwnedChatJob = {
        dispatch: () => { void dispatch(); },
        retire() {
          detach();
          reject(new Error("disposed"));
        },
      };
      const waiting = lane.owner !== undefined;
      if (waiting) lane.waiting = job;
      else lane.owner = job;
      stopInvalidation = sdk.onInvalidate(abort);
      if (!waiting) job.dispatch();
      return { receipt, dispatched: () => dispatched, abort, release: recordTerminal };
    },
    onInvalidate(listener) {
      if (!voiceActive() || disposing) {
        listener();
        return () => {};
      }
      let listening = true;
      const invalidate = () => {
        if (!listening) return;
        release();
        listener();
      };
      const stop = shell.onConnection(() => {
        if (!voiceActive()) invalidate();
      });
      const release = hold(() => {
        if (!listening) return;
        listening = false;
        stop();
        invalidators.delete(invalidate);
      });
      invalidators.add(invalidate);
      return release;
    },
    subscribe(listener) {
      if (!current()) throw new Error("disposed");
      return hold(
        shell.onConnection((state) => {
          if (current()) listener(state);
        }),
      );
    },
    on(topicPrefix, listener) {
      if (disposed) throw new Error("disposed");
      return hold(
        shell.onEvent((event) => {
          if (current() && event.topic.startsWith(topicPrefix)) listener(event);
        }),
      );
    },
    connection: () => shell.connection(),
    navigate(target, intent) {
      return current() && shell.navigate(target, intent);
    },
    navigateSection(section) {
      if (current()) shell.navigateSection(section, key);
    },
    intent: () => !current() ? null : room
      ? room.worktree_id ? { session_key: room.session_key, worktree_id: room.worktree_id }
        : { room_project_id: room.room_project_id, session_key: room.session_key }
      : shell.intent(key),
    rememberChat: (sessionKey) => ownsChat() && (room ? sessionKey === room.session_key : shell.rememberChat(sessionKey)),
    dropSheets: sessionKey => { if (ownsChatSession(sessionKey)) shell.dropSheets?.(sessionKey); },
    tradeMemory: (sessionKey, instance) => ownsChatSession(sessionKey) ? shell.tradeMemory?.(sessionKey, instance) ?? null : null,
    sheetMemory: (sessionKey, id) => ownsChatSession(sessionKey) ? shell.sheetMemory?.(sessionKey, id) ?? null : null,
    researchDrafts: (sessionKey) => ownsChatSession(sessionKey) ? shell.researchDrafts(sessionKey) : null,
    chatComposer: (sessionKey) => ownsChatSession(sessionKey) ? shell.chatComposer(sessionKey) : null,
    rememberChatComposer(sessionKey, state) {
      if (ownsChatSession(sessionKey)) shell.rememberChatComposer(sessionKey, state);
    },
    restoreFeedbackDraft(sessionKey, request) {
      if (ownsChatSession(sessionKey)) shell.restoreFeedbackDraft(sessionKey, request);
    },
    chatAttachmentReservations: (sessionKey) => ownsChatSession(sessionKey) ? shell.chatAttachmentReservations?.(sessionKey) ?? [] : [],
    acquireChatSend: (sessionKey, submitted) => ownsChatSession(sessionKey) ? shell.acquireChatSend(sessionKey, submitted) : null,
    observationPosition: () => ownsObservation() ? (room ? roomPosition : shell.observationPosition(key)) : null,
    rememberObservation(position) {
      if (!ownsObservation()) return;
      if (room) roomPosition = position;
      else shell.rememberObservation(key, position);
    },
    async switchChatAgent(change) {
      if (!ownsChat() || room || !change.session_key?.trim() || !change.agent_id?.trim() || !change.request_id?.trim() ||
          !Number.isSafeInteger(change.expected_revision) || change.expected_revision < 0) throw new Error("Invalid chat switch");
      const id = shell.composerId(change.session_key);
      const finish = !shell.chatSendUnknown(id) && shell.beginChatSend(id);
      if (!finish) throw new Error("A send is already pending");
      try {
        const binding = readAgentBinding(await shell.rpc("chat.switch_agent", change));
        if (!binding || binding.agent_id !== change.agent_id || binding.revision <= change.expected_revision) {
          throw new Error("Invalid chat.switch_agent acknowledgement");
        }
        return binding;
      } finally {
        finish(false);
        if (!current()) throw new Error("disposed");
      }
    },
    async sendChat(params, lease, expected) {
      const target = typeof params.session_key === "string" ? params.session_key : null;
      const legacyFinish = lease || !ownsChat() ? null : shell.beginChatSend(shell.composerId(target));
      if (ownsChat() && !lease && !legacyFinish) throw new Error("A send is already pending");
      let outcome: "accepted" | "refused" | "unknown" = "unknown";
      let acknowledgedKey: string | undefined;
      let refusal: RpcError | undefined;
      try {
        if (!ownsChat()) throw new Error("disposed");
        if (room && (params.session_key !== room.session_key || (room.worktree_id
          ? params.worktree_id !== room.worktree_id || params.project_id !== undefined
          : params.project_id !== room.room_project_id))) {
          outcome = "refused";
          throw new Error("Chat send does not match the selected project room");
        }
        const result = (await shell.rpc("chat.send", params)) as ChatSendAcknowledgement | null;
        if (typeof result?.session_key !== "string" || !result.session_key ||
            typeof result.run_id !== "string" || !result.run_id || (target !== null && result.session_key !== target)) {
          throw new Error("Invalid chat.send acknowledgement");
        }
        checkSendBinding(result, params, expected);
        if (lease) { outcome = "accepted"; acknowledgedKey = result.session_key; }
        if (!current()) throw new Error("disposed");
        outcome = "accepted";
        return result;
      } catch (failure) {
        if (failure instanceof RpcError && failure.code !== HOST_UNAVAILABLE) {
          refusal = failure;
          outcome = "refused";
        }
        if (!current()) throw new Error("disposed");
        throw failure;
      } finally {
        if (lease) lease.finish(outcome, acknowledgedKey, refusal);
        else legacyFinish?.(outcome === "unknown");
      }
    },
    chatDrafts: () => ownsChatSession(null) ? shell.chatDrafts() : [],
    newChatDraft: (restore, fresh) => ownsChatSession(null) && shell.newChatDraft(restore, fresh),
    chatSendPending: (key) => ownsChatSession(key) && shell.chatSendPending(shell.composerId(key)),
    feedbackRequest: key => ownsChatSession(key) ? shell.feedbackRequest(shell.composerId(key)) : undefined,
    chatSendUnknown: (key, attempt) => ownsChatSession(key) && shell.chatSendUnknown(shell.composerId(key), attempt),
    dismissChatSendUnknown(key, attempt) {
      if (ownsChatSession(key)) shell.dismissChatSendUnknown(shell.composerId(key), attempt);
    },
    commands: {
      register(spec) {
        if (disposed) throw new Error("disposed");
        return hold(
          shell.registerCommand({
            ...spec,
            id: `${key}/${spec.id}`,
            run: () => {
              if (current()) spec.run();
            },
          }),
        );
      },
    },
    dispose() {
      if (disposed || disposing) return;
      disposing = true;
      try {
        for (const invalidate of [...invalidators]) invalidate();
      } finally {
        disposed = true;
        for (const release of [...releases]) release();
      }
    },
  };
  return sdk;
}

/** Desktop IPC and Gateway share the same versioned approval contract. */
export async function approvalSnapshot(sdk: PanelSdk) {
  try {
    return await sdk.invoke("exec.approvals.pending", { guided_version: 1 });
  } catch (error) {
    // Older hosts and connections without a guided actor can still serve ordinary approvals.
    if (!(error instanceof RpcError) || error.code !== -32602 || !sdk.active()) throw error;
    return sdk.invoke("exec.approvals.pending");
  }
}
