import type { TradeMemory } from "../modules/chat/TradePanel";
import type { SheetMemory } from "../modules/chat/workbenchDraft";
// The Panel shell: a fixed two-column frame (menu on the left, the mounted
// module or Settings on the right), connection, the capability snapshot, the
// user's layout and personal preferences. Layout, projection and preference
// rules live in the Rust `aleph/panel` module.
import { batch, cleanup, colorScheme, computed, effect, fontScale, horizontalSizeClass, host, lifecycle, linkedSignal, pixelRatio, platform, Scroll, signal, Storage, Text, untracked, View, windowSize, type JSX, type Signal, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { AlertModel, PanelModel } from "aleph/panel";
import { Agents } from "../modules/Agents";
import { selectionView, type SelectionView } from "../modules/chat/workspaceSelection";
import { draftAttachmentName, type DraftFile, type ExpiredResearch } from "../modules/chat/draftAttachments";
import { graphemeEnds } from "../modules/chat/liveTextReveal";
import { Chat } from "../modules/Chat";
import { ChatAnswer, type OfflineAnswer } from "../modules/chat/ChatAnswer";
import { SidebarFocus } from "../modules/Sessions";
import { createExecutionApprovals } from "../modules/chat/ExecutionApprovals";
import { MemoryNebula } from "../modules/MemoryNebula";
import { createMemoryBatchScopes } from "../modules/MemoryVault";
import { type DelegationMemory, utc } from "../modules/prDelegationFields";
import { Overview } from "../modules/Overview";
import { TaskMemory, revalidateTaskAccess, type ProjectChange } from "../modules/worktrees/memory";
import { Projects } from "../modules/Projects";
import { CommunityModule } from "../modules/CommunityModule";
import { BrowserPanelButton } from "./BrowserPanelButton";
import { Teams } from "../modules/Teams";
import { Terminal } from "../modules/Terminal";
import { VOICE_CAPTURE_HOST_TIMEOUT_MS } from "../modules/voiceHostAudio";
import { bindCommands, type BindingProblem, type KeyedCommand, menuCommands, resolveKeys, shellCommands, validateBinding } from "./commands";
import { connectRemote } from "./auth";
import { PairingForm } from "./PairingForm";
import { type Binding, type Prefs, readPrefs } from "./prefs";
import { isNativeDesktop } from "./windowBackground";
import { appearanceController } from "./appearance";
import { connectionChanged, createPanelRpc, readConnection } from "./panelRpc";
import { createReembedJob } from "./reembedJob";
import { AGENT_TABS, type AgentRoute, type AgentTab, type ChatComposerState, type FailedFeedback, type FeedbackRequest, type ChatSendLease, type CommandSpec, type ConnectionState, composerKey, createChatSends, createSdk, type Intent, type ObservationPosition, type OfflineReader, type PanelEvent, type PanelRoute, type PanelSdk, type ProjectRoom, type ResearchDrafts, readDashboardSection, type ShellAccess, selectionDenied } from "./sdk";
import { createWorkspaceEditor } from "./GatewayWorkspaces";
import type { EmbeddingDraftRecovery } from "./GatewayEmbeddingProviders";
import type { GenerationDraftRecovery } from "./GatewayGeneration";
import { Settings, type SettingsNavigationGuard } from "./Settings";
import { MessageError, messageSignal, type MessageRef, type createPanelI18n } from "../i18n";
import { createGatewayGeneral } from "./GatewayGeneral";
import { desktopRail, railEdge } from "../ui/titleBandModel";
import { SettingsSidebar } from "./SettingsSidebar";
import type { FilterFocusRegistration } from "./ListFilter";
import { isSettingsSection, type SettingsSection } from "./settingsSections";
import { ChatSidebar, WorkbenchAlertsButton, type ChatSidebarContent } from "./ChatSidebar";
import { createDesktopUpdate } from "./desktopUpdate";
import { createLocalRestart, type LocalRestart, LocalRestartNotice } from "./localRestart";
import { Sidebar, SidebarModules } from "./Sidebar";
import { SidebarIdentity } from "./SidebarIdentity";
import { MoreDrawer } from "./MoreDrawer";
import { bandWorkspace, chatGlass, GlassGroup, glassOptions, groundGradient, panelGround, PaneFrame, PanelAction, PanelTitleBand, PanelWorkspace, reportWindowScheme, touchLayout, watchWindowChrome } from "../ui";
import { PhoneAlerts, type SystemAlert } from "./PhoneAlerts";
import { projectPanelView, localizedTabLabel, tabLabel, type LayoutSave, type PanelTab, type PanelView, type Slot } from "./view";
import { WorkbenchIcon } from "./WorkbenchIcon";
import { WorkspaceToggle } from "./WorkspacePane";

const INITIAL: ConnectionState = { state: "connecting", endpoint: "", subject: null, pairing: false };
const OVERVIEW = "aleph:overview";
const CHAT = "aleph:chat";
const TERMINAL = "aleph:terminal";
const NATIVE_DESKTOP = isNativeDesktop(platform.os);
const DESKTOP_WORKBENCH = NATIVE_DESKTOP || (platform.os === "web" && platform.desktop);

export type SetWorkbenchSidebarContent = (render: (() => JSX.Element) | null) => void;
type WorkbenchSidebarContent = { mountKey: string; render: () => JSX.Element };

type PhoneOverlay = "more" | "alerts";
type WebRoute = PanelRoute | { overlay: PhoneOverlay } | { settings: SettingsSection };

function draftSummary(state: ChatComposerState) {
  const file = state.files[0] as DraftFile | undefined;
  const text = state.text.trim() || (file && draftAttachmentName(file)) || state.firstTurn?.directory || "";
  const line = text.replace(/\s+/g, " ");
  let count = 0;
  for (const end of graphemeEnds(line)) {
    if (++count === 32 && end < line.length) return line.slice(0, end) + "…";
  }
  return line;
}

function readWebRoute(route: unknown): WebRoute | null {
  const settings = (route as { settings?: unknown } | null)?.settings;
  if (isSettingsSection(settings)) return { settings };
  const overlay = (route as { overlay?: unknown } | null)?.overlay;
  if (overlay === "more" || overlay === "alerts") return { overlay };
  const section = readDashboardSection((route as { section?: unknown } | null)?.section);
  if (section) return { section };
  const community = (route as { community?: unknown } | null)?.community;
  if (typeof community === "string" && PanelModel.communityKey(community)) return { community };
  const canvas = (route as { canvas?: unknown } | null)?.canvas;
  if (typeof canvas === "string" && /^[a-zA-Z0-9_-]{1,128}$/.test(canvas)) return { canvas };
  const value = route as { module?: unknown; view?: unknown; agent?: unknown; tab?: unknown } | null;
  if (value?.module === "aleph:agents" && value.view === undefined) {
    const { agent, tab } = value;
    if (agent === undefined && tab === undefined) return { module: value.module };
    if (typeof agent === "string" && agent.length > 0 && agent.length <= 256
      && !/[\u0000-\u001f\u007f]/.test(agent) && AGENT_TABS.includes(tab as AgentTab)) {
      return { module: value.module, agent, tab: tab as AgentTab };
    }
    return null;
  }
  if (value?.module === "aleph:sessions" && value.view === undefined) return { section: "sessions" };
  if ((value?.module === "aleph:chat"
    || value?.module === "aleph:projects"
    || value?.module === "aleph:teams" || value?.module === "aleph:terminal") && value.view === undefined) {
    return { module: value.module };
  }
  if (value?.module === "aleph:memory-nebula" && (value.view === undefined || value.view === "table")) {
    return { module: value.module, ...(value.view ? { view: value.view } : {}) };
  }
  return null;
}

const rpc = createPanelRpc((topic, envelope) => host.call(topic, envelope,
  envelope.voice_binding !== undefined && envelope.method === "voice.turn.capture"
    ? { timeout: VOICE_CAPTURE_HOST_TIMEOUT_MS } : undefined));

export function Shell(props: { i18n: ReturnType<typeof createPanelI18n>; initialConnection?: unknown; welcome?: "chat" | "tools" }) {
  const welcome = signal(props.welcome);
  type FilterLocation = "module" | "settings" | "navigation";
  const mountedFilters = new Map<FilterLocation, () => boolean>();
  const registerFilter = (location: FilterLocation): FilterFocusRegistration => (focus) => {
    mountedFilters.set(location, focus);
    return () => {
      if (mountedFilters.get(location) === focus) mountedFilters.delete(location);
    };
  };
  const moduleFilter = registerFilter("module");
  const settingsFilter = registerFilter("settings");
  const navigationFilter = registerFilter("navigation");
  const connection = signal<ConnectionState>(INITIAL);
  const localRestart = createLocalRestart();
  const desktopUpdate = NATIVE_DESKTOP && host.available() ? createDesktopUpdate() : undefined;
  const generation = signal(0);
  const webForeground = signal(true);
  type Registration = { run_id: string; phase: "running" | "queued" };
  const runningSessions = signal<Map<string, Registration | null> | null>(null);
  const runningNeedsRead = signal(true);
  let runningSequence: number | null = null;
  let runningRequest = 0;

  function applyRunningSessions(keys: unknown, sequence: unknown, registrations: unknown) {
    if (!Array.isArray(keys) || keys.some((key) => typeof key !== "string" || !key)) return;
    if (typeof sequence === "number" && Number.isSafeInteger(sequence) && sequence >= 0) {
      if (runningSequence !== null && sequence <= runningSequence) return;
      runningSequence = sequence;
    } else if (sequence !== undefined || runningSequence !== null) return;
    const index = new Map<string, Registration | null>();
    for (const key of keys) {
      const entry = (registrations as Record<string, Partial<Registration>> | undefined)?.[key];
      index.set(key, entry && typeof entry.run_id === "string" && entry.run_id && (entry.phase === "running" || entry.phase === "queued")
        ? { run_id: entry.run_id, phase: entry.phase } : null);
    }
    runningSessions.set(index);
    return true;
  }

  async function readRunningSessions() {
    const request = ++runningRequest;
    const owner = generation();
    try {
      const result = await rpc("gateway.metrics.run_concurrency", {}) as { running_sessions?: unknown; running_seq?: unknown; registrations?: unknown };
      if (owner === generation() && request === runningRequest) applyRunningSessions(result?.running_sessions, result?.running_seq, result?.registrations);
    } catch {
      // A live versioned snapshot can still populate the count.
    }
  }
  let alertModel = new AlertModel();
  const alerts = signal<SystemAlert[]>([]);
  const traceWarnings = signal<string[]>([]);
  const publishAlerts = () => alerts.set(alertModel.visible() as SystemAlert[]);
  const view = signal<PanelView | null>(null);
  const notice = messageSignal(props.i18n.t);
  const settingsSection = signal<SettingsSection | null>(null);
  const i18n = props.i18n;
  if (platform.os === "web" && host.available()) {
    effect(() => {
      void host.call("aleph.panelLanguage", i18n.locale()).catch(() => {});
    });
  }
  const general = createGatewayGeneral(i18n);
  cleanup(() => general.connect(null));
  const settingsOpen = () => settingsSection() !== null;
  const phoneOverlay = signal<PhoneOverlay | null>(null);
  let bandAlerts: "local" | "routed" | null = null;
  const prefs = signal<Prefs | null>(null);
  const typingSpeedDraft = signal<number | null>(null);
  const typingSpeed = computed(() => typingSpeedDraft() ?? (prefs() ?? readPrefs(null)).typingSpeed);
  const prefsSaveFailed = signal(false);
  const readerMode = signal(false);
  const sidebarOpen = signal(true);
  // Commands the mounted module registered (already prefixed with its key).
  const moduleCommands = signal<CommandSpec[]>([]);
  // Every module command seen this session, kept after its module unmounts
  // so Settings (which unmounts the module) can still list and rebind it.
  // Only names and default keys are kept, never the callbacks.
  const seenModuleCommands = signal<Map<string, KeyedCommand>>(new Map());
  // Keys the platform refused to bind, by command id.
  const keyFailures = signal<Map<string, string>>(new Map());
  const listeners = new Set<(state: ConnectionState) => void>();
  const eventListeners = new Set<(event: PanelEvent) => void>();
  // Keep only the last confirmed identity, never a cache of previous identities.
  let delegations: DelegationMemory = { pendingIds: [], asOf: null };
  const intents = new Map<string, Intent>();
  const approvalSession = signal<string | null>(null);
  let identity: { endpoint: string; subject: string } | null = null;
  let workspaceEditor = createWorkspaceEditor();
  function createEmbeddingRecovery(): EmbeddingDraftRecovery {
    return {
      current: null,
      trackEdit() {
        const previous = desktopUpdate?.lastFailure();
        return () => connection().state !== "connected" &&
          (desktopUpdate?.offer()?.state === "installing" || desktopUpdate?.lastFailure() !== previous);
      },
    };
  }
  let embeddingRecovery = createEmbeddingRecovery();
  let generationRecovery: GenerationDraftRecovery = { current: null };
  let memoryBatchScopes = createMemoryBatchScopes();
  const observationPositions = new Map<string, ObservationPosition>();
  const trades = new Map<string, TradeMemory>();
  const sheets = new Map<string, Map<string, SheetMemory>>();
  function clearSheets() {
    for (const documents of sheets.values()) {
      for (const memory of documents.values()) memory.owner = undefined;
    }
    sheets.clear();
  }
  const researchDrafts = new Map<string, ResearchDrafts>();
  // Session composers are generation-bound. Unbound drafts can follow the same identity across reconnects.
  const teamCommands: ShellAccess["teamCommands"] = new Map();
  const chatComposers = new Map<string, ChatComposerState>();
  const composerSettlements = new Map<string, Signal<number>>();
  const chatSendFiles = new Map<string, DraftFile[]>();
  const pendingDrafts = new Set<ChatSendLease>();
  const sendsRevision = signal(0);
  const sends = createChatSends(generation, () => connection().state === "connected", () => sendsRevision.update((n) => n + 1));
  const tasks = new Map<string, TaskMemory>();
  const taskAlerts = signal<{ project: string; tree: string; session: string; phase: string }[]>([]);
  const projectMountEpoch = signal(0);
  const visibleTaskAlerts = () => taskAlerts().filter(item => tasks.get(item.project)?.target(item.session) === item.tree);
  function openTaskAlert(session: string) {
    const item = visibleTaskAlerts().find(row => row.session === session);
    if (!item) return;
    if (settingsOpen()) closeAlerts();
    navigateFromSettings(() => {
      if (!visibleTaskAlerts().includes(item)) return;
      const { project, tree } = item;
      if (selectModule("aleph:projects", { project_id: project, worktree_id: tree, session_key: session })) {
        taskAlerts.update(rows => rows.filter(row => row !== item));
      }
    });
  }
  // The connection subject is opaque. Resolve the Core user once per task connection.
  let taskUser: string | Promise<string | undefined> | undefined;
  function currentTaskUser() {
    const owner = generation();
    return taskUser ??= rpc("users.me", {}).then(result => {
      const value = (result as { user: { user_id: string } | null })?.user?.user_id;
      const id = typeof value === "string" && value.trim() ? value : undefined;
      if (owner === generation()) taskUser = id;
      return id;
    }).catch(() => {
      if (owner === generation()) taskUser = undefined;
      return undefined;
    });
  }
  function checkTaskAccess(change?: ProjectChange) {
    if (!tasks.size) return;
    const owner = generation();
    void revalidateTaskAccess(tasks, () => rpc("projects.list", {}), change, currentTaskUser()).catch(() => {
      if (owner === generation()) notice.set({ key: "chat.panel.directory_could_not_load_projects_retry", args: undefined });
    });
  }
  function isolatedTaskSession(session: string | null) {
    if (session) for (const memory of tasks.values()) {
      if (memory.drafts.has(session)) return memory.isolated();
    }
    return false;
  }
  function taskMemory(project: string) {
    void currentTaskUser();
    let memory = tasks.get(project);
    if (!memory) {
      memory = new TaskMemory(session => {
        const key = composerKey(sends.composerId(session));
        chatComposers.delete(key); composerSettlements.delete(key); chatSendFiles.delete(key);
      }, (session, text) => {
        const key = composerKey(sends.composerId(session));
        const current = chatComposers.get(key);
        if (current?.text === text) chatComposers.set(key, { ...current, text: "", revision: (current.revision ?? 0) + 1 });
      });
      tasks.set(project, memory);
    }
    return memory;
  }
  const reembed = createReembedJob();
  const clearContinuity = () => {
    reembed.clear();
    intents.clear();
    delegations = { pendingIds: [], asOf: null };
    approvalSession.set(null);
    observationPositions.clear();
    researchDrafts.clear();
    teamCommands.clear();
    trades.clear();
    clearSheets();
    chatComposers.clear();
    composerSettlements.clear();
    chatSendFiles.clear();
    pendingDrafts.clear();
    tasks.clear();
    workspaceEditor = createWorkspaceEditor();
    embeddingRecovery = createEmbeddingRecovery();
    generationRecovery = { current: null };
    memoryBatchScopes = createMemoryBatchScopes();
    identity = null;
  };
  // The snapshot and storage key the current view was made from.
  let snapshot: unknown = null;
  let storageKey: string | null = null;
  const layoutSave = signal<LayoutSave>("idle");
  type LayoutDraft = { stored: string; pending: Promise<boolean>; state: "saving" | "failed" };
  const layoutDrafts = new Map<string, LayoutDraft>();
  let applyingLayout = false;

  function saveLayout(key: string, stored: string, feedback = false) {
    if (layoutSave() === "unread" || applyingLayout) return;
    const durable = connection().durable_layout_storage;
    if (feedback || layoutDrafts.has(key)) layoutSave.set("saving");
    const previous = layoutDrafts.get(key)?.pending ?? Promise.resolve(true);
    const pending = previous.then(async () => {
      if (durable) await host.call("aleph.layout.write", { key, value: stored });
      else await Storage.setItem(key, stored);
    }).then(() => true, () => false);
    const draft: LayoutDraft = { stored, pending, state: "saving" };
    layoutDrafts.set(key, draft);
    void pending.then((saved) => {
      if (layoutDrafts.get(key) !== draft) return;
      if (saved) layoutDrafts.delete(key);
      else draft.state = "failed";
      if (storageKey === key && (!saved || layoutSave() === "saving")) {
        layoutSave.set(saved ? "saved" : "failed");
      }
    });
  }

  function retryLayout() {
    const current = view();
    if (layoutSave() === "unread") {
      void load(generation());
    } else if (storageKey && current && layoutSave() === "failed") {
      saveLayout(storageKey, current.stored, true);
    }
  }
  const webRoute = signal<PanelRoute | null>(null);
  const dashboardMountEpoch = signal(0);
  const readInitialWebRoute = () => platform.os === "web" && host.available()
    ? host.call("aleph.initialRoute", null).then(readWebRoute, () => null)
    : null;
  let initialRoute = readInitialWebRoute();

  function applyWebRoute(value: unknown): boolean {
    if (platform.os !== "web") return false;
    bandAlerts = null;
    const cleared = value == null || (value as { section?: unknown }).section === null;
    const route = cleared ? null : readWebRoute(value) ?? { section: "overview" };
    if (route && "settings" in route) {
      initialRoute = null;
      phoneOverlay.set(null);
      settingsSection.set(route.settings);
      return false;
    }
    settingsSection.set(null);
    if (!view()) {
      initialRoute = Promise.resolve(route);
      return false;
    }
    if (route && "overlay" in route) {
      phoneOverlay.set(route.overlay);
      return false;
    }
    phoneOverlay.set(null);
    if (!route) {
      webRoute.set(null);
      return false;
    }
    const community = "community" in route ? PanelModel.communityKey(route.community) : undefined;
    if ("community" in route && !view()?.tabs.some((tab) => tab.key === community && tab.renderer === "dom" && tab.status === "enabled")) {
      notice.set({ key: "shell.panel.the_community_module_is_unavailable", args: undefined });
      return false;
    }
    const target = "section" in route ? OVERVIEW
      : "community" in route ? community ?? OVERVIEW
      : "canvas" in route ? "aleph:chat"
      : route.module;
    const navigated = access.navigate(target, "section" in route ? route : undefined, true);
    if (navigated) webRoute.set(route);
    return navigated;
  }

  const workspacePending = signal(false);
  const selectionViews = ["catalog", "sheet", "document", "trade", "research"] as const;
  const grantGenerations = { catalog: signal(0), sheet: signal(0), document: signal(0), trade: signal(0), research: signal(0) };
  const granted = (panel: PanelView | null, view: SelectionView) => !!panel?.workspace.some(row =>
    row.id === view && row.status === "enabled" && (view !== "catalog" || row.permissions?.includes("workbench.create")));
  function revokedFiles(file: DraftFile, recoveryOwner: string): ExpiredResearch[] {
    return selectionView(file) === "research"
      ? [{ id: file.id, recoveryOwner, expiredResearch: props.i18n.t("workbench.panel.selection_unavailable") }] : [];
  }
  function revokedFeedback(request: FeedbackRequest & { textOwner: string }): FailedFeedback {
    const { text, textOwner } = request;
    return { text, textOwner, files: request.files.flatMap(file => revokedFiles(file, textOwner)) };
  }
  function recoverableFeedback(request: FeedbackRequest, revoked: boolean): FailedFeedback | null {
    if (!request.textOwner) return null;
    const owned = { ...request, textOwner: request.textOwner };
    if (revoked) return revokedFeedback(owned);
    // Editing the recovered text must not release the selection from its original owner.
    return { ...owned, files: owned.files.map(file => ({ ...file, recoveryOwner: owned.textOwner })) };
  }
  function invalidateFeedbackGrant(view: SelectionView) {
    const revoked = (file: DraftFile) => selectionView(file) === view;
    for (const [key, state] of chatComposers) {
      // Only recovered research requires explicit removal before a text-only retry.
      const files = (state.files as DraftFile[]).flatMap<DraftFile>(file =>
        "selection" in file && file.recoveryOwner && revoked(file) ? revokedFiles(file, file.recoveryOwner) : [file]);
      if (files.length === state.files.length && files.every((file, index) => file === state.files[index]) &&
          !state.failedFeedback?.some(item => item.files.some(revoked))) continue;
      const failedFeedback = state.failedFeedback?.map(item =>
        "params" in item && item.files.some(revoked) ? revokedFeedback(item) : item);
      chatComposers.set(key, { ...state, files, failedFeedback });
      composerSettlements.get(key)?.update(value => value + 1);
    }
    grantGenerations[view].update(value => value + 1);
  }
  function publishSnapshot(next: PanelView) {
    batch(() => {
      const previous = view();
      for (const source of selectionViews) {
        if (previous?.projectGeneration !== next.projectGeneration ||
            (granted(previous, source) !== granted(next, source) && (source !== "catalog" || granted(previous, source)))) {
          invalidateFeedbackGrant(source);
        }
      }
      view.set(next);
    });
  }
  effect(() => {
    const current = view();
    if (!current || workspacePending()) return;
    if (!current.prDelegationAvailable) delegations.asOf = null;
    for (const documents of sheets.values()) {
      for (const [id, memory] of documents) {
        const view = memory.workspace?.view ?? memory.view;
        if (!view) continue;
        const grant = current.workspace.find(row => row.id === view && row.status === "enabled");
        if (grant && (!memory.design || grant.permissions?.includes("workbench.create"))) continue;
        memory.owner = undefined;
        documents.delete(id);
      }
    }
  });
  let snapshotRequest = 0;
  let projectGeneration = 0;
  let snapshotRevision = 0;
  function snapshotGuard(owner: number) {
    const request = snapshotRequest, projectAtStart = projectGeneration, revisionAtStart = snapshotRevision;
    const grants = selectionViews.map(source => ({ source, generation: untracked(grantGenerations[source]) }));
    return (next: unknown, ownerActive = true) => {
      if (owner !== generation()) return false;
      if (ownerActive && request === snapshotRequest) return true;
      // A superseded read or disposed DOM tab may revoke only its original grant.
      // Validate against the revision at dispatch, even if a newer grant arrived first.
      const current = grants.filter(item => grantGenerations[item.source]() === item.generation && granted(view(), item.source));
      if (next != null && projectGeneration === projectAtStart && current.length) {
        const observed = projectPanelView(next, null, connection(), projectAtStart, revisionAtStart);
        if (!observed.projectionError && observed.projectGeneration === projectAtStart) {
          for (const { source } of current) if (!granted(observed, source)) invalidateFeedbackGrant(source);
        }
      }
      return false;
    };
  }
  function project(next: unknown, stored: string | null): PanelView {
    const made = projectPanelView(next, stored, connection(), projectGeneration, snapshotRevision);
    if (!made.projectionError && next != null) {
      projectGeneration = made.projectGeneration;
      snapshotRevision = made.revision;
    }
    return made;
  }
  const load = async (loading: number, room?: ProjectRoom) => {
    ++snapshotRequest;
    const canPublish = snapshotGuard(loading);
    workspacePending.set(true);
    let next: unknown = null;
    let failure: MessageRef | null = null;
    try {
      next = await rpc("panel.capabilities.snapshot", {});
    } catch (error) {
      failure = { key: "shell.panel.capabilities_unavailable_reason", args: { reason: String((error as Error).message) } };
    }
    const current = () => canPublish(next) && (!room || room.current());
    if (!current()) return;
    const state = connection();
    const key = PanelModel.layoutKey(state.endpoint, state.subject);
    const readStorage = storageKey !== key || !view() || layoutSave() === "unread";
    let disk: string | null = null;
    let storageReadFailed = false;
    const pendingDraft = readStorage ? layoutDrafts.get(key) : undefined;
    if (readStorage && !pendingDraft) {
      try {
        const value = state.durable_layout_storage
          ? await host.call("aleph.layout.read", { key })
          : await Storage.getItem(key);
        if (value != null && typeof value !== "string") throw new Error("Invalid stored layout");
        disk = value ?? null;
      } catch {
        storageReadFailed = true;
      }
    }
    if (!current()) return;
    const route = identity && initialRoute ? await initialRoute : null;
    if (!current()) return;
    if (identity) initialRoute = null;
    // A layout edit may have happened during the snapshot or route read.
    const draft = layoutDrafts.get(key);
    const stored = draft?.stored ?? pendingDraft?.stored ?? (!readStorage && storageKey === key ? view()?.stored : null) ?? disk;
    const made = project(next, stored);
    snapshot = next;
    storageKey = key;
    if (readStorage) layoutSave.set(draft?.state ?? (storageReadFailed ? "unread" : "idle"));
    applyingLayout = true;
    try {
      batch(() => {
        publishSnapshot(made);
        workspacePending.set(false);
        notice.set(failure ?? (made.projectionError ? { key: "shell.panel.capabilities_rejected_reason", args: { reason: String(made.projectionError) } } : ""));
        const navigated = route !== null && next !== null && !made.projectionError && applyWebRoute(route);
        if (!navigated && (welcome() || (NATIVE_DESKTOP && stored == null)) && made.slots.some((slot) => slot.key === CHAT && slot.state === "live")) {
          access.navigate(CHAT);
        }
      });
    } finally {
      applyingLayout = false;
    }
    const projected = view();
    if (projected && projected.stored !== stored) saveLayout(key, projected.stored);
  };

  let offlineReader: OfflineReader | null = null;
  const offlineAnswer = linkedSignal<OfflineAnswer | null>(() => {
    lifecycle();
    webForeground();
    return null;
  });
  const applyConnection = (state: unknown) => {
    const next = readConnection(state) ?? { ...INITIAL, state: "unavailable" } as const;
    const previous = connection();
    const changed = connectionChanged(previous, next);
    batch(() => {
      if (changed || next.pairing) {
        const interrupted = previous.state === "connected" && !previous.pairing && next.transportInterrupted && !next.pairing &&
          previous.endpoint === next.endpoint && previous.subject === next.subject && view()?.layout.active === CHAT;
        offlineAnswer.set(interrupted ? offlineReader?.() ?? null : null);
      }
      if (changed) {
        if (identity) reembed.interrupt();
        const sameTarget = identity !== null
          && (!next.endpoint || next.endpoint === identity.endpoint)
          && (next.state === "connected" ? next.subject === identity.subject && next.endpoint === identity.endpoint : !next.subject || next.subject === identity.subject);
        if (sameTarget) {
          // Settle interrupted first sends before changing the generation. Only
          // unbound drafts can lack a session row from which to recover them.
          if (sends.chatSendPending(sends.composerId(null))) sends.newChatDraft();
          for (const lease of pendingDrafts) lease.finish("unknown");
          const current = sends.composerId(null);
          const drafts: ReturnType<typeof sends.composerId>[] = sends.chatDrafts().map(({ draft }) => ({ generation: current.generation, target: { draft } }));
          const retained = new Map<string, ChatComposerState>();
          for (const memory of tasks.values()) {
            for (const key of memory.drafts.keys()) drafts.push(sends.composerId(key));
          }
          for (const id of [...drafts, current]) {
            const state = chatComposers.get(composerKey(id));
            if (state && !state.transferred) retained.set(composerKey({ ...id, generation: current.generation + 1 }), {
              ...state, ...(state.textOwner ? { text: "", textOwner: undefined } : {}), failedFeedback: undefined,
            });
          }
          chatComposers.clear();
          for (const [key, state] of retained) chatComposers.set(key, state);
          composerSettlements.clear();
          chatSendFiles.clear();
        }
        if (!sameTarget) clearContinuity();
        if (next.state === "connected") {
          identity = next.subject && next.endpoint ? { endpoint: next.endpoint, subject: next.subject } : null;
          if (sameTarget) initialRoute ??= readInitialWebRoute();
        }
        taskUser = undefined;
        generation.update((value) => value + 1);
        sends.reconnect(sameTarget);
        runningSequence = null;
        runningSessions.set(null);
        runningNeedsRead.set(true);
        layoutSave.set("idle");
        alertModel = new AlertModel();
        alerts.set([]); taskAlerts.set([]);
        traceWarnings.set([]);
        bandAlerts = null;
        phoneOverlay.set(null);
        snapshot = null;
        projectGeneration = 0;
        snapshotRevision = 0;
        storageKey = null;
        webRoute.set(null);
        view.set(null);
        notice.set("");
        const section = settingsSection();
        const availableOffline = section === "all" || section === "appearance" || section === "shortcuts"
          || section === "network" || section === "workspaces";
        if (!sameTarget || !availableOffline) settingsSection.set(null);
      }
      connection.set(next);
      if (changed) general.connect(settingsSdk());
    });
    for (const listener of [...listeners]) listener(next);
    if (changed && next.state === "connected") {
      const sdk = settingsSdk();
      if (sdk && reembed.job()) void reembed.reconcile(sdk);
      checkTaskAccess();
      void load(generation());
    }
  };

  const settingsSdk = () => connection().state === "connected" ? createSdk("shell:settings", generation(), access) : null;

  const edit = (change: (stored: string) => string | null | undefined) => {
    const current = view();
    if (!current || !storageKey || layoutSave() === "unread") return;
    const stored = change(current.stored);
    if (!stored) return;
    if (stored === current.stored) return;
    const next = project(snapshot, stored);
    view.set(next);
    saveLayout(storageKey, next.stored, true);
  };

  function navigateWeb(route: WebRoute | { section: null }, replace = false) {
    const generationAtNavigation = generation();
    void host.call("aleph.navigate", replace ? { ...route, replace: true } : route).then((response) => {
      if (generationAtNavigation !== generation()) return;
      const error = (response as { error?: { message?: string } } | null)?.error;
      if (error) notice.set(error.message ?? { key: "shell.panel.web_navigation_failed", args: undefined });
      else applyWebRoute(route);
    }, (error) => {
      if (generationAtNavigation === generation()) notice.set({ key: "shell.panel.web_navigation_failed_reason", args: { reason: String((error as Error).message) } });
    });
  }

  const access: ShellAccess = {
    registerOfflineReader(read) {
      offlineReader = read;
      return () => { if (offlineReader === read) offlineReader = null; };
    },
    quitClient: async () => {
      if ([...chatComposers.values()].some(c => !c.transferred && (c.text.trim() || c.files.length)) || layoutDrafts.size) {
        throw new MessageError(i18n.t, { key: "shell.panel.save_or_clear_drafts_before_disconnecting", args: undefined });
      }
      await disconnect(true);
    },
    teamCommands,
    runAppearanceCommand: (input) => appearance.run(input),
    rpc,
    workspaceGeneration: () => view()?.projectGeneration ?? 0,
    catalogGrantGeneration: grantGenerations.catalog,
    sheetGrantGeneration: grantGenerations.sheet,
    sourceGrantGeneration: source => grantGenerations[source](),
    workspaceViews: () => workspacePending() ? [] : view()?.workspace ?? [],
    generation: () => generation(),
    hasBoundChatCommands: () => !!prefs()?.stored.includes('"aleph:chat/rpc:'),
    chatForeground: () => lifecycle() === "active" && webForeground() && !settingsOpen() && !phoneOverlay(),
    connection: () => connection(),
    navigate(key, intent, fromWebRoute) {
      const current = view();
      if (!current || !storageKey || connection().state !== "connected") return false;
      const stored = PanelModel.select(current.stored, key);
      if (!stored) return false;
      const next = project(snapshot, stored);
      if (next.layout.active !== key) return false;
      if (intent && !next.slots.some((slot) => slot.key === key && slot.state === "live")) return false;
      const route = webRoute();
      const openSessionDirectory = key === OVERVIEW && intent?.section === "sessions" && !fromWebRoute;
      const sessionDirectoryRoute = { section: "sessions" } as const;
      const web = platform.os === "web" && host.available();
      const openedFromSessionDirectory = web && route && "section" in route && route.section === "sessions"
        && current.layout.active === OVERVIEW && key === CHAT
        && (typeof intent?.session_key === "string" || typeof intent?.team_id === "string");
      if (intent) {
        // A wide agent link keeps the chat target and adds an ephemeral session filter.
        if (key === CHAT && typeof intent.filter_agent_id === "string") {
          intents.set(CHAT, { ...intents.get(CHAT), ...intent });
        } else if (key === OVERVIEW && current.layout.active === OVERVIEW) {
          // A section intent is consumable only when Overview is actually visible.
          if (openSessionDirectory || settingsOpen() || !mounted().some((item) => item.slot.key === OVERVIEW)) {
            intents.set(key, intent);
          }
        } else intents.set(key, intent);
        if (key === CHAT && typeof intent.session_key === "string") approvalSession.set(intent.session_key);
      }
      batch(() => {
        if (key === "aleph:projects" && current.layout.active === key && intent?.worktree_id) {
          projectMountEpoch.update(epoch => epoch + 1);
        }
        if (openSessionDirectory) {
          if (web) webRoute.set(sessionDirectoryRoute);
          if (current.layout.active === OVERVIEW) dashboardMountEpoch.update((epoch) => epoch + 1);
        }
        view.set(next);
      });
      if (next.stored !== current.stored) saveLayout(storageKey, next.stored);
      if (openSessionDirectory && web) navigateWeb(sessionDirectoryRoute);
      if (openedFromSessionDirectory) navigateWeb({ module: CHAT });
      return true;
    },
    navigateSection(section, from) {
      if (platform.os !== "web" || !host.available()) {
        // Queue and deliver the section before closing Settings unmounts the Overview.
        if (section === null || from === OVERVIEW) access.navigate(OVERVIEW);
        else access.navigate(OVERVIEW, { section });
        settingsSection.set(null);
        return;
      }
      navigateWeb({ section });
    },
    intent(key) {
      if (connection().state !== "connected") return null;
      const intent = intents.get(key) ?? null;
      // Landing intents are consumed once. Chat retains its session target.
      if (key === OVERVIEW || key === "aleph:projects") intents.delete(key);
      else if (key === CHAT && intent && "filter_agent_id" in intent) {
        // The agent filter is ephemeral; the conversation target stays for the next read.
        const retained = { ...intent };
        delete retained.filter_agent_id;
        if (Object.keys(retained).length === 0) intents.delete(CHAT);
        else intents.set(CHAT, retained);
      }
      return intent;
    },
    rememberChat(sessionKey) {
      if (connection().state !== "connected") return false;
      approvalSession.set(sessionKey);
      if (sessionKey === null) intents.delete("aleph:chat");
      else if (intents.get("aleph:chat")?.session_key !== sessionKey) {
        intents.set("aleph:chat", { session_key: sessionKey });
      }
      if (observationPositions.get("aleph:chat")?.target !== sessionKey) observationPositions.delete("aleph:chat");
      return true;
    },
    dropSheets(sessionKey) {
      for (const memory of sheets.get(sessionKey)?.values() ?? []) memory.owner = undefined;
      sheets.delete(sessionKey);
      trades.delete(sessionKey);
    },
    tradeMemory(sessionKey, instance) {
      const state = connection();
      if (state.state !== "connected" || !state.subject || !state.workspace_v1 || !instance) return null;
      let memory = trades.get(sessionKey);
      if (!memory || memory.instance !== instance) {
        memory = { instance, records: new Map() };
        trades.set(sessionKey, memory);
      }
      return memory;
    },
    sheetMemory(sessionKey, id) {
      const state = connection();
      if (state.state !== "connected" || !state.subject || !state.workspace_v1) return null;
      let documents = sheets.get(sessionKey);
      if (!documents) { documents = new Map(); sheets.set(sessionKey, documents); }
      let memory = documents.get(id);
      if (!memory) { memory = { staged: [] }; documents.set(id, memory); }
      return memory;
    },
    researchDrafts(sessionKey) {
      if (connection().state !== "connected") return null;
      let drafts = researchDrafts.get(sessionKey);
      if (!drafts) {
        drafts = { fields: new Map() };
        researchDrafts.set(sessionKey, drafts);
      }
      return drafts;
    },
    chatComposer(sessionKey) {
      if (connection().state !== "connected" || isolatedTaskSession(sessionKey)) return null;
      const key = composerKey(sends.composerId(sessionKey));
      let settlement = composerSettlements.get(key);
      if (!settlement) { settlement = signal(0); composerSettlements.set(key, settlement); }
      settlement();
      return chatComposers.get(key) ?? null;
    },
    rememberChatComposer(sessionKey, state) {
      if (connection().state !== "connected" || isolatedTaskSession(sessionKey)) return;
      const key = composerKey(sends.composerId(sessionKey));
      if (state) {
        const previous = chatComposers.get(key);
        const submitting = chatSendFiles.get(key);
        const files = submitting ? state.files.filter((file) => !submitting.some((entry) => entry.id === (file as { id: number }).id)) : state.files;
        const revision = (previous?.revision ?? 0) + (previous?.text === state.text ? 0 : 1);
        // Keep ordinary text recovery independent of edits to attachments.
        const changed = previous?.files.length !== files.length || files.some(file => !previous.files.includes(file));
        const attachmentRevision = (previous?.attachmentRevision ?? 0) + (changed ? 1 : 0);
        chatComposers.set(key, { ...state, files, revision, attachmentRevision, failedFeedback: previous?.failedFeedback });
      } else chatComposers.delete(key);
    },
    observationPosition(module) {
      return identity ? observationPositions.get(module) ?? null : null;
    },
    rememberObservation(module, position) {
      if (!identity || connection().state !== "connected") return;
      if (position) observationPositions.set(module, position);
      else observationPositions.delete(module);
    },
    restoreFeedbackDraft(sessionKey, request) {
      const id = sends.composerId(sessionKey);
      const key = composerKey(id);
      const current = chatComposers.get(key);
      if (connection().state !== "connected" || sends.chatSendPending(id) || sends.chatSendUnknown(id) ||
          !current?.failedFeedback?.includes(request) || current.text || current.files.length) return;
      chatComposers.set(key, {
        ...current, text: request.text, textOwner: request.textOwner, files: request.files, revision: (current.revision ?? 0) + 1,
        failedFeedback: current.failedFeedback.filter(item => item !== request),
      });
      composerSettlements.get(key)?.update(value => value + 1);
    },
    chatAttachmentReservations(sessionKey) {
      if (isolatedTaskSession(sessionKey)) return [];
      const key = composerKey(sends.composerId(sessionKey));
      composerSettlements.get(key)?.();
      return chatSendFiles.get(key) ?? [];
    },
    acquireChatSend(sessionKey, submitted) {
      if (isolatedTaskSession(sessionKey)) return null;
      const id = sends.composerId(sessionKey);
      const lookup = submitted.attempt && !submitted.feedback ? sends.feedbackRequest(id) : undefined;
      const finishSend = this.beginChatSend(id, submitted.attempt, submitted.feedback);
      if (!finishSend) return null;
      const sendGeneration = id.generation;
      const feedback = submitted.feedback || lookup;
      const source = feedback && selectionView(feedback.files[0]);
      const grantGeneration = source ? grantGenerations[source] : null;
      const grant = grantGeneration && untracked(grantGeneration);
      const key = composerKey(id);
      const isLive = () => generation() === sendGeneration && connection().state === "connected";
      const composer = chatComposers.get(key) ?? { text: submitted.text, files: [...submitted.files], revision: 0 };
      const ids = new Set(submitted.files.map((file) => file.id));
      const revision = composer.revision ?? 0;
      // Selection preflight is cancellable. The composer owns the selection until dispatch.
      if (!submitted.feedback) {
        chatSendFiles.set(key, submitted.files);
        chatComposers.set(key, { ...composer, files: composer.files.filter((file) => !ids.has((file as { id: number }).id)) });
      }
      let clearRevision: number | null = null;
      let clearedTextOwner: string | undefined;
      let clearedAttachmentRevision: number | undefined;
      let done = false;
      const lease: ChatSendLease = {
        clearSubmittedText() {
          if (done || !isLive()) return;
          const current = chatComposers.get(key);
          if (current && (current.revision ?? 0) === revision && current.text === submitted.text) {
            clearRevision = revision + 1;
            clearedTextOwner = current.textOwner;
            // The composer has handed off submitted files. Only subsequent edits block auto-restore.
            clearedAttachmentRevision = current.attachmentRevision;
            if (submitted.feedback) {
              sends.dispatchFeedback(id);
              const recoveryOwner = submitted.feedback.textOwner;
              chatSendFiles.set(key, submitted.files.map(file => "selection" in file && recoveryOwner
                ? { ...file, recoveryOwner } : file));
            }
            chatComposers.set(key, { ...current, text: "", textOwner: undefined, revision: clearRevision,
              files: submitted.feedback ? [] : current.files });
          }
        },
        finish(outcome, acknowledgedKey, refusal) {
          if (done) return;
          done = true;
          pendingDrafts.delete(lease);
          if (!isLive()) return;
          chatSendFiles.delete(key);
          const current = chatComposers.get(key);
          if (current && outcome === "accepted" && sessionKey === null && acknowledgedKey) {
            const target = composerKey(sends.composerId(acknowledgedKey));
            const previous = chatComposers.get(target);
            const sourceText = current.text;
            const targetText = previous?.text ?? "";
            const useSource = !!sourceText.trim();
            const selectedCommand = useSource ? current.selectedCommand : previous?.selectedCommand;
            const text = !useSource ? targetText : !targetText.trim() || sourceText === targetText
              ? sourceText : `${sourceText}\n${targetText}`;
            const files = [...current.files, ...(previous?.files ?? []).filter((file) =>
              !current.files.some((item) => (item as { id: number }).id === (file as { id: number }).id))];
            const transferFiles = (picked: unknown[]) => {
              if (!isLive()) return;
              const latest = chatComposers.get(target);
              if (!latest) return;
              const added = picked.filter((file) => !latest.files.some((item) =>
                (item as { id: number }).id === (file as { id: number }).id));
              if (!added.length) return;
              chatComposers.set(target, { ...latest, files: [...latest.files, ...added] });
              composerSettlements.get(target)?.update((value) => value + 1);
            };
            batch(() => {
              chatComposers.set(target, { text, selectedCommand, files, revision: (previous?.revision ?? 0) + 1 });
              chatComposers.set(key, { text: "", files: [], transferred: true, transferFiles });
              composerSettlements.get(key)?.update((value) => value + 1);
              composerSettlements.get(target)?.update((value) => value + 1);
            });
          }
          // A missing receipt is inconclusive. Only a replayed selection denial settles the original send.
          const denied = lookup && selectionDenied(refusal) ? lookup : undefined;
          const failed = denied ?? (clearRevision !== null && outcome === "refused" ? submitted.feedback : undefined);
          if (current && failed) {
            const revoked = !grantGeneration || grant !== untracked(grantGeneration);
            // A revoked selection must never enter the recovery queue, even after a regrant.
            const draft = recoverableFeedback(failed, revoked);
            if (draft && current.revision === clearRevision && current.attachmentRevision === clearedAttachmentRevision &&
                !current.text && !current.files.length && submitted.canRestoreFeedback?.(revoked)) {
              chatComposers.set(key, {
                ...current, text: draft.text, textOwner: draft.textOwner, files: draft.files,
                binding: submitted.binding, revision: current.revision + 1,
              });
            } else if (draft) {
              chatComposers.set(key, { ...current, failedFeedback: [draft, ...(current.failedFeedback ?? [])] });
            }
          } else if (!failed && !submitted.feedback && current && (outcome === "refused" || (sessionKey === null && outcome === "unknown"))) {
            const files = [...current.files, ...submitted.files.filter((file) => !current.files.some((item) => (item as { id: number }).id === file.id))];
            const restoreText = clearRevision !== null && current.revision === clearRevision;
            const restoreTarget = (restoreText && submitted.text.length > 0) || submitted.files.length > 0;
            chatComposers.set(key, {
              ...current, files,
              ...(restoreText ? { text: submitted.text, textOwner: clearedTextOwner, revision: (clearRevision ?? 0) + 1 } : {}),
              ...(restoreTarget && submitted.binding ? { binding: submitted.binding } : {}),
            });
          }
          if (sessionKey && outcome === "refused") {
            const restored = chatComposers.get(key);
            if (restored) for (const memory of tasks.values()) memory.drafts.get(sessionKey)?.set(restored.text);
          }
          composerSettlements.get(key)?.update((value) => value + 1);
          finishSend(outcome === "unknown", outcome === "refused" && !denied);
        },
      };
      if (sessionKey === null) pendingDrafts.add(lease);
      return lease;
    },
    composerId: sends.composerId,
    chatDrafts() {
      sendsRevision();
      const choices = sends.chatDrafts();
      if (choices.filter(item => item.status === "saved").length < 2) return choices;
      return choices.map(item => {
        if (item.status !== "saved") return item;
        const state = chatComposers.get(composerKey({ generation: generation(), target: { draft: item.draft } }));
        return { ...item, summary: state && draftSummary(state) };
      });
    },
    newChatDraft(restore, fresh) {
      const current = chatComposers.get(composerKey(sends.composerId(null)));
      const saveCurrent = (fresh || restore !== undefined) && !!(current?.text || current?.files.length || current?.firstTurn?.directory);
      return sends.newChatDraft(restore, saveCurrent);
    },
    beginChatSend: sends.beginChatSend,
    feedbackRequest(id) { sendsRevision(); return sends.feedbackRequest(id); },
    chatSendPending(id) { sendsRevision(); return sends.chatSendPending(id); },
    chatSendUnknown(id, attempt) { sendsRevision(); return sends.chatSendUnknown(id, attempt); },
    dismissChatSendUnknown: sends.dismissChatSendUnknown,
    onConnection(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    onEvent(listener) {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    registerCommand(spec) {
      moduleCommands.update((list) => [...list.filter((command) => command.id !== spec.id), spec]);
      seenModuleCommands.update((seen) =>
        new Map(seen).set(spec.id, { id: spec.id, label: spec.label, defaultKey: spec.defaultKey }),
      );
      return () => moduleCommands.update((list) => list.filter((command) => command !== spec));
    },
  };

  const applyEvent = (event: PanelEvent) => {
    if (identity && connection().state === "connected") {
      if (event?.topic === "connection.stale" || event?.topic === "connection.warning") {
        reembed.interrupt();
        runningNeedsRead.set(true);
        checkTaskAccess();
      } else if (event?.topic === "projects.changed") {
        checkTaskAccess(event.data as ProjectChange);
      } else if (event?.topic === "stream.running_set_changed") {
        const snapshot = event.data as { running?: unknown; seq?: unknown; registrations?: unknown } | null;
        if (typeof snapshot?.seq !== "number" || !applyRunningSessions(snapshot.running, snapshot.seq, snapshot.registrations)) return;
      } else if (event?.topic?.startsWith("memory.reembed.")) reembed.receive(event);
      else if (event?.topic === "stream.agent_trace") {
        const trace = event.data as { run_id?: unknown; event?: { kind?: unknown; outcome?: unknown } } | null;
        const run = trace?.run_id;
        if (typeof run === "string" && run && trace?.event?.kind === "session_completed" &&
            (trace.event.outcome === "failed" || trace.event.outcome === "hit_limit")) {
          traceWarnings.update((runs) => runs.includes(run) ? runs : [...runs.slice(-29), run]);
        }
      }
    }
    if (event?.topic?.startsWith("alerts.") && connection().state === "connected" &&
        alertModel.receive(event.topic, event.data ?? null)) publishAlerts();
    if (event?.topic === "capabilities.changed" && connection().state === "connected") {
      void load(generation());
    }
    if (connection().state === "connected" && (event.topic.startsWith("stream.run") || event.topic.startsWith("approval."))) {
      for (const [project, memory] of tasks) {
        const session = memory.receive(event);
        const tree = session && memory.target(session);
        if (!session || !tree) continue;
        if (["stream.run_complete", "stream.run_error", "approval.requested"].includes(event.topic)) {
          const phase = memory.runs.status([session]);
          if (phase && ["complete", "failed", "approval"].includes(phase)) {
            taskAlerts.update(rows => [{ project, tree, session, phase }, ...rows.filter(row => row.session !== session)].slice(0, 32));
          }
        } else if (["stream.run_accepted", "approval.resolved", "approval.expired"].includes(event.topic)) {
          taskAlerts.update(rows => rows.filter(row => row.session !== session));
        }
      }
    }
    for (const listener of [...eventListeners]) listener(event);
  };

  const appearance = appearanceController(NATIVE_DESKTOP, prefs, (next) => prefs.set(next),
    (value) => prefsSaveFailed.set(value), (message) => notice.set(message), generation);
  const keepPrefs = appearance.keep;
  const changeAppearance = appearance.change;
  const resetAppearance = () => changeAppearance();

  const themePicker = {
    scheme: () => prefs()?.appearance.scheme ?? "system" as const,
    t: i18n.t,
    select: (scheme: Prefs["appearance"]["scheme"]) => changeAppearance("scheme", scheme),
  };

  const changeDiffViewMode = (mode: Prefs["diffViewMode"]) => {
    const current = prefs();
    if (!current) return;
    const stored = PanelModel.setDiffViewMode(current.stored, mode);
    if (stored) keepPrefs(stored);
  };

  const changeWorkspaceWidth = (width: number | null) => {
    const current = prefs();
    if (!current || current.workspaceWidth === width) return;
    keepPrefs(PanelModel.setWorkspaceWidth(current.stored, width));
  };
  const changeTypingSpeed = (speed: number) => {
    const current = prefs();
    if (current && current.typingSpeed !== speed) {
      const stored = PanelModel.setTypingSpeed(current.stored, speed);
      if (stored) keepPrefs(stored);
    }
    typingSpeedDraft.set(null);
  };

  let settingsGuard: SettingsNavigationGuard | undefined;
  const guardSettingsNavigation = (guard: SettingsNavigationGuard) => {
    settingsGuard = guard;
    return () => { if (settingsGuard === guard) settingsGuard = undefined; };
  };
  const navigateFromSettings = (action: () => void) => settingsGuard ? settingsGuard(action) : action();

  let latestHostRoute: unknown;
  function receiveWebRoute(value: unknown) {
    latestHostRoute = value;
    const section = settingsSection();
    const route = readWebRoute(value);
    if (settingsGuard && section && (!route || !("settings" in route) || route.settings !== section)) {
      settingsGuard(() => applyWebRoute(latestHostRoute), () => {
        const latest = readWebRoute(latestHostRoute);
        if (!latest || !("settings" in latest) || latest.settings !== section) navigateWeb({ settings: section });
      });
    } else applyWebRoute(value);
  }

  const routedOverlayOpen = () => phoneOverlay() !== null && bandAlerts !== "local";

  function selectModule(key: string, intent?: Intent) {
    const replaceRoute = settingsOpen() || routedOverlayOpen();
    const web = platform.os === "web" && host.available();
    if (!access.navigate(key, intent)) return false;
    settingsSection.set(null);
    if (web) {
      webRoute.set(null);
      navigateWeb({ section: null }, replaceRoute);
    }
    bandAlerts = null;
    phoneOverlay.set(null);
    return true;
  }

  const openModule = (key: string) => navigateFromSettings(() => {
    if (key === OVERVIEW) {
      const replaceRoute = settingsOpen() || routedOverlayOpen();
      const web = platform.os === "web" && host.available();
      const home = { section: "overview" } as const;
      const reopening = view()?.layout.active === OVERVIEW;
      batch(() => {
        if (!access.navigate(OVERVIEW, home)) return;
        if (web) {
          webRoute.set(home);
          navigateWeb(home, replaceRoute);
        } else if (reopening && !settingsOpen()) {
          dashboardMountEpoch.update((epoch) => epoch + 1);
        }
        settingsSection.set(null);
        bandAlerts = null;
        phoneOverlay.set(null);
      });
      return;
    }
    selectModule(key);
  });

  function setSettingsOpen(open: boolean) {
    if (open === settingsOpen()) return;
    navigateFromSettings(() => {
      const replace = routedOverlayOpen() || !open;
      bandAlerts = null;
      phoneOverlay.set(null);
      const section = "all";
      settingsSection.set(open ? section : null);
      if (platform.os === "web" && host.available()) {
        navigateWeb(open ? { settings: section } : { section: null }, replace);
      }
    });
  }

  function selectSettingsSection(section: SettingsSection) {
    if (section === settingsSection()) return;
    navigateFromSettings(() => {
      settingsSection.set(section);
      if (platform.os === "web" && host.available()) navigateWeb({ settings: section });
    });
  }

  function toggleSettings() {
    setSettingsOpen(!settingsOpen());
  }

  function showPhoneOverlay(overlay: PhoneOverlay | null, replace = overlay === null) {
    if (bandAlerts === "local" && overlay === null) {
      closeAlerts();
      return;
    }
    if (bandAlerts !== "local" && phoneOverlay() === overlay) return;
    bandAlerts = null;
    const moreOverSettings = settingsOpen() && (overlay ?? phoneOverlay()) === "more";
    phoneOverlay.set(overlay);
    if (!moreOverSettings && platform.os === "web" && host.available()) {
      const currentRoute = webRoute();
      const underlying: WebRoute | { section: null } = currentRoute && "section" in currentRoute && view()?.layout.active === OVERVIEW
        ? currentRoute : { section: null };
      navigateWeb(overlay ? { overlay } : underlying, replace);
    }
  }

  let bandAlertsTrigger: ViewRef | undefined;
  function openBandAlerts() {
    const overlay = phoneOverlay();
    if (overlay === "alerts") return;
    // On web, More opened above Settings has no route of its own.
    if (overlay !== null && !(platform.os === "web" && overlay === "more" && settingsOpen())) {
      showPhoneOverlay("alerts");
      bandAlerts = "routed";
      return;
    }
    bandAlerts = "local";
    phoneOverlay.set("alerts");
  }

  function closeAlerts() {
    const returnToBand = bandAlerts !== null;
    if (bandAlerts === "local") {
      bandAlerts = null;
      phoneOverlay.set(null);
    } else {
      showPhoneOverlay(null);
    }
    if (!returnToBand) return;
    requestAnimationFrame(() => {
      if (phoneOverlay() === null && !touchLayout()) bandAlertsTrigger?.focus();
    });
  }

  function backFromAlerts() {
    if (bandAlerts === "local") closeAlerts();
    else showPhoneOverlay("more", true);
  }

  let moreTrigger: ViewRef | undefined;
  function closeMore() {
    showPhoneOverlay(null);
    requestAnimationFrame(() => {
      if (phoneOverlay() === null) moreTrigger?.focus();
    });
  }

  const changeBinding = (id: string, binding: Binding | null): BindingProblem | null => {
    const current = prefs();
    if (!current) return "invalid";
    if (binding && binding !== "cleared") {
      const problem = validateBinding(id, binding.key, keys());
      if (problem) return problem;
    }
    const stored = PanelModel.setBinding(current.stored, id, binding);
    if (!stored) return "invalid";
    keepPrefs(stored);
    return null;
  };

  const focusFilter = () => {
    if (readerMode() || phoneOverlay() !== null) return;
    if (settingsOpen()) {
      mountedFilters.get("settings")?.();
      return;
    }
    if (!mountedFilters.get("module")?.()) mountedFilters.get("navigation")?.();
  };
  const reconnect = () => {
    if (host.available()) void host.call("aleph.connect", null);
  };
  const disconnect = async (propagate = false) => {
    const current = generation();
    try {
      const answer = await host.call("aleph.disconnect", null) as { error?: { message?: string } } | null;
      if (answer?.error) throw new Error(answer.error.message);
    } catch (error) {
      if (current === generation()) {
        notice.set(error instanceof Error && error.message
          ? { key: "shell.panel.could_not_disconnect_from_gateway_reason", args: { reason: String(error.message) } }
          : { key: "shell.panel.could_not_disconnect_from_gateway", args: undefined });
      }
      if (propagate === true) throw error;
    }
  };
  const commands = computed<CommandSpec[]>(() => [
    ...shellCommands(
      {
        focusFilter,
        settings: toggleSettings,
        toggleScheme: () => void changeAppearance("scheme", colorScheme() === "dark" ? "light" : "dark"),
        reconnect,
        openSlot: (index) => {
          const live = (view()?.slots ?? []).filter((slot) => slot.state === "live");
          const slot = live[index];
          if (slot) openModule(slot.key);
        },
      },
      platform.os === "web",
      i18n.t,
    ),
    ...menuCommands(i18n.t, view(), openModule),
    ...moduleCommands(),
  ]);
  // Keys resolve over the live commands and the module commands seen
  // earlier, once, so Settings and the bound keys agree on every conflict.
  const keyedCommands = computed<KeyedCommand[]>(() => {
    const live = commands();
    const liveIds = new Set(live.map((command) => command.id));
    const away = [...seenModuleCommands().values()].filter((command) => !liveIds.has(command.id));
    return [...live, ...away];
  });
  const keys = computed(() => {
    const current = prefs();
    return current ? resolveKeys(keyedCommands(), current.stored) : [];
  });
  const labelOf = (id: string) => keyedCommands().find((command) => command.id === id)?.label ?? id;
  const activeRecorder = signal<string | null>(null);
  // A recording session owns the app keymap, including its Save and Cancel controls.
  effect(() => {
    if (activeRecorder()) return;
    const bound = bindCommands(commands(), keys());
    keyFailures.set(bound.failures);
    return () => bound.unbind();
  });

  const applyInitialConnection = (state: unknown) => {
    // A real transition may arrive before the initial query returns.
    if (generation() === 0) applyConnection(state);
  };
  if (host.available()) {
    cleanup(host.on<unknown>("aleph.route.changed", receiveWebRoute));
    cleanup(host.on<unknown>("aleph.connection", applyConnection));
    cleanup(host.on<boolean>("aleph.chat.foreground", (active) => webForeground.set(active === true)));
    cleanup(host.on<PanelEvent>("aleph.event", applyEvent));
    if (props.initialConnection) applyInitialConnection(props.initialConnection);
    else void host.call("aleph.connection", null).then(
      applyInitialConnection,
      () => applyInitialConnection({ ...INITIAL, state: "unavailable" }),
    );
  } else {
    connection.set({ ...INITIAL, state: "unavailable" });
  }

  const tabOf = (key: string): PanelTab | undefined => view()?.tabs.find((tab) => tab.key === key);
  // The active slot, keyed by tab and generation: a switch or a new socket
  // unmounts the old module (its SDK disposes) before the next one mounts.
  const mounted = computed(() => {
    const current = view();
    const active = current?.layout.active;
    const slot = active ? current?.slots.find((candidate) => candidate.key === active) : undefined;
    if (!current || !slot) return [];
    const declaration = slot.renderer === "dom" ? `#${current.projectGeneration}#${current.revision}` : "";
    const epoch = generation();
    const dashboard = slot.key === OVERVIEW ? `#${dashboardMountEpoch()}` :
      slot.key === "aleph:projects" ? `#${projectMountEpoch()}` : "";
    return [{ slot, generation: epoch, key: `${slot.key}#${slot.renderer}#${epoch}${declaration}${dashboard}` }];
  });

  effect(() => {
    const selected = mounted()[0];
    if (selected?.slot.renderer !== "dom") return;

    // Match the published module's lifetime. An outstanding read cannot
    // update the next tab or connection after this owner is disposed.
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      const canPublish = snapshotGuard(selected.generation);
      try {
        const next = await rpc("panel.capabilities.snapshot", {});
        const current = view();
        if (!canPublish(next, !disposed && current?.layout.active === selected.slot.key) || !current) return;
        const made = project(next, current.stored);
        if (made.revision !== current.revision || made.projectGeneration !== current.projectGeneration || made.projectionError ||
            JSON.stringify(made.workspace) !== JSON.stringify(current.workspace)) {
          snapshot = next;
          publishSnapshot(made);
          if (made.projectionError) notice.set({ key: "shell.panel.capabilities_rejected_reason", args: { reason: String(made.projectionError) } });
        }
      } catch (error) {
        if (!canPublish(null) || disposed) return;
        const current = view();
        if (!current || current.layout.active !== selected.slot.key) return;
        snapshot = null;
        publishSnapshot(project(null, current.stored));
        notice.set({ key: "shell.panel.capabilities_unavailable_reason", args: { reason: String((error as Error).message) } });
      }
      if (!disposed) timer = setTimeout(() => void refresh(), 2_000);
    };
    timer = setTimeout(() => void refresh(), 2_000);
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  });

  const phoneApprovals = signal<{
    generation: number;
    approvals: ReturnType<typeof createExecutionApprovals>;
    sdk: PanelSdk;
  } | null>(null);
  const phoneApprovalCount = () => phoneApprovals()?.approvals.pendingCount() ?? 0;
  const alertCount = () => alerts().length + visibleTaskAlerts().length;
  const alertsAvailable = () => view()?.slots.some((slot) => slot.state === "live") === true && connection().state === "connected";
  const phoneApprovalsEnabled = computed(() =>
    (horizontalSizeClass() === "compact" || phoneOverlay() !== null) && alertsAvailable());
  effect(() => {
    if (!phoneApprovalsEnabled()) {
      phoneApprovals.set(null);
      return;
    }
    const activeGeneration = generation();
    const sdk = createSdk("shell:alerts", activeGeneration, access);
    phoneApprovals.set({ generation: activeGeneration, approvals: createExecutionApprovals(sdk, () =>
      view()?.layout.active === CHAT && horizontalSizeClass() === "compact" ? approvalSession() : undefined), sdk });
    return () => sdk.dispose();
  });

  // The Panel's shortcuts only hear keys while the keyboard focus is in the
  // Panel. On Desktop it is embedded in the shell's window, whose own root
  // has the focus at launch, so the Panel takes it once it is laid out in
  // that window (its first render comes earlier, when a `focus()` does
  // nothing). A focused field that goes away hands it back to the Panel's
  // root.
  let root: ViewRef | undefined;
  let focusTaken = false;
  const takeFocus = (bounds: { size: { width: number; height: number } }) => {
    if (focusTaken || !root || bounds.size.width === 0 || bounds.size.height === 0) return;
    focusTaken = true;
    root.focus();
  };

  // Nothing until preferences are read, so the first frame has the user's
  // colours and density.
  const dashboardSelected = () => !settingsOpen() && view()?.layout.active === OVERVIEW;
  const wideWorkbench = () => (DESKTOP_WORKBENCH || dashboardSelected())
    && horizontalSizeClass() !== "compact" && connection().state === "connected";
  const chatSelected = () => !settingsOpen() && view()?.layout.active === CHAT;
  const sidebarShown = () => !readerMode() && (touchLayout() || sidebarOpen());
  const showWorkbenchSidebar = () => sidebarShown() && wideWorkbench();
  const rail = () => DESKTOP_WORKBENCH && wideWorkbench() ? desktopRail(windowSize().width) : 0;
  const mainLeft = signal(0);
  const closingToComposer = () => platform.os === "macos" && chatSelected() && !readerMode() && !sidebarOpen();
  const edge = DESKTOP_WORKBENCH ? railEdge(rail, sidebarShown, { deferClose: closingToComposer }) : () => 0;
  let interactionRevision = 0;
  const cancelSidebarAutoFocus = platform.os === "macos" ? () => { interactionRevision++; } : undefined;
  const sidebarFocus = {
    open: showWorkbenchSidebar,
    ready: computed(() => Math.round(edge() * pixelRatio()) === Math.round(rail() * pixelRatio())),
    interaction: () => interactionRevision,
  };
  effect(() => {
    if (showWorkbenchSidebar() && chatSelected() && runningNeedsRead()) {
      runningNeedsRead.set(false);
      void readRunningSessions();
    }
  });
  const chatSidebarContent = signal<ChatSidebarContent | null>(null);
  const workbenchSidebarContent = signal<WorkbenchSidebarContent | null>(null);
  const activeModuleSidebar = () => {
    const content = workbenchSidebarContent();
    return content?.mountKey === mounted()[0]?.key ? content : null;
  };
  const terminalSelected = () => !settingsOpen() && view()?.layout.active === TERMINAL;
  const terminalSidebar = () => terminalSelected() ? activeModuleSidebar()?.render ?? null : null;
  let chatSidebarToggle: (() => void) | null = null;
  const belowHeader = () => localRestart.status().state !== "idle" || localRestart.completed() || (!readerMode() && !!notice());
  const desktopChatControls = {
    belowHeader,
    showSidebar: sidebarOpen,
    cancelSidebarAutoFocus,
    toggleSidebar: () => sidebarOpen.update((open) => !open),
    setSidebarToggle: (toggle: (() => void) | null) => { chatSidebarToggle = toggle; },
    setSidebarContent: (content: ChatSidebarContent | null) => chatSidebarContent.set(content && platform.os === "macos" ? {
      ...content,
      sessions: () => <SidebarFocus.Provider value={sidebarFocus}>{content.sessions()}</SidebarFocus.Provider>,
    } : content),
    density: () => prefs()?.density ?? "cozy",
  };
  const toggleBandSidebar = () => (chatSidebarToggle ?? desktopChatControls.toggleSidebar)();
  const currentSidebarLabel = () => {
    if (settingsOpen()) return i18n.t("shell.panel.settings");
    const active = view()?.layout.active;
    return active && active !== CHAT ? tabLabel(view(), active, i18n.t) : undefined;
  };
  watchWindowChrome();
  reportWindowScheme(colorScheme);
  const titleGlass = () => chatGlass(chatSelected() && !readerMode());
  const sidebarToggleLabel = () => sidebarOpen()
    ? (i18n.t("shell.panel.hide_sidebar")) : (i18n.t("shell.panel.show_sidebar"));
  return (
    <If when={prefs()} else={<View class="flex-1 bg-background" />}>
      {(current) => (
        <View
          ref={(node) => (root = node)}
          testID="panel-shell-root"
          focusable
          onLayout={({ bounds }) => takeFocus(bounds)}
          onTouchStartCapture={cancelSidebarAutoFocus}
          // Text colour inherits: a text that names none reads as body text in
          // either scheme, so no page can leave black text on a dark pane.
          class={`flex-1 flex-row text-foreground ${panelGround() === "background" ? "bg-background" : ""}`}
          style={panelGround() === "altitude" ? { backgroundImage: groundGradient() } : undefined}
        >
          <PanelTitleBand glass={titleGlass()} rightVisible={(!touchLayout() && !readerMode()) || !!bandWorkspace()}
            rail={edge()} pageLeft={wideWorkbench() ? edge() : mainLeft()}
            drag={!bandWorkspace()?.mainHandlesWindowDrag?.()}
            left={<If when={!readerMode()}>
              <GlassGroup {...glassOptions} enabled={titleGlass()} fallbackColor={null} class="rounded-full"
                testID={titleGlass() ? "chat-glass-left" : undefined}>
                <PanelAction tone="quiet" icon class={titleGlass() ? "rounded-full" : undefined}
                  accessibilityLabel={sidebarToggleLabel()} tooltip={sidebarToggleLabel()}
                  expanded={sidebarOpen()} onPress={toggleBandSidebar}>
                  <WorkbenchIcon name="sidebar" />
                </PanelAction>
              </GlassGroup>
            </If>}
            right={<>
              <If when={!touchLayout() && !readerMode()}>
                <WorkbenchAlertsButton t={i18n.t} disabled={!alertsAvailable()} openAlerts={openBandAlerts}
                  buttonRef={(ref) => { bandAlertsTrigger = ref; }} pendingApprovals={phoneApprovalCount} alertCount={alertCount} />
              </If>
              {/* Key the button by its claim so a new owner receives the focus ref. */}
              <Each of={[bandWorkspace()].filter((workspace) => workspace !== null)}>
                {(workspace) => <WorkspaceToggle icon open={workspace().open()} t={i18n.t}
                  onPress={workspace().toggle} composing={workspace().composing?.()} buttonRef={workspace().buttonRef} unread={workspace().unread()}
                  openLabel={workspace().openLabel} closeLabel={workspace().closeLabel} />}
              </Each>
            </>}
          />
          <If when={showWorkbenchSidebar() || edge() > 0}>
            <ChatSidebar rail={rail()} edge={edge()} view={view} t={i18n.t} density={() => current().density}
              update={desktopUpdate} navigate={openModule}
              identity={() => <Each of={connection().state === "connected" ? [generation()] : []} key={epoch => epoch}>
                {epoch => {
                  const sdk = createSdk("shell:identity", epoch(), access);
                  cleanup(() => sdk.dispose());
                  return <SidebarIdentity sdk={sdk} t={i18n.t} />;
                }}
              </Each>}
              chat={() => chatSelected() ? chatSidebarContent() : null} currentLabel={currentSidebarLabel}
              openHub={() => access.navigateSection("extensions")} openSettings={() => setSettingsOpen(true)}
              toggleSettings={toggleSettings} settingsOpen={settingsOpen} theme={themePicker}
              openAlerts={() => showPhoneOverlay("alerts")} pendingApprovals={phoneApprovalCount} alertCount={alertCount}
              runningSessions={runningSessions()?.size ?? null} connected={connection().state === "connected"}>
              <If when={settingsOpen()} else={
                <If when={terminalSelected() ? null : activeModuleSidebar()} else={
                  <If when={!dashboardSelected()}>
                    <SidebarModules view={view} settingsOpen={settingsOpen} compact={() => false}
                      density={() => current().density} t={i18n.t} onOpen={openModule} registerFilterFocus={navigationFilter}
                      activeChildren={terminalSidebar} />
                  </If>
                }>
                  {(content) => content().render()}
                </If>
              }>
                <SettingsSidebar section={() => settingsSection() ?? "all"} t={i18n.t} select={selectSettingsSection}
                  density={() => current().density} registerFilterFocus={settingsFilter} />
              </If>
            </ChatSidebar>
          </If>
          <If when={sidebarShown() && !wideWorkbench()}>
            <Sidebar
              update={desktopUpdate}
              view={view}
              connection={connection}
              settingsOpen={settingsOpen}
              compact={() => horizontalSizeClass() === "compact"}
              hideModules={dashboardSelected}
              compactActions={chatSelected() && !touchLayout() ? chatSidebarContent()?.compactActions : undefined}
              activeChildren={terminalSidebar}
              density={() => current().density}
              t={i18n.t}
              onOpen={openModule}
              registerFilterFocus={navigationFilter}
              onSettings={toggleSettings}
              theme={themePicker}
              onMore={() => showPhoneOverlay("more")}
              moreOpen={() => phoneOverlay() === "more"}
              moreTriggerRef={(ref) => { moreTrigger = ref; }}
              pendingApprovals={phoneApprovalCount}
            />
          </If>
          <PaneFrame role="main" column flush={DESKTOP_WORKBENCH && !touchLayout()} testID="panel-main-pane"
            onLayout={({ bounds }) => mainLeft.set(bounds.origin.x)}>
            <LocalRestartNotice restart={localRestart} t={i18n.t} reconnect={reconnect} />
            <If when={!readerMode() && notice()}>
              <Text class="px-3 py-2 text-destructive">{notice()}</Text>
            </If>
            <If
              when={settingsOpen()}
              else={
                <If when={connection().state === "connected"} else={<View class="flex-1">
                  <If when={delegations.asOf !== null}>
                    <Text accessibilityLiveRegion="polite" class="p-3 text-muted-foreground">
                      {i18n.t("pr_delegations.panel.stale", { time: utc(delegations.asOf) })}
                    </Text>
                  </If>
                  <Offline connection={connection} answer={offlineAnswer} t={i18n.t} />
                </View>}>
                  <View class="flex-1">
                    <Each of={mounted()} key={(item) => item.key}>
                      {(item) => {
                        const sdk = createSdk(item().slot.key, item().generation, access);
                        const mountKey = item().key;
                        let publishedSidebar: WorkbenchSidebarContent | null = null;
                        const setSidebarContent: SetWorkbenchSidebarContent = (render) => {
                          // A retired row can only clear the content it published.
                          const previous = publishedSidebar;
                          publishedSidebar = render ? { mountKey, render } : null;
                          if (publishedSidebar) workbenchSidebarContent.set(publishedSidebar);
                          else workbenchSidebarContent.update((current) => current === previous ? null : current);
                        };
                        cleanup(() => { setSidebarContent(null); sdk.dispose(); });
                        return <ModuleSlot t={i18n.t} slot={item().slot} tab={tabOf(item().slot.key)} tabs={view()?.tabs ?? []} sdk={sdk}
                          delegations={() => view()?.prDelegationAvailable ? delegations : null}
                          recentChat={() => {
                            const session = intents.get(CHAT)?.session_key;
                            return typeof session === "string" ? session : null;
                          }}
                          voiceAvailable={() => view()?.voiceAvailable === true}
                          revision={view()?.revision ?? 0} projectGeneration={view()?.projectGeneration ?? 0}
                          density={() => current().density} traceAlertCount={() => traceWarnings().length}
                          clearTraceAlerts={() => traceWarnings.set([])}
                          appearance={() => prefs()?.appearance} diffViewMode={() => prefs()?.diffViewMode ?? "auto"}
                          workspaceWidth={() => prefs()?.workspaceWidth ?? null} changeWorkspaceWidth={changeWorkspaceWidth}
                          typingSpeed={typingSpeed} registerFilterFocus={moduleFilter}
                          fontFactor={() => prefs()?.fontFactor ?? fontScale()} route={webRoute} setReaderMode={(active) => readerMode.set(active)}
                          navigateAgent={platform.os === "web" && host.available() ? navigateWeb : undefined}
                          welcome={welcome} dismissWelcome={() => welcome.set(undefined)}
                          desktopChat={DESKTOP_WORKBENCH ? desktopChatControls : undefined}
                          taskMemory={taskMemory} terminalAvailable={() => {
                            const tab = tabOf(TERMINAL);
                            return tab?.status === "enabled" && tab.renderer === "tsx";
                          }}
                          chatAvailable={() => {
                            const chat = tabOf("aleph:chat");
                            return chat?.status === "enabled" && chat.renderer === "tsx";
                          }}
                          createRoomSdk={(room) => {
                            const owner = item().generation;
                            if (!room.worktree_id) void load(owner, room);
                            cleanup(() => {
                              if (!room.worktree_id && owner === generation() && connection().state === "connected") void load(owner);
                            });
                            return createSdk("aleph:chat", owner, access, room);
                          }}
                          memoryBatchScopes={identity ? memoryBatchScopes : createMemoryBatchScopes()}
                          setSidebarContent={DESKTOP_WORKBENCH || item().slot.key === OVERVIEW || item().slot.key === TERMINAL ? setSidebarContent : undefined}
                          openProviderSettings={() => selectSettingsSection("providers")}
                          openMemorySettings={() => selectSettingsSection("memory")}
                          localRestart={localRestart} reconnect={reconnect} disconnect={disconnect}
                          canvasIntent={() => {
                            const intent = intents.get(CHAT);
                            return typeof intent?.canvas_id === "string" ? intent.canvas_id : null;
                          }} />;
                      }}
                    </Each>
                  </View>
                </If>
              }
            >
              <Each of={[{ section: settingsSection() ?? "all", generation: generation(), connected: connection().state === "connected" }]}
                key={(item) => `${item.section}:${item.generation}:${item.connected}`}>
                {(item) => <Settings t={i18n.t}
                section={() => item().section}
                belowHeader={belowHeader()}
                sidebarVisible={showWorkbenchSidebar}
                registerFilterFocus={settingsFilter}
                openSection={selectSettingsSection}
                guardNavigation={guardSettingsNavigation}
                prefs={current}
                fontScaleSupported={() => appearance.fonts().size !== "unsupported"}
                fontFamilyStatus={() => {
                  const value = appearance.fonts().family;
                  return value === "inherited" ? "applied" : value;
                }}
                fontSizeStatus={() => appearance.fonts().size === "unsupported" ? "unsupported" : "applied"}
                saveFailed={prefsSaveFailed}
                onAppearance={changeAppearance}
                resetAppearance={resetAppearance}
                onDiffViewMode={changeDiffViewMode}
                typingSpeed={typingSpeed}
                previewTypingSpeed={typingSpeedDraft.set}
                onTypingSpeed={changeTypingSpeed}
                view={view}
                onMove={(key, forward) => edit((stored) => PanelModel.moveTab(stored, key, forward))}
                onHidden={(key, hidden) => edit((stored) => PanelModel.setHidden(stored, key, hidden))}
                shortcuts={() =>
                  keys().map((resolved) => ({
                    id: resolved.id,
                    label: labelOf(resolved.id),
                    resolved,
                    failure: keyFailures().get(resolved.id) ?? null,
                  }))
                }
                labelOf={labelOf}
                onBinding={changeBinding}
                activeRecorder={activeRecorder} onRecord={activeRecorder.set}
                gatewaySdk={settingsSdk}
                gatewayConnection={connection}
                workspaceEditor={workspaceEditor}
                embeddingRecovery={embeddingRecovery}
                generationRecovery={generationRecovery}
                gatewayGeneral={general}
                onReconnect={reconnect}
                reembed={reembed}
                layoutSave={layoutSave}
                onRetryLayout={retryLayout}
                onArchiveChatOpened={() => {
                  settingsSection.set(null);
                  if (platform.os === "web" && host.available()) navigateWeb({ module: CHAT }, true);
                }}
                openRuntimes={() => {
                  access.navigateSection("runtimes");
                  settingsSection.set(null);
                }}
              />}
              </Each>
            </If>
          </PaneFrame>
          <If when={phoneOverlay() === "more" && !readerMode()}>
            <MoreDrawer view={view} t={i18n.t} density={() => current().density} navigate={openModule}
              settingsOpen={settingsOpen} openSettings={() => { if (settingsOpen()) closeMore(); else setSettingsOpen(true); }}
              openAlerts={() => showPhoneOverlay("alerts")} pendingApprovals={phoneApprovalCount}
              alertCount={alertCount} close={closeMore} />
          </If>
          <If when={phoneOverlay() === "alerts" && !readerMode() ? phoneApprovals() : null}>
            {(state) => (
              <Each of={[state()]} key={(item) => item.generation}>
                {(item) => <PhoneAlerts t={i18n.t} approvals={item().approvals} sdk={item().sdk} alerts={alerts}
                  tasks={visibleTaskAlerts} openTask={openTaskAlert}
                  dismiss={(key) => { alertModel.dismiss(key); publishAlerts(); }}
                  dismissAll={() => { alertModel.dismissAll(); publishAlerts(); }}
                  back={wideWorkbench() ? undefined : backFromAlerts}
                  close={closeAlerts} />}
              </Each>
            )}
          </If>
        </View>
      )}
    </If>
  );
}

// Only live slots mount (`PanelModel` never makes an unavailable tab active);
// a slot's key and renderer are fixed for its row.
function ModuleSlot(props: {
  t: import("../i18n").Translator;
  slot: Slot; tab: PanelTab | undefined; tabs: PanelTab[]; sdk: PanelSdk;
  delegations: () => DelegationMemory | null;
  recentChat: () => string | null;
  voiceAvailable: () => boolean;
  revision: number; projectGeneration: number;
  density: () => Prefs["density"];
  traceAlertCount: () => number;
  clearTraceAlerts: () => void;
  appearance: () => Prefs["appearance"] | undefined;
  diffViewMode: () => Prefs["diffViewMode"];
  workspaceWidth: () => number | null;
  changeWorkspaceWidth: (width: number | null) => void;
  typingSpeed: () => number;
  fontFactor: () => number;
  route: () => PanelRoute | null;
  navigateAgent?: (route: AgentRoute) => void;
  setReaderMode: (active: boolean) => void;
  welcome: () => "chat" | "tools" | undefined;
  dismissWelcome(): void;
  desktopChat?: Parameters<typeof Chat>[0]["desktop"];
  chatAvailable: () => boolean;
  terminalAvailable: () => boolean;
  taskMemory: (project: string) => TaskMemory;
  createRoomSdk: (room: ProjectRoom) => PanelSdk;
  canvasIntent: () => string | null;
  localRestart: LocalRestart;
  reconnect: () => void;
  disconnect: () => Promise<void>;
  setSidebarContent?: SetWorkbenchSidebarContent;
  memoryBatchScopes: ReturnType<typeof createMemoryBatchScopes>;
  openProviderSettings: () => void;
  openMemorySettings: () => void;
  registerFilterFocus: FilterFocusRegistration;
}) {
  const { slot, tab, sdk } = props;
  if (slot.renderer === "dom") {
    if (!tab?.integrity) return <Unavailable title={props.t("startup.module_unavailable", { title: tab?.label ?? slot.key })} detail={props.t("startup.missing_source")} />;
    if (platform.os === "web") {
      return <CommunityModule t={props.t} tab={tab} sdk={sdk} revision={props.revision} projectGeneration={props.projectGeneration}
        appearance={props.appearance} fontFactor={props.fontFactor} />;
    }
    const path = `/panel/${tab.key.replace(":", "/")}`;
    return <View class="gap-3 p-4">
      <Text class="text-lg font-semibold">{tab.label}</Text>
      <BrowserPanelButton t={props.t} sdk={sdk} path={path} label={props.t("startup.open_community")} />
    </View>;
  }
  const workspace = (content: Parameters<typeof PanelWorkspace>[0]["children"]) => tab
    ? <PanelWorkspace title={() => localizedTabLabel(tab.key, tab.label, props.t)}>{content}</PanelWorkspace>
    : content;
  switch (slot.key) {
    case OVERVIEW:
      return workspace(<Overview sdk={sdk} delegations={props.delegations} recentChat={props.recentChat} t={props.t} density={props.density} traceAlertCount={props.traceAlertCount}
        clearTraceAlerts={props.clearTraceAlerts} restart={props.localRestart} reconnect={props.reconnect} disconnect={props.disconnect}
        setSidebarContent={props.setSidebarContent} registerFilterFocus={props.registerFilterFocus}
        route={platform.os === "web" && host.available() ? props.route : undefined} />);
    case "aleph:chat":
      return <Chat t={props.t} sdk={sdk} welcome={props.welcome} dismissWelcome={props.dismissWelcome} openProviderSettings={props.openProviderSettings} desktop={props.desktopChat} setReaderMode={props.setReaderMode}
        voiceAvailable={props.voiceAvailable} diffViewMode={props.diffViewMode} typingSpeed={props.typingSpeed} registerFilterFocus={props.registerFilterFocus}
        workspaceWidth={props.workspaceWidth} changeWorkspaceWidth={props.changeWorkspaceWidth}
        fontFactor={props.fontFactor} canvasRoute={() => {
        const route = props.route();
        return route && "canvas" in route ? route.canvas : props.canvasIntent();
      }} />;
    case "aleph:agents":
      return workspace(<Agents sdk={sdk} density={props.density} t={props.t} navigate={props.navigateAgent}
        setSidebarContent={props.setSidebarContent} route={props.navigateAgent ? () => {
          const route = props.route();
          return route && "module" in route && route.module === "aleph:agents" ? route : null;
        } : undefined} />);
    case "aleph:teams":
      return workspace(<Teams sdk={sdk} density={props.density} t={props.t} setSidebarContent={props.setSidebarContent} />);
    case "aleph:projects":
      return workspace(<Projects sdk={sdk} density={props.density} t={props.t} chatAvailable={props.chatAvailable}
        taskMemory={props.taskMemory} terminalAvailable={props.terminalAvailable}
        setSidebarContent={props.setSidebarContent}
        renderRoom={(room, draft, back, unavailable) => {
          const roomSdk = props.createRoomSdk(room);
          cleanup(() => roomSdk.dispose());
          return <Chat t={props.t} sdk={roomSdk} setReaderMode={props.setReaderMode}
            voiceAvailable={room.worktree_id ? () => false : props.voiceAvailable}
            projectRoom={{ draft, back, unavailable }} diffViewMode={props.diffViewMode} typingSpeed={props.typingSpeed}
            workspaceWidth={props.workspaceWidth} changeWorkspaceWidth={props.changeWorkspaceWidth}
            fontFactor={props.fontFactor} />;
        }} />);
    case TERMINAL:
      return workspace(<Terminal sdk={sdk} density={props.density} t={props.t} setSidebarContent={props.setSidebarContent} />);
    case "aleph:memory-nebula":
      return <MemoryNebula sdk={sdk} density={props.density} route={props.route} t={props.t}
        registerFilterFocus={props.registerFilterFocus} setSidebarContent={props.setSidebarContent}
        openMemorySettings={props.openMemorySettings} batchScope={props.memoryBatchScopes}
        canMutate={() => props.tab?.permissions.includes("graph.mutate_note") === true}
        canDeleteRaw={() => props.tab?.permissions.includes("memory.delete") === true} />;
    default:
      return <Unavailable title={props.t("startup.module_unavailable", { title: slot.key })} detail={props.t("startup.missing_renderer")} />;
  }
}

function Unavailable(props: { title: string; detail: string }) {
  return (
    <View class="flex-1 items-center justify-center gap-2 p-6">
      <Text class="text-foreground">{props.title}</Text>
      <Text class="text-muted-foreground">{props.detail}</Text>
    </View>
  );
}

function Offline(props: { answer: Signal<OfflineAnswer | null>; connection: () => ConnectionState; t: import("../i18n").Translator }) {
  const { connection, t } = props;
  cleanup(() => props.answer.set(null));
  const status = () => {
    switch (connection().state) {
      case "connecting": return t("startup.connecting");
      case "connected": return t("startup.connected");
      case "disconnected": return t("startup.disconnected");
      case "unavailable": return t("startup.unavailable");
    }
  };
  const pairManually = signal(false);
  const reconnecting = signal(false);
  const reconnect = async () => {
    if (reconnecting()) return;
    props.answer.set(null);
    reconnecting.set(true);
    try {
      if (connection().token_authorization) {
        const answer = await connectRemote();
        if (!answer || answer.error) pairManually.set(true);
      } else {
        await host.call("aleph.connect", null);
      }
    } catch {
      if (connection().token_authorization) pairManually.set(true);
    } finally {
      reconnecting.set(false);
    }
  };
  return (
    <If when={!connection().pairing && !pairManually()} else={<PairingForm t={t} remote={connection().token_authorization === true} skipStored={pairManually} />}>
      <View class={props.answer() ? "items-center gap-3 p-3" : "flex-1 items-center justify-center gap-3 p-6"}>
        <Text class="text-foreground">{status()}</Text>
        <If when={connection().state === "disconnected" && host.available()}>
          <Button accessibilityLabel={t("common.reconnect")} onPress={() => void reconnect()} disabled={reconnecting()} class="rounded-(--radius) bg-primary px-4 py-2">
            <Text class="text-primary-foreground">{t("common.reconnect")}</Text>
          </Button>
        </If>
      </View>
      <If when={props.answer()}>{answer =>
        <Scroll class="min-h-0 flex-1 px-4">
          <View class="min-w-0 gap-3 pb-6">
            <Text class="text-sm text-muted-foreground">{answer().incomplete ? t("chat.panel.answer_offline_partial") : t("chat.panel.answer_offline")}</Text>
            <If when={answer().block}>{block => <ChatAnswer readOnly t={t} row={() => ({ answer: { block: block() } })} />}</If>
            <If when={answer().text}>{text => <Text class="text-foreground">{text()}</Text>}</If>
          </View>
        </Scroll>
      }</If>
    </If>
  );
}
