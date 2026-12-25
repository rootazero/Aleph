import { TradePanel } from "./chat/TradePanel";
import type { CatalogSend } from "./chat/workbenchDraft";
import { CatalogPanel } from "./chat/CatalogView";
import { SheetPane } from "./chat/SheetEditor";
// Core owns committed history. Rust folds authorized live presentation into
// the same list, while TSX owns RPC lifetimes and composer interaction.
import { batch, cleanup, computed, effect, horizontalSizeClass, Image, keymap, platform, reduceMotion, Scroll, signal, type InputRef, type Signal, type ViewRef, Text, token, untracked, View } from "nsh";
import { ChatModel, PanelModel } from "aleph/panel";
import { paneBackdrop, type Density, type DiffViewMode } from "../shell/prefs";
import { bleedTopInset, PanelTitleDragMargins } from "../ui/TitleBand";
import { EdgeFade, floatingToolClass, NavigationRow, PanelAction, PanelBleed, panelCard, PanelEmpty, PanelFloat, PanelInput, PanelStatus, touchLayout } from "../ui";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import { Workbench, createWorkbench } from "./chat/Workbench";
import { WorkspaceToggle } from "../shell/WorkspacePane";
import { readAgentBinding, type AgentBinding, HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, SESSION_BUSY, type PanelEvent, type PanelSdk, RpcError } from "../shell/sdk";
import type { ComposerVoiceScope } from "./voiceTurn";
import { readOutcome, ReplyStatus, type OutcomeRef, type SessionOutcome } from "./chat/SessionActivity";
import { GrowingComposer } from "../ui/GrowingComposer";
import { chatColumnWidth } from "../ui/chatColumn";
import { TranscriptList } from "./chat/TranscriptList";
import { openPublishedBrowser } from "./chat/publishedBrowser";
import { defaultKey, deviceActions } from "../shell/commands";
import { dispatchAction, mergeActions } from "./chat/chatActions";
import { ChatCommands, loadChatCommands, type CommandGroup } from "./chat/ChatCommands";
import { chatTurnInput, isWorkflowCommand } from "./chat/workflowCommand";
import { AgentSuggestions } from "./chat/AgentSuggestions";
import { createDirectMention, switchFailure, switchMessage, type SwitchReason } from "./chat/directAgent";
import { ChatHero } from "./chat/ChatHero";
import type { ChatSidebarContent } from "../shell/ChatSidebar";
import { PaneFrame, PanelMeta } from "../ui";
import { Activity, type ChildActivityNode, type Plan } from "./chat/Activity";
import type { RevealPhase } from "./chat/liveTextReveal";
import { ThoughtReader } from "./chat/ThoughtReader";
import { PixelCompanion } from "./chat/PixelCompanion";
import { Sessions, title, type SessionRow } from "./Sessions";
import { RunActivity } from "./chat/RunActivity";
import { TeamConversationView, type TeamConversation } from "./chat/TeamConversation";
import { TeamRosterPopover } from "./chat/TeamRosterPopover";
import { recoverDraft } from "./chat/recoverDraft";
import { ContextSheet } from "./chat/ContextSheet";
import { ContextVial } from "./chat/ContextVial";
import {
  acceptContextProgress, contextDetail, endContextProgress, interruptContextProgress, pendingContextFrame, restoreContextProgress,
  acceptRequestWindow, windowDetail, type RequestWindow, type ContextState, type PendingContextFrame,
} from "./chat/contextProgress";
import { VoiceOrb } from "./chat/VoiceOrb";
import { vialLevel, vialShort, vialStatus } from "./chat/vialLevel";
import { CanvasLibrary, type CanvasTitleDraft } from "./chat/CanvasLibrary";
import { BrowserWorkspace, type BrowserWorkspaceTab } from "./chat/BrowserWorkspace";
import { DesignPreview, type DesignCapture } from "./chat/DesignPreview";
import type { CanvasAttachment, CanvasSendResult } from "./chat/CanvasEditor";
import { ConversationFiles, createConversationFiles, exportConversationArtifact, saveConversationMarkdown } from "./chat/ConversationFiles";
import { conversationFileHost } from "./chat/conversationExport";
import { ModelPicker, type ChatModelChoice } from "./chat/ModelPicker";
import { createThinking, ReasoningPicker } from "./chat/ReasoningPicker";
import { ChatSessionOptions, readExecutionTierCatalog } from "./chat/ChatSessionOptions";
import { modeLabel, modeRouteLabel, readModeCatalog } from "./chat/modeCommands";
import { modeRouteForTurn, parseModeCommand, resolveModeValue, type ModeCatalog, type ModeCommand, type ModeRoute } from "./chat/sessionModes";
import { ComposerChoice, ComposerPopover } from "./chat/ComposerPopover";
import { ComposerProjects, DirectoryStatus } from "./chat/ComposerProjects";
import { createSessionDirectory, type DirectoryChoice, directoryPath, parseDirectoryCommand } from "./chat/directory";
import { Voice, type ComposerVoiceHold } from "./Voice";
import { createExecutionApprovals, ExecutionApprovalList } from "./chat/ExecutionApprovals";
import { ATTACHMENT_LIMIT_ERROR, attachmentsWithinLimit, encodedAttachmentsWithinLimit, createDraftAttachments, type DraftFile, draftAttachmentImage, draftAttachmentName, draftAttachmentPayload, withDesignFeedback } from "./chat/draftAttachments";
import { ResearchPane } from "./chat/ResearchPane";
import { listResearch } from "./chat/research";
import { pinTrayArtifact, pinTrayDraft, WorkspaceTray } from "./chat/WorkspaceTray";
import { Questionnaire } from "./chat/Questionnaire";
import { dispatchAppearanceCommand, isAppearanceCommand } from "./chat/appearanceCommand";
import { useClarification } from "./chat/clarification";
import type { Change, DiffSource } from "./chat/Diff";
import type { Diagram } from "./chat/MessageBody";
import { newIdempotencyKey } from "./chatIdempotency";

const PERMISSION_DENIED = -32008;
const HISTORY_LIMIT = 200;
const COMMIT_REREAD_MS = 350;
const DETAIL_RUN_LIMIT = 12;

type QueuedFollowUp = {
  run_id: string;
  ahead: number;
  owned?: boolean;
  message?: string;
  directory?: { state: "selected" | "default"; cwd?: string; revision: number };
};
type RecoverableDraft = { run_id: string; recovery_id: string; byte_len: number };
type QueueAction = "edit" | "remove";
type QueueMode = "queue" | "force_insert";

function isRecoverableDraft(value: Partial<RecoverableDraft> | null): value is RecoverableDraft {
  return typeof value?.run_id === "string" && typeof value.recovery_id === "string" &&
    typeof value.byte_len === "number" && Number.isSafeInteger(value.byte_len) && value.byte_len > 0;
}

type History = {
  context_progress?: unknown;
  outcome?: SessionOutcome | null;
  outcome_without_reply?: boolean;
  session_key: string;
  plan?: unknown;
  plan_stamp?: unknown;
  messages: {
    role: string; run_id?: string; message_id?: string; timestamp?: string; author_agent_id?: string;
    content?: string; context_tokens?: number; context_window?: number; total_tokens?: number;
  }[];
  active_run?: string | null;
  pending?: QueuedFollowUp[];
  recoverable_drafts?: RecoverableDraft[];
  queue_controls?: boolean;
  session?: {
    agent_binding?: AgentBinding | null; agent_id?: string | null; mode?: string | null; fixed_mode?: string | null;
    default_mode?: string | null; mode_route?: ModeRoute | null; exec_tier?: string | null; project_id?: string | null;
    last_run?: { disposition?: string; run_id?: string | null } | null;
  };
  run_observation?:
    | { status: "snapshot" | "changes"; cursor: string; markers: { phase: string; run_id: string }[] }
    | { status: "resync_required" | "unavailable" };
};

type Occupancy = { used?: number; window: number };

type TextRow = { kind: "text"; key: string; role: string; text: string; streaming: boolean; author_agent_id?: string; settled_run_id?: string };
export type ToolRow = {
  kind: "tool";
  key: string;
  run_id: string;
  tool_call_id: string;
  display_name: string;
  args_text: string;
  working?: boolean;
  status: "pending" | "running" | "ok" | "error";
  duration_ms: number | null;
  has_diff: boolean;
  presentation_omitted: boolean;
};
export type ChatRow = TextRow | ToolRow;
type RunState = { activeRun: string | null; missingPrefix: boolean; unconfirmed: boolean; droppedUnconfirmed: boolean; canResume: boolean };
type VisibleSplice = { remove: string[]; insert: string[]; before?: string };
type PlanPatch = Partial<Plan> & { planRequest?: number };
type Patch = RunState & PlanPatch & {
  visibleSplices: VisibleSplice[];
  groupUpsert: Record<string, string[]>;
  groupRemove: string[];
  upsert: ChatRow[];
  remove: string[];
  appendOrder: string[];
  insertAfter?: string;
  insertBefore?: string;
  reconcile: boolean;
  terminalRun?: string;
  error: string | null;
};
export type Scrollback = {
  scrollbackSupported: boolean;
  nextBefore: string | null;
  scrollbackReset: boolean;
  needsLatest: boolean;
  continuationUnavailable: boolean;
};
const NO_SCROLLBACK: Scrollback = {
  scrollbackSupported: false, nextBefore: null, scrollbackReset: false,
  needsLatest: false, continuationUnavailable: false,
};
type Snapshot = RunState & Scrollback & {
  rows: ChatRow[];
  visibleOrder: string[];
  groups: Record<string, string[]>;
  limited: boolean;
  unconfirmedRuns: string[];
};
type ChildActivity = { nodes: ChildActivityNode[]; refresh: boolean };

export function Chat(props: {
  welcome?: () => "chat" | "tools" | undefined;
  dismissWelcome?: () => void;
  openProviderSettings?: () => void;
  sdk: PanelSdk;
  registerFilterFocus?: import("../shell/ListFilter").FilterFocusRegistration;
  chinese: () => boolean;
  setReaderMode: (active: boolean) => void;
  canvasRoute?: () => string | null;
  projectRoom?: { draft: Signal<string>; back: () => void; unavailable: () => void };
  showPixelCompanion: () => boolean;
  voiceAvailable: () => boolean;
  desktop?: {
    belowHeader: () => boolean;
    chinese: () => boolean;
    showSidebar: () => boolean;
    cancelSidebarAutoFocus?: () => void;
    toggleSidebar: () => void;
    setSidebarToggle: (toggle: (() => void) | null) => void;
    setSidebarContent: (content: ChatSidebarContent | null) => void;
    density?: () => Density;
  };
  diffViewMode: () => DiffViewMode;
  workspaceWidth: () => number | null;
  changeWorkspaceWidth: (width: number | null) => void;
  typingSpeed: () => number;
  fontFactor: () => number;
}) {
  const { sdk } = props;
  const fullscreen = signal<string | null>(null);
  const voiceOpen = signal(false);
  const voiceStatus = signal<import("./voiceTurn").VoiceTurnStatus | null>(null);
  const voiceHold = signal<(ComposerVoiceHold & { end: (submit: boolean) => void }) | null>(null);
  const releaseVoiceHold = () => {
    voiceHold()?.end(false);
    voiceHold.set(null);
  };
  const closeVoice = () => batch(() => {
    releaseVoiceHold();
    voiceStatus.set(null);
    voiceOpen.set(false);
  });
  cleanup(closeVoice);
  const conversationActionsOpen = signal(false);
  const confirmingClear = signal(false);
  const clearing = signal<string | null>(null);
  type MarkdownAction = "export" | "copy" | "download";
  const exporting = signal<{ action: MarkdownAction } | null>(null);
  cleanup(() => exporting.set(null));
  const thoughtTarget = signal<{ session: string; run: string } | null>(null);
  const showContext = signal(false);
  let contextTrigger: ViewRef | undefined;
  const closeContext = () => {
    showContext.set(false);
    contextTrigger?.focus();
  };
  const occupancy = signal<Occupancy | null>(null);
  const contextProgress = signal<ContextState | null>(null);
  const requestWindow = signal<RequestWindow | null>(null);
  const hasOmissions = () => !!requestWindow()?.omitted.length;
  const currentProgress = () => contextProgress()?.current ?? null;
  const turnTokens = signal<number | null>(null);
  const cachePercentage = signal<number | null>(null);
  const haltLabel = signal<string | null>(null);
  const queuedFollowUps = signal<QueuedFollowUp[]>([]);
  const recoverableDrafts = signal<RecoverableDraft[]>([]);
  const draftQueueBusy = signal(false);
  let recoveryRevision = 0;
  const withdrawalKeys = new Map<string, string>();
  const pendingAcknowledgements = signal(new Map<string, string>());
  const queueControls = signal(false);
  let queueRevision = 0;
  let submittingFollowUp = false;
  const routeCanvas = () => props.canvasRoute?.() ?? null;
  const inspectTool = signal<{ key: string } | null>(null);
  const browserTab = signal<string | null>(null);
  let designTitle: CanvasTitleDraft | null = null;
  let canvasTitle: CanvasTitleDraft | null = null;
  let researchHistory = false;
  const unreadFiles = signal(0);
  type CanvasReveal = { run: string; session?: string; seq: number; id: string };
  let lastCanvasEvent: CanvasReveal | null = null;
  type SendEvents = { canvas?: CanvasReveal; context?: PendingContextFrame; window?: RequestWindow };
  let pendingSendEvents: Map<string, SendEvents> | null = null;
  const holdSendEvent = (run: string, event: SendEvents) => {
    if (!pendingSendEvents) return;
    const prior = pendingSendEvents.get(run);
    pendingSendEvents.delete(run);
    if (pendingSendEvents.size >= 16) pendingSendEvents.delete(pendingSendEvents.keys().next().value!);
    pendingSendEvents.set(run, { ...prior, ...event });
  };
  const workbench = createWorkbench({
    fullTranscript: () => fullTranscript(),
    sdk, chinese: () => chinese(), session: () => sessionKey(), project: () => roomProjectId() ?? activeProjectId(),
    ready: () => sessionReady(), run: () => activeRun(), fullscreen: () => !!fullscreen(), team: () => !!team(),
    hidden: () => !!thoughtTarget(), editing: () => thinking.focused() && !!draft(), composing: () => composing, dirty: () => !!draft() || attachments.files().length > 0,
    focusComposer: () => focusComposer(), openerVisible: view => view === "design" ? showDesignOpener() : view === "approvals" ? awaitingApproval() :
      view === "activity" || view === "files" ? showHistoryTools() : true,
    onShow: () => unreadFiles.set(0),
    onReset: () => {
      canvasTitle = null;
      designTitle = null;
      researchHistory = false;
      browserTab.set(null);
      unreadFiles.set(0);
      lastCanvasEvent = null;
      pendingSendEvents = null;
    },
  });
  const { open: workspaceOpen, visible: visibleWorkspace, from: openWorkspaceFrom, remember: rememberOpener,
    button: workspaceButtonRef, close: closeWorkspace, toggle: toggleWorkspace, hide: hideWorkspace,
    reset: resetWorkspace, select: selectWorkspace } = workbench;
  const setFullscreen = (key: string | null) => {
    if (key) {
      showContext.set(false);
      hideWorkspace();
    }
    fullscreen.set(key);
    props.setReaderMode(key !== null);
  };
  cleanup(() => props.setReaderMode(false));
  const model = new ChatModel();
  const layoutOverride = signal<string | null>(null);
  const expandedTools = signal<{ value: boolean } | null>(null);
  const jumpUser = signal<{ key: string } | null>(null);
  const toolMode = signal("all");
  const cleared = signal<Set<string>>(new Set());
  let openModelPicker: ((query: string) => void) | undefined;
  let taskIndex = 0;
  let actionPending = false;
  const diff: DiffSource = {
    splitAt: (width) => {
      const mode = layoutOverride() ?? props.diffViewMode();
      return mode !== "unified" && width / props.fontFactor() >= (mode === "auto" ? 800 : 480);
    },
    read: (key, expanded, split) => model.diffView(key, expanded, split) as Change[],
  };
  const intent = sdk.intent();
  const team = signal<TeamConversation | null>(typeof intent?.team_id === "string" && typeof intent.team_name === "string"
    ? { id: intent.team_id, name: intent.team_name } : null);
  const sessionKey = signal<string | null>((intent?.session_key as string | undefined) ?? null);
  const sessionTitle = signal<string | null>(typeof intent?.session_title === "string" ? intent.session_title : null);
  // An agent link keeps the conversation and the composer; only the session list gains a filter.
  const filterAgentId = signal(typeof intent?.filter_agent_id === "string" ? intent.filter_agent_id : null);
  if (props.desktop && filterAgentId() !== null && !props.desktop.showSidebar()) props.desktop.toggleSidebar();
  let titleRequest = 0;
  let composer: InputRef | undefined;
  const focusComposer = () => requestAnimationFrame(() => {
    if (sdk.active() && !team() && !thoughtTarget()) composer?.focus();
  });
  const roomProjectId = signal(typeof intent?.room_project_id === "string" ? intent.room_project_id : null);
  const projectScope = signal<{ key: string; id: string } | null>(null);
  const activeProjectId = () => {
    const scope = projectScope();
    return scope && scope.key === sessionKey() ? scope.id : null;
  };
  const projectConversation = () => roomProjectId() !== null || activeProjectId() !== null;
  const appearanceReceipt = signal<string | null>(null);
  const appearanceMenu = signal("");
  const clarification = useClarification(sdk, sessionKey, props.chinese, result => appearanceReceipt.set(result));
  model.reset(sessionKey() ?? "");
  const keys = signal<string[]>([]);
  const visibleKeys = signal<string[]>([]);
  const groups = new Map<string, string[]>();
  const groupAnchors = new Map<string, string>();
  const groupRevision = signal(0);
  const group = (key: string) => { groupRevision(); return groups.get(key); };
  const groupAnchor = (key: string) => groupAnchors.get(key) ?? key;
  const updateGroups = (removed: string[], upsert: Record<string, string[]>) => {
    const updates = Object.entries(upsert);
    if (removed.length === 0 && updates.length === 0) return;
    for (const key of [...removed, ...updates.map(([key]) => key)]) {
      for (const member of groups.get(key) ?? []) groupAnchors.delete(member);
      groups.delete(key);
    }
    for (const [key, members] of updates) {
      groups.set(key, members);
      for (const member of members) groupAnchors.set(member, key);
    }
    groupRevision.update((revision) => revision + 1);
  };
  const resetGroups = () => {
    groups.clear();
    groupAnchors.clear();
    cleared.set(new Set());
    jumpUser.set(null);
    visibleKeys.set([]);
    groupRevision.update((revision) => revision + 1);
  };
  const liveArrivals = signal(0);
  const followRequest = signal(0);
  const rows = new Map<string, Signal<ChatRow>>();
  const loading = signal(sessionKey() !== null);
  const historyReady = signal(sessionKey() === null);
  const outcome = signal<SessionOutcome & { row: string | null } | null>(null);
  const acknowledged = new Map<string, string>();
  const acknowledging = new Set<string>();
  const canViewOutcome = () => sdk.chatForeground() && historyReady() && !historyFailed() && !loading() &&
    !recovering() && !waitingForAdmission() && !fullscreen() && !thoughtTarget() && !showContext() &&
    !team() && !voiceOpen() && !conversationActionsOpen() && !confirmingClear() && !tierPickerOpen() &&
    !visibleWorkspace() && !scrolling().needsLatest;
  const onOutcomeVisible = async (key: string, result: OutcomeRef) => {
    if (key !== sessionKey() || result !== outcome()?.result || !canViewOutcome()) return;
    const id = JSON.stringify([key, result.generation, result.run_id, result.seq]);
    if (acknowledging.has(id) || acknowledged.get(key) === id) return;
    acknowledging.add(id);
    try {
      const receipt = await sdk.invoke("sessions.acknowledge", { session_key: key, result }) as { changed?: unknown } | null;
      if (typeof receipt?.changed === "boolean" && sdk.active()) {
        acknowledged.set(key, id);
        if (receipt.changed && outcome()?.row && result === outcome()?.result) outcome.set(null);
      }
    } catch {
      // Leave the outcome unread. Recovery reloads history and measures it again.
    } finally {
      acknowledging.delete(id);
    }
  };
  const waitingForAdmission = signal(sessionKey() !== null);
  const approvals = createExecutionApprovals(sdk, () => historyReady() && !waitingForAdmission() ? sessionKey() : null);
  const companionComplete = signal(false);
  const historyError = signal<string | null>(null);
  const historyFailed = () => historyError() !== null;
  const recovering = signal(false);
  let discovery = 0;
  const activeRun = signal<string | null>(null);
  const plan = signal<Plan | null>(null);
  const planExpanded = signal(false);
  const tasksVisible = signal(true);
  const visiblePlan = () => tasksVisible() ? plan() : null;
  const verbose = signal(false);
  let detail = "brief";
  const children = signal<ChildActivityNode[]>([]);
  const settling = signal<{ key: string; run: string } | null>(null);
  const pendingReveals = new Set<string>();
  const immediateRow = signal<string | null>(null);
  const revealPhase = (key: string): RevealPhase => {
    if (key !== keys().at(-1) || recovering() || clarification.pending() || immediateRow() === key) return "immediate";
    if (settling()?.key === key) return "succeeded";
    const row = rows.get(key)?.();
    return activeRun() && row?.kind === "text" && row.streaming ? "live" : "immediate";
  };
  const flushReveal = () => {
    const completed = settling();
    settling.set(null);
    immediateRow.set(keys().at(-1) ?? null);
    if (completed && sdk.active()) void load(completed.run);
  };
  const onRevealPending = (key: string, pending: boolean) => {
    if (pending) pendingReveals.add(key);
    else {
      pendingReveals.delete(key);
      if (settling()?.key === key) flushReveal();
    }
  };
  const missingPrefix = signal(false);
  const unconfirmed = signal(false);
  const droppedUnconfirmed = signal(false);
  const canResume = signal(false);
  const limited = signal(false);
  const notice = signal<string | { info: string } | null>(null);
  const noticeText = () => {
    const value = notice();
    return typeof value === "string" ? value : value?.info;
  };
  const retryProvenance = signal<{ session: string; run: string; text: string; attachments: boolean; receipt?: string } | null>(null);
  const lastCommittedPrompt = signal<{ run: string; text: string } | null>(null);
  const draft = props.projectRoom?.draft ?? signal("");
  const dismissedCommandDraft = signal<string | null>(null);
  const attachments = createDraftAttachments(sdk.active, undefined, () => sdk.chatAttachmentReservations?.(sessionKey()) ?? []);
  const draftSelection = signal(0);
  let observedSession = sessionKey();
  let observedComposer = sdk.chatComposer(observedSession);
  const firstTurn = observedSession === null ? observedComposer?.firstTurn : undefined;
  const initialDirectory = signal<string | null>(firstTurn?.directory ?? null);
  const directory = createSessionDirectory(sdk, () => historyReady() && !recovering() && !projectConversation() ? sessionKey() : null,
    draft, props.chinese);
  const desktopHost = props.desktop !== undefined;
  const desktop = () => desktopHost && horizontalSizeClass() !== "compact";
  const newChatAgent = signal<string | null>(firstTurn?.agent ?? (desktopHost ? "main" : null));
  const sessionMode = signal<string | null>(firstTurn?.mode ?? null);
  const draftTier = signal<{ value: string; submitted: boolean } | null>(firstTurn?.tier ? { value: firstTurn.tier, submitted: false } : null);
  let selectedCommand = observedComposer?.selectedCommand ?? null;
  const binding = signal<AgentBinding | null>(null);
  let knownBinding: AgentBinding | null = null;
  function observeBinding(next: AgentBinding | null) {
    if (knownBinding) {
      if (!next || next.revision < knownBinding.revision) return false;
      if (next.revision === knownBinding.revision && next.agent_id !== knownBinding.agent_id) return false;
    }
    knownBinding = next;
    return true;
  }
  function confirmBinding(next: AgentBinding) {
    if (observeBinding(next)) binding.set(next);
  }
  const draftTarget = signal<AgentBinding | null>(observedComposer?.binding ?? null);
  const rememberComposer = (key: string | null) => {
    sdk.rememberChatComposer(key, {
      text: draft(), files: attachments.files(), selectedCommand,
      binding: desktopHost && key && !projectConversation() && (draft() || attachments.files().length)
        ? draftTarget() ?? binding() : null,
      ...(key === null ? { firstTurn: { agent: newChatAgent(), mode: sessionMode(), tier: draftTier()?.value ?? null, directory: initialDirectory() } } : {}),
    });
  };
  const clearDraftTextAndSyncComposer = (key: string | null) => {
    draft.set("");
    rememberComposer(key);
  };
  if (observedComposer) {
    draft.set(observedComposer.text);
    attachments.replace(observedComposer.files as DraftFile[]);
  }
  effect(() => {
    const key = sessionKey();
    // Two first-send drafts both have a null session key. Follow the selected lease.
    if (key === null) draftSelection();
    const retained = sdk.chatComposer(key);
    // Session changes restore explicitly; lease settlements update the live composer.
    if (key === observedSession && retained && retained !== observedComposer) {
      batch(() => {
        selectedCommand = retained.selectedCommand ?? null;
        draft.set(retained.text);
        const target = retained.binding;
        if (target) untracked(() => {
          if (historyReady()) reconcileDraftTarget(target, binding());
          else draftTarget.set(target);
        });
        if (key === null) initialDirectory.set(retained.firstTurn?.directory ?? null);
        if (retained.transferred && retained.transferFiles) attachments.transfer(retained.transferFiles);
        else attachments.restoreSubmitted(retained.files as DraftFile[]);
      });
    }
    observedSession = key;
    observedComposer = retained;
  });
  effect(() => rememberComposer(sessionKey()));
  const desktopDrafts = new Map<string, {
    mode: string | null; tier: string | null; firstTurn: boolean;
  }>();
  const focusSessions = signal<{ search: boolean } | null>(null);
  const defaultPreviewAgent = signal<string | null>(null);
  let previewRequested = false;
  function previewAgent() {
    if (!historyReady()) return null;
    const leader = teamLeader();
    if (leader || !desktopHost) return leader;
    if (!previewRequested) {
      previewRequested = true;
      void sdk.invoke("agents.list").then(result => {
        if (sdk.active()) defaultPreviewAgent.set((result as { default_id?: string | null })?.default_id ?? null);
      }).catch(error => {
        previewRequested = false;
        if (sdk.active()) notice.set((error as Error).message);
      });
    }
    return defaultPreviewAgent();
  }
  const sessionAgent = signal<string | null>(null);
  type AgentChange = { state: "switching" } | { state: "checking"; reason: SwitchReason } |
    { state: "failed"; reason: SwitchReason };
  const agentChange = signal<AgentChange | null>(null);
  function refreshChangedBinding(confirmed: AgentBinding | null) {
    if (!confirmed || confirmed.revision === binding()?.revision) return false;
    if (agentChange()?.state !== "switching") {
      agentChange.set({ state: "checking", reason: "conflict" });
      if (!historyRequest?.pending) void load();
    }
    return true;
  }
  function reconcileDraftTarget(target: AgentBinding | null, confirmed: AgentBinding | null) {
    if (target && (confirmed?.revision !== target.revision || confirmed.agent_id !== target.agent_id)) {
      resetAgentOptions();
      draftTarget.set(target);
      agentChange.set({ state: confirmed ? "failed" : "checking", reason: "conflict" });
    } else if (confirmed) draftTarget.set(null);
  }
  const currentAgent = computed(() => sessionKey() ? binding()?.agent_id ?? sessionAgent() : newChatAgent());
  const teamLeader = () => sessionKey() ? currentAgent() : desktopHost ? null : newChatAgent();
  const unavailableAgent = () => {
    if (sessionKey() || !desktopHost || projectConversation()) return null;
    const id = newChatAgent();
    const roster = mention.agents();
    return id && roster && !roster.some(agent => agent.id === id) ? id : null;
  };
  const targetBlocked = () => !!agentChange() || !!mention.match() || !!unavailableAgent() ||
    (desktopHost && !sessionKey() && !projectConversation() && !mention.agents() && !mention.failed());
  const unreadTeams = signal(new Map<string, number>());
  let nextTeamRevision = 0;
  cleanup(sdk.on("team.", ({ topic }) => {
    if (!sdk.active() || !topic.endsWith(".message")) return;
    const id = topic.slice("team.".length, -".message".length);
    if (id) unreadTeams.update(items => new Map(items).set(id, ++nextTeamRevision));
  }));
  const clearTeamUnread = (id: string, seen: number) => {
    if ((unreadTeams().get(id) ?? 0) > seen || !unreadTeams().has(id)) return;
    unreadTeams.update(items => {
      const next = new Map(items);
      next.delete(id);
      return next;
    });
  };
  const selectedModel = signal<ChatModelChoice | null>(null);
  const inheritedMode = signal<string | null>(null);
  let defaultModeRevision = 0;
  const fixedMode = signal<string | null>(null);
  const modeRoute = signal<ModeRoute | null>(null);
  const latestRun = signal<string | null>(null);
  const effectiveMode = () => fixedMode() ?? sessionMode() ?? inheritedMode();
  const turnRoute = () => modeRouteForTurn(effectiveMode(), modeRoute(), latestRun());
  const designRouteRun = computed(() => {
    const route = turnRoute();
    return route?.mode === "design" ? route.run_id : null;
  });
  let designRouteRevision = 0;
  effect(() => { designRouteRun(); ++designRouteRevision; });
  let sessionOptionRead = 0;
  let appliedOptionRead = 0;
  let latestHistoryRead = 0;
  let deferredSessionOptionRefresh: { key: string; epoch: number; run?: string } | null = null;
  let firstMode: { key: string; run: string; value: string; terminalRead?: number } | null = null;
  const applyMode = (key: string, session: NonNullable<History["session"]>, request: number) => {
    const stored = session.mode ?? null;
    const pending = firstMode?.key === key ? firstMode : null;
    if (pending?.terminalRead !== undefined && request < pending.terminalRead) return;
    if (pending && (stored === pending.value || pending.terminalRead !== undefined)) {
      firstMode = null;
      if (stored !== pending.value) notice.set(`Could not persist ${pending.value} mode. Choose the mode again for the next turn.`);
    }
    if (session.default_mode) {
      ++defaultModeRevision;
      inheritedMode.set(session.default_mode);
    }
    sessionMode.set(stored);
    fixedMode.set(session.fixed_mode ?? null);
    modeRoute.set(session.mode_route ?? null);
  };
  const sessionTier = signal<string | null>(null);
  const tierPickerOpen = signal(false);
  let optionSource: "pending" | "firstTurn" | "session" = "pending";
  const pendingFirstTurn = () => optionSource === "firstTurn" && !firstMode && (sessionMode() !== null || draftTier()?.submitted === false);
  const observeRun = ({ session, messages }: History) => {
    if (optionSource === "session") return;
    const last = session?.last_run;
    if ((!last || last.disposition === "never_ran") && !messages?.some(row => row.run_id)) return;
    optionSource = "session";
  };
  const applyModeAndTier = ({ session_key: key, session }: History, request: number) => {
    if (request < appliedOptionRead || !session) return;
    if (pendingFirstTurn() && !session.fixed_mode && !session.mode && !session.exec_tier) return;
    appliedOptionRead = request;
    optionSource = "session";
    batch(() => {
      applyMode(key, session, request);
      sessionTier.set(session.exec_tier ?? null);
      draftTier.set(null);
    });
  };
  const modeCatalog = signal<ModeCatalog | null>(null);
  const modeHelp = signal<string | null>(null);
  const savingSessionOption = signal(false);
  const sending = () => sdk.chatSendPending(sessionKey());
  let composing = false;
  const scrolling = signal(NO_SCROLLBACK);
  const loadingOlder = signal(false);
  const olderFailed = signal(false);
  let fullHistoryGeneration = 0;
  let optionRefreshGeneration = 0;
  let historyRequest: { pending: boolean } | null = null;
  const invalidateFullHistory = () => {
    ++fullHistoryGeneration;
    const pending = historyRequest?.pending === true;
    historyRequest = null;
    return pending;
  };
  const invalidateHistory = () => {
    ++optionRefreshGeneration;
    return invalidateFullHistory();
  };
  let historyEpoch = 0;
  let conversationEpoch = 0;
  let olderRequest = 0;
  let detailRequest = 0;
  let liveRevision = 0;
  let planGeneration = 0;
  let stopPlan: (() => void) | undefined;
  let childRequest: { refresh: boolean } | null = null;
  let childNavigation = 0;
  const detailOwners = new Map<string, number>();
  const resetWindowRequests = () => {
    ++historyEpoch;
    ++olderRequest;
    detailOwners.clear();
    loadingOlder.set(false);
    olderFailed.set(false);
  };

  const authors = new Map<string, string>();
  const rememberAuthors = (messages: History["messages"]) => {
    const occurrences = new Map<string, number>();
    for (const message of messages) {
      if (message.role !== "assistant") continue;
      const base = `history/${message.run_id ?? ""}/assistant/${message.timestamp ?? ""}`;
      const index = occurrences.get(base) ?? 0;
      occurrences.set(base, index + 1);
      const id = message.author_agent_id;
      for (const key of [`${base}/${index}`, ...(message.message_id ? [`history/id/${message.message_id}`] : [])]) {
        if (typeof id === "string" && id.trim()) authors.set(key, id);
        else authors.delete(key);
      }
    }
  };
  const upsert = (row: ChatRow) => {
    const author = authors.get(row.key);
    if (author && row.kind === "text" && row.role === "assistant") row = { ...row, author_agent_id: author };
    const current = rows.get(row.key);
    if (current) current.set(row);
    else rows.set(row.key, signal(row));
  };
  const runState = (state: RunState) => {
    if (state.activeRun && requestWindow()?.run !== state.activeRun) requestWindow.set(null);
    if (state.activeRun) latestRun.set(state.activeRun);
    if (activeRun() !== state.activeRun) {
      contextProgress.update(endContextProgress);
    }
    activeRun.set(state.activeRun);
    missingPrefix.set(state.missingPrefix);
    unconfirmed.set(state.unconfirmed);
    droppedUnconfirmed.set(state.droppedUnconfirmed);
    canResume.set(state.canResume);
  };
  const replace = (snapshot: Snapshot) => {
    const { rows: committed, visibleOrder, groups: snapshotGroups, limited: detailLimited, unconfirmedRuns: _, ...state } = snapshot;
    const next = committed.map((row) => {
      upsert(row);
      return row.key;
    });
    const retained = new Set(next);
    for (const key of rows.keys()) if (!retained.has(key)) rows.delete(key);
    batch(() => {
      scrolling.set(state);
      keys.set(next);
      updateGroups([...groups.keys()], snapshotGroups);
      visibleKeys.set(visibleOrder);
      runState(state);
      limited.set(detailLimited);
    });
  };
  const report = (failure: unknown) => {
    const error = failure as Error;
    if (error.message !== "disposed") notice.set(error.message);
  };
  const planEvent = (generation: number, event: object) =>
    model.acceptPlanEvent(generation, event) as PlanPatch | null;
  const releasePlan = (kind: "deleted" | "disconnected") => {
    stopPlan?.();
    stopPlan = undefined;
    planEvent(planGeneration, { kind });
    ++planGeneration;
  };
  cleanup(() => releasePlan("disconnected"));
  const renderPlan = (patch: PlanPatch | null) => {
    if (!patch || patch.plan === undefined) return;
    const next = patch as Plan;
    if (!next.plan && !next.planRetry) {
      planExpanded.set(false);
      taskIndex = 0;
    }
    plan.set(next.plan || next.planRetry ? next : null);
  };
  const acceptPlan = (generation: number, event: object) => {
    if (!sdk.active() || generation !== planGeneration) return;
    const patch = planEvent(generation, event);
    renderPlan(patch);
    if (patch?.planRequest) void correctPlan(generation, patch.planRequest);
  };
  const finishPlanRead = (generation: number, request: number, history: History) => {
    const { session_key, plan_stamp, plan } = history;
    const data = { session_key, plan_stamp, ...(plan === undefined ? {} : { plan }) };
    acceptPlan(generation, { kind: "history", request, data });
  };
  async function correctPlan(generation: number, request: number) {
    const key = sessionKey();
    const room = roomProjectId();
    try {
      const history = await sdk.refreshSession("chat.history", {
        session_key: key, limit: 1, ...(room ? { room_project_id: room } : {}),
      }).result as History;
      finishPlanRead(generation, request, history);
    } catch (failure) {
      if (!sdk.active() || generation !== planGeneration || !key) return;
      const patch = planEvent(generation, { kind: "failed", request });
      if (!patch) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) denyHistory(key);
      else renderPlan(patch);
    }
  }
  const retryPlan = () => acceptPlan(planGeneration, { kind: "lost" });
  const startPlanRead = (key: string) => {
    if (stopPlan) return planEvent(planGeneration, { kind: "read" })?.planRequest;
    const generation = ++planGeneration;
    stopPlan = sdk.on("chat.plan.changed", ({ topic, data }) => {
      if (topic === "chat.plan.changed" && sessionKey() === key) acceptPlan(generation, { kind: "change", data });
    });
    return planEvent(generation, { kind: "bind", session_key: key, live: sdk.connection().live_events === true })?.planRequest;
  };
  const clearActivity = () => {
    childRequest = null;
    planExpanded.set(false);
    plan.set(null);
    children.set([]);
  };
  const loadChildren = async (key: string) => {
    if (childRequest) {
      childRequest.refresh = true;
      return;
    }
    const owner = { refresh: false };
    childRequest = owner;
    const request = model.beginChildSnapshot();
    let retry = false;
    try {
      const result = await sdk.invoke("subagent.tree", { root_session: key });
      if (!sdk.active() || key !== sessionKey() || childRequest !== owner) return;
      const activity = model.mergeChildSnapshot(request, result) as ChildActivity | null;
      if (activity) {
        children.set(activity.nodes);
        retry = activity.refresh;
      }
    } catch (failure) {
      if (childRequest === owner && failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) children.set([]);
    } finally {
      if (childRequest === owner) {
        childRequest = null;
        if ((retry || owner.refresh) && sdk.active() && key === sessionKey()) void loadChildren(key);
      }
    }
  };
  const denyHistory = (key: string) => {
    exporting.set(null);
    ++childNavigation;
    sdk.rememberObservation(null);
    releasePlan("deleted");
    model.reset(key);
    projectScope.set(null);
    binding.set(null);
    authors.clear();
    optionSource = "pending";
    batch(() => {
      clearActivity();
      sessionMode.set(null);
      fixedMode.set(null);
      modeRoute.set(null);
      latestRun.set(null);
      sessionTier.set(null);
      draftTier.set(null);
      tierPickerOpen.set(false);
      occupancy.set(null);
      contextProgress.set(null);
      requestWindow.set(null);
      turnTokens.set(null);
      waitingForAdmission.set(true);
      historyReady.set(false);
      resetWindowRequests();
      queuedFollowUps.set([]);
      recoverableDrafts.set([]);
      queueControls.set(false);
      rows.clear();
      keys.set([]);
      resetGroups();
      scrolling.set(NO_SCROLLBACK);
      runState({ activeRun: null, missingPrefix: false, unconfirmed: false, droppedUnconfirmed: false, canResume: false });
      limited.set(false);
      showContext.set(false);
      resetWorkspace();
      thoughtTarget.set(null);
      setFullscreen(null);
    });
    props.projectRoom?.unavailable();
  };

  const loadDetails = async (key: string, messages: NonNullable<History["messages"]>, fromTail: boolean) => {
    const runIds = [...new Set([...messages].reverse().filter((message) => message.role === "assistant")
      .map((message) => message.run_id)
      .filter((id): id is string => typeof id === "string" && id.length > 0))].reverse();
    const eligible = runIds.filter((id) => fromTail || !detailOwners.has(id));
    const requested = eligible.slice(-DETAIL_RUN_LIMIT);
    const skipped = eligible.slice(0, -DETAIL_RUN_LIMIT).filter((id) => !detailOwners.has(id));
    if (skipped.length > 0) replace(model.applyHistoryDetails(skipped, null) as Snapshot);
    if (requested.length === 0) return;
    const epoch = historyEpoch;
    const owner = ++detailRequest;
    for (const run of requested) detailOwners.set(run, owner);
    let details: unknown = null;
    try {
      details = await sdk.invoke("chat.transcript_details", { session_key: key, run_ids: requested });
    } catch {
      // Scoped replay can fail or be unavailable on an older Core. Prose is already visible.
    }
    if (!sdk.active() || key !== sessionKey() || epoch !== historyEpoch) return;
    const current = requested.filter((id) => detailOwners.get(id) === owner);
    if (current.length > 0) replace(model.applyHistoryDetails(current, details) as Snapshot);
  };

  const readLatestHistory = async (key: string, room: string | null, cursor: string | null) => {
    const history = (await sdk.invoke("chat.history", {
      session_key: key, limit: HISTORY_LIMIT, scrollback: {}, context_progress: true,
      ...(room ? { room_project_id: room } : {}),
      run_observation: cursor ? { cursor } : {},
    })) as History;
    if (history?.session_key !== key || !Array.isArray(history.messages)) throw new Error("Unable to read conversation history.");
    return history;
  };

  const workflowRevision = signal(0);
  const load = async (terminalRun?: string, preparedHistory?: History, correction?: number) => {
    const key = sessionKey();
    if (!key) return;
    if (settling()) {
      if (correction) void correctPlan(planGeneration, correction);
      return;
    }
    const deferred = !preparedHistory && deferredSessionOptionRefresh?.run &&
      (terminalRun === deferredSessionOptionRefresh.run || recovering()) ? deferredSessionOptionRefresh : null;
    if (deferred || recovering()) thinking.refresh();
    const request = { pending: true };
    historyRequest = request;
    outcome.set(null);
    const optionRequest = ++sessionOptionRead;
    if (firstMode && firstMode.key === key && firstMode.run === terminalRun) firstMode.terminalRead ??= optionRequest;
    const revision = liveRevision;
    const progressAtRead = contextProgress();
    const currentQueueRevision = queueRevision;
    const currentRecoveryRevision = recoveryRevision;
    const planRequest = correction ?? startPlanRead(key);
    const generation = planGeneration;
    const readGeneration = fullHistoryGeneration;
    const valid = () => sdk.active() && readGeneration === fullHistoryGeneration && key === sessionKey();
    const current = () => valid() && request === historyRequest;
    if (recovering()) historyError.set(null);
    try {
      const room = roomProjectId();
      const position = sdk.observationPosition();
      const cursor = !preparedHistory && position?.target === key ? position.cursor : null;
      let history = preparedHistory ?? await readLatestHistory(key, room, cursor);
      if (cursor && current() && history.run_observation?.status === "resync_required") {
        sdk.rememberObservation(null);
        history = await readLatestHistory(key, room, null);
      }
      if (planRequest) finishPlanRead(generation, planRequest, history);
      if (!valid()) return;
      const confirmed = readAgentBinding(history.session?.agent_binding);
      observeRun(history);
      if (!observeBinding(confirmed)) {
        if (confirmed?.revision === knownBinding?.revision) throw new Error("Mismatched chat agent binding");
        return;
      }
      if (!current() || settling()) {
        if (!refreshChangedBinding(confirmed)) applyModeAndTier(history, optionRequest);
        return;
      }
      const messages = history.messages;
      const previous = binding();
      const change = agentChange();
      const prompt = messages.findLast(row => row.role === "user");
      const reply = messages.findLast(row => row.role === "assistant");
      const committedPrompt = prompt?.run_id && prompt.run_id === reply?.run_id && typeof prompt.content === "string"
        ? { run: prompt.run_id, text: prompt.content } : null;
      const observation = history.run_observation;
      const observed = observation?.status === "snapshot" || observation?.status === "changes" ? observation : undefined;
      const snapshot = model.replaceHistory({
        ...history,
        live_status_stale: liveRevision !== revision,
      }, null) as Snapshot | null;
      if (!snapshot) throw new Error("Unable to read conversation history.");
      latestHistoryRead = optionRequest;
      sdk.rememberObservation(typeof observed?.cursor === "string" ? { target: key, cursor: observed.cursor } : null);
      if (snapshot.scrollbackReset) { resetWindowRequests(); authors.clear(); }
      rememberAuthors(messages);
      batch(() => {
        const agent = confirmed?.agent_id ?? history.session?.agent_id;
        sessionAgent.set(typeof agent === "string" && agent.trim() ? agent : null);
        if (change?.state !== "switching") {
          reconcileDraftTarget(draftTarget() ?? previous, confirmed);
          if (confirmed) binding.set(confirmed);
          if (confirmed && change?.state === "checking") agentChange.set({ state: "failed", reason: change.reason });
        }
        if (history.session && typeof history.session === "object") {
          applyModeAndTier(history, optionRequest);
        } else if (optionRequest === sessionOptionRead) modeRoute.set(null);
        if (!snapshot.activeRun && liveRevision === revision && !snapshot.unconfirmedRuns.length) {
          // A failed text-only turn may leave no message with its run ID.
          latestRun.set(terminalRun ?? history.session?.last_run?.run_id ?? messages.findLast(row => row.run_id)?.run_id ?? null);
        }
        lastCommittedPrompt.set(committedPrompt);
        if (queueRevision === currentQueueRevision) queuedFollowUps.set(history.pending ?? []);
        if (recoveryRevision === currentRecoveryRevision) {
          recoverableDrafts.set(Array.isArray(history.recoverable_drafts) ? history.recoverable_drafts.filter(isRecoverableDraft) : []);
        }
        if (history.queue_controls !== undefined) queueControls.set(history.queue_controls === true);
        const projectId = history.session?.project_id ?? room;
        projectScope.set(projectId ? { key, id: projectId } : null);
        if (liveRevision === revision) {
          const measured = messages.findLast((row) =>
            row.role === "assistant" && row.context_window !== undefined && row.context_window > 0);
          if (measured) occupancy.set(model.contextOccupancy(measured, true) as Occupancy | null);
          turnTokens.set(messages.findLast(row => row.role === "assistant" && row.total_tokens != null)?.total_tokens ?? null);
        }
        const recovered = !historyReady() || recovering();
        historyReady.set(true);
        waitingForAdmission.set(false);
        historyError.set(null);
        recovering.set(false);
        replace(snapshot);
        contextProgress.update((prior) => restoreContextProgress(prior, history.context_progress, key, progressAtRead));
        const terminal = liveRevision === revision ? readOutcome(history.outcome) : null;
        if (terminal) {
          const row = snapshot.rows.find((row) => row.kind === "text" && row.settled_run_id === terminal.result.run_id && row.text.trim());
          if (row || history.outcome_without_reply === true) {
            outcome.set({ ...terminal, row: row?.key ?? null });
          }
        }
        if (recovered) {
          flushReveal();
          void loadChildren(key);
        }
      });
      if (deferred && deferred === deferredSessionOptionRefresh && history.session) deferredSessionOptionRefresh = null;
      flushSessionOptionRefresh();
      void loadDetails(key, messages, true);
      // A live terminal or a committed finish marker can arrive before the projected row.
      if ((terminalRun && snapshot.unconfirmedRuns.includes(terminalRun)) ||
          (observed?.status === "changes" && Array.isArray(observed.markers) && observed.markers.some((marker) =>
            marker?.phase === "finished" && snapshot.unconfirmedRuns.includes(marker.run_id)))) {
        setTimeout(() => { if (current()) void load(); }, COMMIT_REREAD_MS);
      }
    } catch (failure) {
      if (planRequest) acceptPlan(generation, { kind: "failed", request: planRequest });
      if (current()) {
        if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) denyHistory(key);
        historyError.set((failure as Error).message);
      }
    } finally {
      request.pending = false;
      if (current()) loading.set(false);
    }
  };

  const loadOlder = async () => {
    const key = sessionKey();
    const before = scrolling().nextBefore;
    if (!key || !before || loadingOlder() || waitingForAdmission()) return;
    const request = ++olderRequest;
    const current = () => sdk.active() && request === olderRequest && key === sessionKey();
    loadingOlder.set(true);
    olderFailed.set(false);
    try {
      const room = roomProjectId();
      const history = (await sdk.invoke("chat.history", {
        session_key: key, limit: HISTORY_LIMIT, scrollback: { before },
        ...(room ? { room_project_id: room } : {}),
      })) as History;
      if (!current() || before !== scrolling().nextBefore) return;
      if (history?.session_key !== key || !Array.isArray(history.messages)) throw new Error("Invalid history page");
      const snapshot = model.prependHistory(history, before) as Snapshot | null;
      if (!snapshot) throw new Error("Unmatched history page");
      rememberAuthors(history.messages);
      replace(snapshot);
      if (!snapshot.needsLatest) void loadDetails(key, history.messages, false);
    } catch (failure) {
      if (!current() || before !== scrolling().nextBefore) return;
      olderFailed.set(true);
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        invalidateHistory();
        denyHistory(key);
        historyError.set(failure.message);
      }
    } finally {
      if (current()) loadingOlder.set(false);
    }
  };

  const apply = (patch: Patch, live = false) => {
    if (live && patch.appendOrder.length > 0) {
      const newRows = patch.appendOrder.filter((key) => !rows.has(key)).length;
      if (newRows > 0) liveArrivals.update((count) => count + newRows);
    }
    for (const row of patch.upsert) upsert(row);
    for (const key of patch.remove) rows.delete(key);
    if (patch.remove.length || patch.appendOrder.length) {
      const removed = new Set(patch.remove);
      keys.update((prior) => {
        const next = prior.filter((key) => !removed.has(key));
        const before = patch.insertBefore === undefined ? -1 : next.indexOf(patch.insertBefore);
        const after = patch.insertAfter === undefined ? -1 : next.indexOf(patch.insertAfter);
        const insertAt = before >= 0 ? before : after >= 0 ? after + 1 : next.length;
        next.splice(insertAt, 0, ...patch.appendOrder);
        return next;
      });
    }
    updateGroups(patch.groupRemove, patch.groupUpsert);
    if (patch.visibleSplices.length > 0) {
      visibleKeys.update((prior) => {
        let next = prior.slice();
        for (const splice of patch.visibleSplices) {
          if (splice.remove.length > 0) {
            const removed = new Set(splice.remove);
            next = next.filter((key) => !removed.has(key));
          }
          const at = splice.before === undefined ? -1 : next.indexOf(splice.before);
          if (at === -1) next.push(...splice.insert);
          else next.splice(at, 0, ...splice.insert);
        }
        return next;
      });
    }
    runState(patch);
    renderPlan(patch);
    if (patch.error) notice.set(`The reply failed: ${patch.error}`);
    if (patch.reconcile) void load(patch.terminalRun, undefined, patch.planRequest);
  };

  function revealCanvas(event: CanvasReveal) {
    if (!sdk.active() || !sessionKey() || (event.session && event.session !== sessionKey()) || !historyReady() ||
        recovering() || waitingForAdmission() || fullscreen() || team() || thoughtTarget() ||
        (lastCanvasEvent?.run === event.run && lastCanvasEvent.seq >= event.seq)) return;
    lastCanvasEvent = event;
    workbench.offerResource({ kind: "canvas", session: sessionKey()!, id: event.id }, event.run);
  }

  const onStream = (event: PanelEvent) => {
    const data = event.data as { run_id?: string; session_key?: string; seq?: number; ahead?: number; error_code?: string; error?: string; summary?: { total_tokens?: number; token_breakdown?: object }; event?: {
      kind?: string; progress?: unknown; call?: { tool_name?: string; tool_id?: unknown }; result?: { Success?: { output?: unknown } };
    } } | undefined;
    const run = activeRun();
    if (event.topic === "stream.session_receipt_changed" && data?.session_key === sessionKey()) {
      if (outcome() && !activeRun()) void load();
      return;
    }
    const terminal = event.topic === "stream.run_complete";
    const failed = event.topic === "stream.run_error";
    const queued = queuedFollowUps().find((entry) => entry.run_id === data?.run_id);
    const admitted = (queued || submittingFollowUp) && event.topic === "stream.run_accepted" && data?.session_key === sessionKey();
    if (data?.run_id && data.session_key === sessionKey() && event.topic === "stream.run_queued" && typeof data.ahead === "number") {
      const entry = { ...queued, run_id: data.run_id, ahead: data.ahead };
      ++queueRevision;
      queuedFollowUps.update((entries) => [...entries.filter((item) => item.run_id !== entry.run_id), entry]
        .sort((left, right) => left.ahead - right.ahead));
    } else if (queued && (admitted || terminal || failed)) {
      ++queueRevision;
      queuedFollowUps.update((entries) => entries.filter((entry) => entry !== queued));
      if (failed && data?.error_code !== "CANCELLED" && data?.run_id !== run && queued.owned) {
        notice.set(data?.error ?? (chinese() ? "队列消息发送失败。" : "A queued message failed."));
      }
    }
    const halt = terminal && data?.summary ? model.haltLabel(data.summary) ?? null : null;
    if (event.topic === "stream.agent_trace" && data?.run_id && data.event?.kind === "tool_call_completed" &&
        data.event.call?.tool_name === "canvas" && typeof data.seq === "number" && Number.isSafeInteger(data.seq) &&
        (data.run_id === run || pendingSendEvents) && (!data.session_key || !sessionKey() || data.session_key === sessionKey())) {
      let output = data.event.result?.Success?.output;
      if (typeof output === "string") {
        try { output = JSON.parse(output) as unknown; } catch { output = null; }
      }
      const { action, canvas_id: canvasId } = (output ?? {}) as { action?: unknown; canvas_id?: unknown };
      if ((action === "create" || action === "apply" || action === "insert_image" || action === "insert_html") &&
          typeof canvasId === "string" && canvasId.trim()) {
        const canvas = { run: data.run_id, session: data.session_key, seq: data.seq, id: canvasId };
        if (data.run_id === run) revealCanvas(canvas);
        else if ((pendingSendEvents?.get(canvas.run)?.canvas?.seq ?? -1) < canvas.seq) {
          holdSendEvent(canvas.run, { canvas });
        }
      }
    }
    if (event.topic === "stream.agent_trace" && data?.event?.kind === "context_progress" && data.run_id) {
      if (data.run_id === run) {
        if (!recovering() && sessionKey()) requestWindow.update((prior) => acceptRequestWindow(prior, data, sessionKey(), run));
        contextProgress.update((prior) => acceptContextProgress(prior, data, sessionKey() ?? "", run, recovering()));
      } else if (pendingSendEvents && !recovering()) {
        const window = acceptRequestWindow(pendingSendEvents.get(data.run_id)?.window ?? null, data, sessionKey(), data.run_id);
        if (window) holdSendEvent(data.run_id, { window });
        const context = pendingContextFrame(pendingSendEvents.get(data.run_id)?.context, data, sessionKey());
        if (context) holdSendEvent(data.run_id, { context });
      }
    }
    if (run && data?.run_id === run) {
      if (terminal) {
        companionComplete.set(true);
        haltLabel.set(halt);
        const total = data.summary?.total_tokens;
        turnTokens.set(typeof total === "number" && (total > 0 || data.summary?.token_breakdown) ? total : null);
      }
      if (terminal || failed) contextProgress.update(endContextProgress);
      if (event.topic === "stream.agent_trace" && data.event?.kind === "provider_usage") {
        const percentage = model.cachePercentage(data.event);
        if (percentage != null) cachePercentage.set(percentage);
      }
      const measurement = terminal ? data.summary : event.topic === "stream.context_gauge" ? data : undefined;
      if (measurement) {
        const next = model.contextOccupancy(measurement, terminal) as Occupancy | null;
        if (next) occupancy.set(next);
      }
    }
    if (event.topic === "stream.run_accepted" && !admitted) return;
    if (admitted || (run && data?.run_id === run)) ++liveRevision;
    const patch = model.accept({ ...event, nowMs: Date.now() }) as Patch;
    batch(() => {
      if ((failed || halt !== null) && data?.run_id && data.run_id === settling()?.run) flushReveal();
      if (run && patch.terminalRun === run) {
        const key = keys().at(-1);
        if (key && !failed && halt === null && revealPhase(key) === "live" && pendingReveals.has(key)) settling.set({ key, run });
        else flushReveal();
      }
      apply(patch, true);
      if (event.topic === "stream.chat_tool" && run && data?.run_id === run) {
        const delta = data as { tool_call_id?: string; change?: { kind?: string } };
        if (delta.change?.kind === "working" && delta.tool_call_id) {
          const entry = rows.get(`tool/${run}/${delta.tool_call_id}`);
          const row = entry?.();
          if (entry && row?.kind === "tool" && row.status === "running" && !row.working) {
            entry.set({ ...row, working: true });
          }
        }
      }
      if (admitted) {
        haltLabel.set(null);
        companionComplete.set(false);
        if (settling()) flushReveal();
        else void load();
      }
    });
  };
  sdk.on("stream.", onStream);
  cleanup(sdk.on("run.subagent_tree", ({ data }) => {
    const key = sessionKey();
    if (!key || waitingForAdmission()) return;
    const activity = model.acceptChildEvent(data) as ChildActivity | null;
    if (activity) {
      children.set(activity.nodes);
      if (activity.refresh) void loadChildren(key);
    }
  }));
  sdk.on("approval.", ({ data }) => {
    const session = (data as { session_key?: string } | null)?.session_key;
    if (!session || session === sessionKey()) flushReveal();
  });
  sdk.on("connection.", (event) => {
    if (sessionKey() && (event.topic === "connection.warning" || event.topic === "connection.stale")) {
      childRequest = null;
      ++childNavigation;
      invalidateHistory();
      ++discovery;
      recovering.set(true);
      workbench.invalidateOffers();
      pendingSendEvents?.forEach((events) => { delete events.canvas; delete events.context; delete events.window; });
      requestWindow.update((prior) => prior && { ...prior, omitted: [] });
      contextProgress.update(interruptContextProgress);
      queueControls.set(false);
      void refreshTitle();
      flushReveal();
      apply(model.interrupt() as Patch);
      const correction = planEvent(planGeneration, { kind: "lost" });
      void load(undefined, undefined, correction?.planRequest);
    }
  });
  void load();
  let observedSend: { key: string | null; unknown: boolean } | null = null;
  effect(() => {
    const key = sessionKey();
    const unknown = sdk.chatSendUnknown(key);
    const previous = observedSend;
    observedSend = { key, unknown };
    if (key && previous?.key === key && !previous.unknown && unknown) untracked(() => void load());
  });

  const canChangeConversation = () => !composing && !savingSessionOption() && !attachments.picking();
  const switchConversation = (key: string | null, force = false,
    { name = null, preparedHistory, restoreDraft, fresh }: { name?: string | null; preparedHistory?: History; restoreDraft?: string; fresh?: boolean } = {},
  ) => {
    if ((!force && !canChangeConversation()) || (key !== null && key === sessionKey()) || !sdk.rememberChat(key)) return false;
    ++conversationEpoch;
    exporting.set(null);
    submittingFollowUp = false;
    ++childNavigation;
    closeVoice();
    conversationActionsOpen.set(false);
    confirmingClear.set(false);
    deferredSessionOptionRefresh = null;
    tierPickerOpen.set(false);
    const previous = sessionKey();
    if (previous !== key) rememberComposer(previous);
    if (props.desktop && previous !== null && previous !== key) {
      const tier = draftTier();
      if (!force && (draft() || attachments.files().length)) {
        desktopDrafts.set(previous, {
          mode: sessionMode(), tier: tier && !tier.submitted ? tier.value : null, firstTurn: pendingFirstTurn(),
        });
      } else {
        desktopDrafts.delete(previous);
      }
    }
    const changedDraft = key === null && sdk.newChatDraft(restoreDraft, fresh);
    const retained = fresh ? null : sdk.chatComposer(key);
    const sessionDraft = key === null ? undefined : desktopDrafts.get(key);
    const restored = key === null ? retained?.firstTurn : sessionDraft;
    if (key !== null) desktopDrafts.delete(key);
    companionComplete.set(false);
    composing = false;
    resetWorkspace();
    invalidateHistory();
    ++titleRequest;
    firstMode = null;
    optionSource = sessionDraft?.firstTurn ? "firstTurn" : "pending";
    releasePlan("deleted");
    model.reset(key ?? "");
    batch(() => {
      clearActivity();
      resetWindowRequests();
      scrolling.set(NO_SCROLLBACK);
      sessionKey.set(key);
      if (changedDraft || fresh) draftSelection.update(value => value + 1);
      sessionAgent.set(null);
      knownBinding = null;
      binding.set(null);
      draftTarget.set(retained?.binding ?? null);
      agentChange.set(null);
      mention.track(null);
      mention.dismiss();
      authors.clear();
      initialDirectory.set(retained?.firstTurn?.directory ?? null);
      attachments.replace((retained?.files as DraftFile[] | undefined) ?? []);
      sessionTitle.set(name);
      settling.set(null);
      immediateRow.set(null);
      occupancy.set(null);
      contextProgress.set(null);
      requestWindow.set(null);
      turnTokens.set(null);
      cachePercentage.set(null);
      haltLabel.set(null);
      queuedFollowUps.set([]);
      recoverableDrafts.set([]);
      queueControls.set(false);
      roomProjectId.set(null);
      rows.clear();
      keys.set([]);
      resetGroups();
      loading.set(key !== null);
      outcome.set(null);
      historyReady.set(key === null);
      waitingForAdmission.set(key !== null);
      historyError.set(null);
      recovering.set(false);
      savingSessionOption.set(false);
      runState({ activeRun: null, missingPrefix: false, unconfirmed: false, droppedUnconfirmed: false, canResume: false });
      limited.set(false);
      notice.set(null);
      retryProvenance.set(null);
      lastCommittedPrompt.set(null);
      modeHelp.set(null);
      selectedCommand = retained?.selectedCommand ?? null;
      draft.set(retained?.text ?? "");
      selectedModel.set(null);
      if (key === null) newChatAgent.set(retained?.firstTurn?.agent ?? (desktopHost ? "main" : null));
      sessionMode.set(restored?.mode ?? null);
      fixedMode.set(null);
      modeRoute.set(null);
      latestRun.set(null);
      sessionTier.set(null);
      draftTier.set(restored?.tier ? { value: restored.tier, submitted: false } : null);
      showContext.set(false);
      thoughtTarget.set(null);
      setFullscreen(null);
    });
    if (key !== null) {
      void load(undefined, preparedHistory);
      if (name === null) void refreshTitle();
    }
    focusComposer();
    return true;
  };

  async function refreshTitle(checkDeletion = false) {
    const key = sessionKey();
    if (!key) return;
    const epoch = conversationEpoch;
    const request = ++titleRequest;
    try {
      const result = await sdk.refreshSession("sessions.list").result as { sessions?: SessionRow[] } | null;
      if (!sdk.active() || epoch !== conversationEpoch || key !== sessionKey() ||
          request !== titleRequest || !Array.isArray(result?.sessions)) return;
      if (result.sessions.some((row) => typeof row?.key !== "string" || row.key.length === 0)) return;
      const row = result.sessions.find((session) => session.key === key);
      if (row) sessionTitle.set(title(row));
      else if (checkDeletion && switchConversation(null, true)) notice.set("This conversation was deleted in another window.");
    } catch {
      // A failed read cannot confirm a rename or deletion.
    }
  }

  const openChild = async (key: string) => {
    const root = sessionKey();
    if (!root || root === key || !canChangeConversation()) return;
    const request = ++childNavigation;
    const parentDraft = draft();
    const parentFiles = attachments.files();
    const current = () => sdk.active() && request === childNavigation && root === sessionKey() &&
      parentDraft === draft() && parentFiles === attachments.files();
    let changed = false;
    const stop = sdk.on("chat.plan.changed", ({ data }) => {
      if ((data as { session_key?: string } | null)?.session_key === key) changed = true;
    });
    try {
      const history = await readLatestHistory(key, null, null);
      if (current() && switchConversation(key, false, { preparedHistory: history }) && changed) retryPlan();
    } catch {
      if (current()) notice.set("Subagent history is unavailable.");
    } finally {
      stop();
    }
  };

  const refreshSessionOptions = (key: string) => {
    if (key !== sessionKey() || !historyReady() || historyFailed()) return;
    const request = ++sessionOptionRead;
    const generation = optionRefreshGeneration;
    const room = roomProjectId();
    const params = { session_key: key, limit: 1, ...(room ? { room_project_id: room } : {}) };
    const needed = () => generation === optionRefreshGeneration && key === sessionKey() && request >= latestHistoryRead;
    const read = historyRequest?.pending ? sdk.invoke("chat.history", params) : sdk.refreshSession("chat.history", params, needed).result;
    void read.then((raw) => {
      const history = raw as History;
      if (!sdk.active() || generation !== optionRefreshGeneration || key !== sessionKey() || historyFailed() ||
        history?.session_key !== key) return;
      const confirmed = readAgentBinding(history.session?.agent_binding);
      observeRun(history);
      if (!observeBinding(confirmed) || refreshChangedBinding(confirmed)) return;
      applyModeAndTier(history, request);
      const terminal = readOutcome(history.outcome);
      if (request === sessionOptionRead && terminal && !activeRun() && !settling() && !sending()) {
        const shown = outcome()?.result;
        if (!shown || shown.generation !== terminal.result.generation || shown.run_id !== terminal.result.run_id || shown.seq !== terminal.result.seq) {
          void load();
          return;
        }
      }
    }).catch(() => { /* Attach or the next update retries the read. */ });
  };

  const localRun = () => {
    const run = activeRun() ?? settling()?.run;
    return run && run === retryProvenance()?.run ? run : null;
  };
  const flushSessionOptionRefresh = () => {
    if (!historyReady() || savingSessionOption() || !deferredSessionOptionRefresh) return;
    const { key, epoch, run } = deferredSessionOptionRefresh;
    if (run && run === localRun()) return;
    deferredSessionOptionRefresh = null;
    if (epoch !== conversationEpoch) return;
    if (run) thinking.refresh();
    refreshSessionOptions(key);
  };
  const stopSessionUpdates = sdk.on("stream.session_updated", ({ data }) => {
    const update = data as { session_key?: unknown; origin_run_id?: unknown; origin_channel?: unknown } | null;
    const key = sessionKey();
    if (!key || update?.session_key !== key) return;
    const run = localRun();
    const local = run && update.origin_run_id === run && !firstMode && !draftTier()?.submitted;
    if (!local) thinking.refresh();
    // The projector publishes the live mode route with a run ID and no channel.
    else if (!update.origin_channel) refreshSessionOptions(key);
    if (!local || !deferredSessionOptionRefresh) {
      deferredSessionOptionRefresh = { key, epoch: conversationEpoch, run: local ? run : undefined };
    }
    if (!update.origin_run_id && !roomProjectId()) void refreshTitle(true);
    flushSessionOptionRefresh();
  });
  cleanup(stopSessionUpdates);
  if (sessionTitle() === null) void refreshTitle();

  const selectSessionOption = async (field: "session_mode" | "exec_tier", value: string | null) => {
    if (sending() || savingSessionOption() || activeRun() || waitingForAdmission() || recovering() ||
      (field === "session_mode" && fixedMode())) return false;
    const option = { session_mode: sessionMode, exec_tier: sessionTier }[field];
    const key = sessionKey();
    if (!key || optionSource !== "session") {
      if (field === "exec_tier") draftTier.set(value === null ? null : { value, submitted: false });
      else option.set(value);
      return true;
    }
    appliedOptionRead = ++sessionOptionRead;
    const epoch = conversationEpoch;
    const current = () => sdk.active() && key === sessionKey() && epoch === conversationEpoch;
    savingSessionOption.set(true);
    notice.set(null);
    try {
      const result = await sdk.invoke("sessions.patch", {
        session_key: key, metadata: { [field]: value },
      }) as { updated?: boolean; session_key?: string } | null;
      if (!current()) return false;
      if (result?.updated !== true || result.session_key !== key) throw new Error();
      deferredSessionOptionRefresh = null;
      await load();
      if (!current()) return false;
      if (historyFailed() || option() !== value) throw new Error();
      return true;
    } catch (failure) {
      if (current()) {
        const label = { session_mode: "mode", exec_tier: "execution permissions" }[field];
        const message = failure instanceof RpcError && failure.code === SESSION_BUSY
          ? failure.message : `Could not confirm the conversation’s ${label}.`;
        if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
          invalidateHistory();
          denyHistory(key);
          historyError.set(message);
        } else notice.set(message);
      }
      return false;
    } finally {
      if (current()) {
        savingSessionOption.set(false);
        flushSessionOptionRefresh();
      }
    }
  };

  // Core owns the mode catalogue: the client offers what Core lists and
  // sends the choice back through the same session-option path.
  let modeCatalogRequest = 0;
  // The catalogue is cached for the completion list, but every command re-reads
  // it so a mode Core adds later is offered and accepted.
  const loadModeCatalog = async (refresh = false): Promise<ModeCatalog | null> => {
    // The open-menu effect writes this signal. A refresh must not subscribe to its own result.
    if (!refresh && modeCatalog()) return modeCatalog();
    const request = ++modeCatalogRequest;
    const revision = defaultModeRevision;
    const response = await readModeCatalog(sdk).catch(() => null);
    if (!sdk.active() || request !== modeCatalogRequest) return null;
    // A session update may have supplied a newer default while the catalogue was in flight.
    const catalog = response && {
      ids: response.modes.map(({ id }) => id),
      defaultId: revision === defaultModeRevision ? response.inherited : inheritedMode(),
    };
    if (catalog) {
      modeCatalog.set(catalog);
      inheritedMode.set(catalog.defaultId);
    }
    return catalog;
  };
  void loadModeCatalog();

  let modeCommandRequest = 0;
  const runModeCommand = async (command: ModeCommand) => {
    const request = ++modeCommandRequest;
    const epoch = conversationEpoch;
    const submittedDraft = draft();
    const isCurrent = () => sdk.active() && request === modeCommandRequest &&
      epoch === conversationEpoch && submittedDraft === draft();
    modeHelp.set(null);
    if (attachments.files().length) {
      notice.set(chinese() ? "请单独提交模式命令，草稿和附件已保留。" : "Submit the mode command on its own. Your draft and attachments were kept.");
      return;
    }
    const fixed = fixedMode();
    if (fixed && command.kind === "select") {
      notice.set(chinese() ? `此会话固定为 ${modeLabel(fixed, true)}模式。` : `This conversation is fixed to ${fixed} mode.`);
      return;
    }
    if (command.kind === "invalid") {
      notice.set(chinese() ? "用法：/mode <id> 或 /mode default" : "Use /mode <id> or /mode default.");
      return;
    }
    const catalog = command.kind === "select" && command.value === "default"
      ? null : await loadModeCatalog(true);
    if (!isCurrent()) return;
    if (command.kind === "help") {
      const ids = catalog?.ids ?? [];
      const current = fixedMode() ?? sessionMode() ?? catalog?.defaultId ?? null;
      modeHelp.set(catalog
        ? `Mode: ${current ? modeLabel(current, chinese()) : (chinese() ? "默认" : "Default")}. ` +
          `${chinese() ? "可用模式" : "Modes"}: ${ids.map((id) => modeLabel(id, chinese())).join(", ") || "—"}. ` +
          (chinese() ? "用法：/mode <id> 或 /mode default" : "Use /mode <id> or /mode default.")
        : (chinese() ? "无法读取模式目录。" : "Could not read the mode catalogue."));
      draft.set("");
      return;
    }
    if (!catalog && command.value !== "default") {
      notice.set(chinese() ? "无法读取模式目录。" : "Could not read the mode catalogue.");
      return;
    }
    const resolved = resolveModeValue(command.value, catalog);
    if (!resolved.ok) {
      notice.set(resolved.error);
      return;
    }
    if (!canSend()) {
      notice.set(chinese() ? "请等待当前操作结束后再切换模式。" : "Wait for the current operation to finish before changing the mode.");
      return;
    }
    // A refused patch keeps the draft, so the user can try again.
    if (await selectSessionOption("session_mode", resolved.value) && isCurrent()) draft.set("");
  };

  const canSubmit = () => !targetBlocked() && sdk.active() && !composing && !sending() && !directory.busy() && !savingSessionOption() && !attachments.picking() &&
    !waitingForAdmission() && !recovering() && !clarification.pending() && !sdk.chatSendUnknown(sessionKey()) &&
    (clearing() === null || clearing() !== sessionKey());
  const hasQueuedWork = () => !!activeRun() || (queueControls() && queuedFollowUps().length > 0);
  const canQueue = () => queueControls() && canSubmit() && hasQueuedWork();
  const canSend = () => canSubmit() && !hasQueuedWork();
  const hasFollowUpDraft = () => !!draft().trim() || attachments.files().length > 0;
  const canForceInsert = () => canQueue() && (hasFollowUpDraft() || queuedFollowUps().some((entry) => entry.owned));

  let draftRevision = 0;
  effect(() => { draft(); sessionKey(); ++draftRevision; appearanceReceipt.set(null); appearanceMenu.set(""); });
  let recoveryDraftRevision = 0;
  effect(() => { draft(); attachments.files(); team(); ++recoveryDraftRevision; });
  const canRecoverDraft = () => historyReady() && !waitingForAdmission() && !team() && !composing &&
    !sending() && !attachments.picking() && !draft() && !attachments.files().length;

  async function acknowledgeDraft(key: string, epoch: number, item: RecoverableDraft) {
    const id = item.recovery_id;
    let idempotencyKey = pendingAcknowledgements().get(id);
    if (!idempotencyKey) {
      idempotencyKey = newIdempotencyKey();
      pendingAcknowledgements.update(entries => new Map(entries).set(id, idempotencyKey!));
    }
    const reply = await sdk.invoke("chat.queue.recovery.ack", {
      session_key: key, recovery_id: id, idempotency_key: idempotencyKey,
    }) as { status?: string } | null;
    if (reply?.status !== "acknowledged") throw new Error("Draft recovery could not be confirmed.");
    if (!sdk.active()) return;
    pendingAcknowledgements.update(entries => {
      const next = new Map(entries);
      next.delete(id);
      return next;
    });
    if (key !== sessionKey() || epoch !== conversationEpoch) return;
    ++recoveryRevision;
    recoverableDrafts.update(items => items.filter(saved => saved.recovery_id !== id));
  }

  async function takeDraft(key: string, epoch: number, revision: number, item: RecoverableDraft) {
    const canApply = () => sdk.active() && key === sessionKey() && epoch === conversationEpoch &&
      revision === recoveryDraftRevision && canRecoverDraft();
    if (!canApply()) return;
    const restored = await recoverDraft(sdk, key, item.recovery_id, item.byte_len);
    if (!canApply()) return;
    batch(() => {
      if (!attachments.restoreEncoded(restored.attachments)) throw new Error(ATTACHMENT_LIMIT_ERROR);
      dismissedCommandDraft.set(null);
      draft.set(restored.message);
    });
    await acknowledgeDraft(key, epoch, item);
    if (sdk.active() && key === sessionKey() && epoch === conversationEpoch) focusComposer();
  }

  async function changeQueuedDraft(entry: QueuedFollowUp, action: QueueAction) {
    const key = sessionKey();
    if (!key || !entry.owned || draftQueueBusy() || !sdk.active() || !historyReady()) return;
    const epoch = conversationEpoch;
    const revision = recoveryDraftRevision;
    const attempt = JSON.stringify([key, entry.run_id, action]);
    const idempotencyKey = withdrawalKeys.get(attempt) ?? newIdempotencyKey();
    if (withdrawalKeys.size >= 64 && !withdrawalKeys.has(attempt)) {
      const oldest = withdrawalKeys.keys().next().value;
      if (oldest !== undefined) withdrawalKeys.delete(oldest);
    }
    withdrawalKeys.set(attempt, idempotencyKey);
    draftQueueBusy.set(true);
    const current = () => sdk.active() && key === sessionKey() && epoch === conversationEpoch;
    try {
      const reply = await sdk.invoke("chat.queue.withdraw", {
        session_key: key, run_id: entry.run_id, action, idempotency_key: idempotencyKey,
      }) as ({ status?: string } & Partial<RecoverableDraft>) | null;
      if (action === "remove" ? reply?.status !== "removed" : reply?.status !== "recoverable") {
        throw new Error(chinese() ? "无法确认排队条目已撤回。" : "Could not confirm the queued draft was withdrawn.");
      }
      const item = { ...reply, run_id: entry.run_id };
      if (action === "edit" && !isRecoverableDraft(item)) throw new Error("Invalid draft recovery receipt.");
      withdrawalKeys.delete(attempt);
      if (!current()) {
        if (sdk.active() && key === sessionKey()) void load();
        return;
      }
      ++queueRevision;
      queuedFollowUps.update(entries => entries.filter(queued => queued.run_id !== entry.run_id));
      if (isRecoverableDraft(item)) {
        ++recoveryRevision;
        recoverableDrafts.update(items => [...items.filter(saved => saved.recovery_id !== item.recovery_id), item]);
        await takeDraft(key, epoch, revision, item);
      }
    } catch (failure) {
      if (current()) {
        report(failure);
        void load();
      }
    } finally {
      if (sdk.active()) draftQueueBusy.set(false);
    }
  }

  async function claimRecoveredDraft(item: RecoverableDraft) {
    const key = sessionKey();
    if (!key || draftQueueBusy() || !sdk.active()) return;
    const epoch = conversationEpoch;
    draftQueueBusy.set(true);
    try {
      if (pendingAcknowledgements().has(item.recovery_id)) await acknowledgeDraft(key, epoch, item);
      else await takeDraft(key, epoch, recoveryDraftRevision, item);
    } catch (failure) {
      if (sdk.active() && key === sessionKey() && epoch === conversationEpoch) report(failure);
    } finally {
      if (sdk.active()) draftQueueBusy.set(false);
    }
  }

  function beginDesignCapture(view: "design" | "browser" = "design") {
    if (!canSend() || !attachments.available() || !designAvailable()) return null;
    const routeRevision = designRouteRevision;
    const revision = draftRevision;
    const epoch = conversationEpoch;
    const navigation = childNavigation;
    const text = draft();
    const files = attachments.files();
    const workspaceVersion = workbench.revision();
    return (capture: DesignCapture) => canSend() && visibleWorkspace() === view && designAvailable() &&
      routeRevision === designRouteRevision && workspaceVersion === workbench.revision() && revision === draftRevision &&
      epoch === conversationEpoch && navigation === childNavigation &&
      text === draft() && files === attachments.files() && attachments.addDesignCapture(capture);
  }

  const selectedModelOverride = (): CatalogSend["model_override"] => {
    const selected = selectedModel();
    return selected ? { kind: "qualified", provider: selected.provider, model: selected.model } : undefined;
  };
  const conversationTurnOptions = (): Record<string, unknown> => {
    const options: Record<string, unknown> = {};
    if (!projectConversation()) {
      const confirmed = binding();
      if (sessionKey() && confirmed) options.expected_revision = confirmed.revision;
      else if (!sessionKey() && newChatAgent()) options.independent_chat = true;
    }
    if (sessionKey() === null && !projectConversation() && initialDirectory()) options.initial_directory = initialDirectory();
    const selected = selectedModelOverride();
    if (selected) options.model_override = selected;
    if (optionSource !== "session") {
      if (sessionMode() !== null) options.mode = sessionMode();
      const tier = draftTier();
      if (tier && !tier.submitted) options.exec_tier = tier.value;
    }
    return options;
  };

  // Keep the original target with the draft. Only the revision belongs on the wire.
  const catalogParams = ({ binding, ...request }: CatalogSend) => ({
    ...request, ...(binding ? { expected_revision: binding.revision } : {}),
  });
  const recoverCatalogSend = async (request: CatalogSend): Promise<CanvasSendResult> => {
    const { session_key: key, idempotency_key: attempt } = request;
    if (!sdk.chatSendUnknown(key, attempt)) return "refused";
    const epoch = conversationEpoch;
    const lease = sdk.acquireChatSend(key, { attempt, text: "", files: [], binding: request.binding ?? null });
    if (!lease) return "refused";
    try {
      // Older Gateways require a string message and cannot dispatch this lookup as a new turn.
      await sdk.sendChat({ ...catalogParams(request), message: { catalog_recovery: request.message } }, lease, request.binding);
    } catch {
      return "unknown";
    }
    // The receipt may name a finished run. Only history can tell us which run is active.
    if (sdk.active() && epoch === conversationEpoch && key === sessionKey()) await load();
    return "sent";
  };

  const sendMessageInternal = async (text: string, canvasAttachments?: CanvasAttachment[], queueMode?: QueueMode, retry?: { receipt?: string; catalogRequest?: CatalogSend }): Promise<CanvasSendResult> => {
    const preserveDraft = retry !== undefined;
    const sendingCanvas = canvasAttachments && !sessionKey() ? workbench.resource() : null;
    const key = sessionKey();
    const interruptRun = queueMode === "force_insert" ? activeRun() : null;
    if (queueMode === "force_insert" && !canForceInsert()) return "refused";
    if (queueMode ? !key || !canQueue() : !canSend()) return "refused";
    const submittedFiles = preserveDraft ? [] : [...attachments.files()];
    const message = canvasAttachments || retry?.catalogRequest ? text : withDesignFeedback(text, submittedFiles);
    if (!message && queueMode !== "force_insert" && !(queueMode === "queue" && submittedFiles.length)) return "refused";
    if (canvasAttachments ? !encodedAttachmentsWithinLimit(canvasAttachments) : !attachmentsWithinLimit(submittedFiles)) {
      notice.set(ATTACHMENT_LIMIT_ERROR);
      return "refused";
    }
    const submittedBinding = retry?.catalogRequest ? retry.catalogRequest.binding ?? null : binding();
    const submittedText = draft();
    const submittedRevision = draftRevision;
    const submittedEpoch = conversationEpoch;
    const lease = sdk.acquireChatSend(key, {
      attempt: retry?.catalogRequest?.idempotency_key,
      text: canvasAttachments ? "" : preserveDraft ? text : submittedText,
      files: canvasAttachments ? [] : submittedFiles,
      binding: desktopHost && key && !projectConversation() ? submittedBinding : null,
    });
    if (!lease) return "refused";
    closeVoice();
    const sendIsStale = () => !sdk.active() || submittedEpoch !== conversationEpoch || key !== sessionKey();
    const params: Record<string, unknown> = retry?.catalogRequest ? catalogParams(retry.catalogRequest) : {
      ...conversationTurnOptions(), ...chatTurnInput(message, retry?.receipt), channel: "gui:chat", stream: true, idempotency_key: newIdempotencyKey(),
    };
    if (key) params.session_key = key;
    else if (params.independent_chat) params.agent_id = newChatAgent();
    if (queueMode) params.queue_mode = queueMode;
    if (interruptRun) params.interrupt_run_id = interruptRun;
    const room = roomProjectId();
    if (room && !retry?.catalogRequest) params.project_id = room;
    ++childNavigation;
    haltLabel.set(null);
    notice.set(null);
    if (canvasAttachments) {
      if (canvasAttachments.length) params.attachments = canvasAttachments;
    } else if (submittedFiles.length) {
      try {
        const directoryUnchanged = directory.guardSubmission();
        const payload = await attachments.payload(submittedFiles);
        if (!attachments.active() || sendIsStale() || submittedRevision !== draftRevision || !directoryUnchanged()) {
          lease.finish("refused");
          return "refused";
        }
        if (!encodedAttachmentsWithinLimit(payload)) {
          notice.set(ATTACHMENT_LIMIT_ERROR);
          lease.finish("refused");
          return "refused";
        }
        params.attachments = payload;
      } catch {
        if (attachments.active() && !sendIsStale()) notice.set("Could not read the selected attachments.");
        lease.finish("refused");
        return "refused";
      }
    }
    let interruptedHistory = invalidateFullHistory();
    loading.set(false);
    if (submittedFiles.length && !canvasAttachments) {
      attachments.replace(attachments.files().filter((file) => !submittedFiles.some((submitted) => submitted.id === file.id)));
    }
    if (!retry?.catalogRequest) lease.clearSubmittedText();
    if (!queueMode) {
      outcome.set(null);
      apply(model.beginSend(message, Date.now()) as Patch);
    }
    if (!canvasAttachments && !preserveDraft) draft.set("");
    pendingSendEvents = new Map();
    try {
      submittingFollowUp = queueMode !== undefined;
      const result = await sdk.sendChat(params, lease, submittedBinding);
      if (sendIsStale()) {
        if (sdk.active() && sessionKey() === result.session_key) void load();
        return "sent";
      }
      if (result.workflow_answer) {
        apply(model.resolveSend(result.session_key, null, Date.now()) as Patch);
        workflowRevision.update(n => n + 1);
        void load();
        return "sent";
      }
      if (!queueMode) retryProvenance.set(retry?.catalogRequest ? null : { session: result.session_key, run: result.run_id, text: message, receipt: result.message_id,
        attachments: submittedFiles.length > 0 || (canvasAttachments?.length ?? 0) > 0 });
      if (!sdk.rememberChat(result.session_key)) return "unknown";
      if (result.agent_binding) confirmBinding(result.agent_binding);
      if (result.queue_controls === true) queueControls.set(true);
      if (queueMode) {
        void load();
        return "sent";
      }
      interruptedHistory = invalidateHistory() || interruptedHistory;
      const reopen = sendingCanvas?.key.kind === "canvas" && sendingCanvas === workbench.resource() && visibleWorkspace() === "canvas";
      if (result.session_key !== sessionKey()) ++conversationEpoch;
      batch(() => {
        if (key === null) {
          initialDirectory.set(null);
          const retained = sdk.chatComposer(result.session_key);
          if (retained) {
            selectedCommand = retained.selectedCommand ?? null;
            draft.set(retained.text);
            attachments.replace(retained.files as DraftFile[]);
          }
        }
        if (key !== result.session_key) { contextProgress.set(null); requestWindow.set(null); }
        sessionKey.set(result.session_key);
        if (typeof params.exec_tier === "string") draftTier.set({ value: params.exec_tier, submitted: true });
      });
      if (typeof params.mode === "string") firstMode = { key: result.session_key, run: result.run_id, value: params.mode };
      if (key !== result.session_key) {
        sessionTitle.set(null);
        void refreshTitle();
        releasePlan("deleted");
        plan.set(null);
        planExpanded.set(false);
      }
      const patch = model.resolveSend(result.session_key, result.run_id, Date.now()) as Patch;
      if (key !== result.session_key && sdk.connection().live_events) {
        const request = startPlanRead(result.session_key);
        if (request) {
          if (patch.reconcile) patch.planRequest = request;
          else void correctPlan(planGeneration, request);
        }
      }
      apply(patch);
      const pending = pendingSendEvents?.get(result.run_id);
      pendingSendEvents = null;
      if (pending?.canvas) revealCanvas(pending.canvas);
      const window = pending?.window;
      if (window && window.run === result.run_id && window.session === result.session_key && !recovering()) {
        requestWindow.update((prior) => prior?.run === window.run && prior.seq >= window.seq ? prior : window);
      }
      const early = pending?.context;
      if (early) {
        contextProgress.update((prior) => {
          const next = acceptContextProgress(prior, early, result.session_key, result.run_id);
          return activeRun() === result.run_id ? next : endContextProgress(next);
        });
      }
      if (reopen) workbench.openResource({ kind: "canvas", session: result.session_key, id: sendingCanvas.key.id });
      followRequest.update((revision) => revision + 1);
      if (key === null) void loadChildren(result.session_key);
      if (recovering()) void load();
      return "sent";
    } catch (failure) {
      if (!sdk.active()) return "unknown";
      if (sendIsStale()) return "refused";
      if (!queueMode) apply(model.resolveSend(key ?? "", null, Date.now()) as Patch);
      if (failure instanceof RpcError && failure.code !== HOST_UNAVAILABLE) {
        if (key && binding() && switchFailure(failure) === "conflict") {
          agentChange.set({ state: "checking", reason: "conflict" });
          void load();
          return "refused";
        }
        if (failure.code === RESOURCE_NOT_FOUND && key && !queueMode) {
          invalidateHistory();
          denyHistory(key);
          historyError.set(failure.message);
        } else notice.set(failure.message);
        if (queueMode) void load();
        return "refused";
      }
      if (!sdk.chatSendUnknown(sessionKey())) report(failure);
      return "unknown";
    } finally {
      if (!sendIsStale()) {
        submittingFollowUp = false;
        pendingSendEvents = null;
        if (interruptedHistory && !historyRequest && props.desktop && key && !sessionAgent() && !historyFailed()) void load();
      }
    }
  };

  const sendMessage = (text: string, canvasAttachments?: CanvasAttachment[], queueMode?: QueueMode): Promise<CanvasSendResult> =>
    sendMessageInternal(text, canvasAttachments, queueMode);

  let catalog: { agent: string | null; session: string | null; revision?: number; promise: Promise<CommandGroup[]> } | null = null;
  const knownNames = new Map<string, string>();
  effect(() => {
    const current = draft().trimStart().toLowerCase().replace(/\s+/g, " ");
    if (selectedCommand && !`${current} `.startsWith(`/${selectedCommand.word} `)) selectedCommand = null;
  });
  const pluginBindings = new Map<string, { word: string; release: () => void }>();
  function bindPluginCommands(entries: CommandGroup[]) {
    const visible = new Map<string, string>();
    for (const root of entries) {
      if (root.action || ["thinking", "think"].includes(root.name)) continue;
      for (const leaf of root.is_namespace ? root.children ?? [] : [root]) {
        if (!leaf.source_type || leaf.source_type === "builtin" || !leaf.internal_id) continue;
        const id = `rpc:${leaf.source_type}:${leaf.internal_id}`;
        if (!visible.has(id)) visible.set(id, root.is_namespace ? `${root.name} ${leaf.name}` : root.name);
      }
    }
    for (const [id, current] of pluginBindings) {
      if (visible.get(id) === current.word) continue;
      current.release();
      pluginBindings.delete(id);
    }
    for (const [id, word] of visible) {
      if (pluginBindings.has(id)) continue;
      const release = sdk.commands.register({ id, label: `/${word}`, run: () => {
        if (pluginBindings.get(id)?.word !== word || !canShortcut() || !canSend() || hasFollowUpDraft() || actionPending) return;
        // Always revalidate the identity before submitting a saved shortcut.
        const epoch = conversationEpoch;
        void commands().then(() => {
          if (!sdk.active() || epoch !== conversationEpoch || pluginBindings.get(id)?.word !== word || !canShortcut() || hasFollowUpDraft() || !canSend()) return;
          selectedCommand = { word: word.toLowerCase(), identity: knownNames.get(word.toLowerCase())! };
          draft.set(`/${word}`);
          void send();
        }).catch(report);
      }});
      pluginBindings.set(id, { word, release });
    }
  }
  const commandIdentity = (entry: { source_type?: string; internal_id?: string }) => JSON.stringify([entry.source_type, entry.internal_id]);
  const commands = () => {
    const session = sessionKey();
    const agent = session ? null : newChatAgent();
    const revision = directory.snapshot()?.revision;
    if (catalog?.agent === agent && catalog.session === session && catalog.revision === revision) return catalog.promise;
    const promise = loadChatCommands(sdk, agent, session).then(entries => {
      if (catalog?.promise === promise && sdk.active() && sessionKey() === session && (session || agent === newChatAgent())) {
        bindPluginCommands(entries);
        for (const entry of entries) {
          const root = entry.name.toLowerCase();
          knownNames.set(entry.is_namespace ? `${root} ` : root, commandIdentity(entry));
          for (const child of entry.children ?? []) knownNames.set(`${root} ${child.name.toLowerCase()}`, commandIdentity(child));
        }
      }
      return entries;
    }).finally(() => {
      if (catalog?.promise === promise) catalog = null;
    });
    catalog = { agent, session, revision, promise };
    return promise;
  };

  effect(() => {
    sessionKey(); newChatAgent(); binding()?.revision; directory.snapshot()?.revision;
    const saved = sdk.hasBoundChatCommands();
    catalog = null;
    bindPluginCommands([]);
    if (saved && sdk.active()) void commands().catch(() => {});
  });
  const sendDraftMessage = (text: string, insert?: "force_insert") => sendMessage(text, undefined, insert ?? (hasQueuedWork() ? "queue" : undefined));
  const runTierCommand = async (value: string | undefined) => {
    const epoch = conversationEpoch;
    const revision = draftRevision;
    const files = attachments.files();
    const isCurrent = () => sdk.active() && epoch === conversationEpoch && revision === draftRevision && files === attachments.files();
    if (files.length) {
      notice.set(chinese() ? "请单独提交权限档位命令，草稿和附件已保留。" : "Submit the tier command on its own. Your draft and attachments were kept.");
      return;
    }
    if (value && /\s/.test(value)) {
      notice.set(chinese() ? "用法：/tier <id> 或 /tier default" : "Use /tier <id> or /tier default.");
      return;
    }
    const waitForIdle = () => notice.set(chinese() ? "请等待当前操作结束后再切换执行权限。" : "Wait for the current operation to finish before changing execution permissions.");
    if (!canSend()) return waitForIdle();
    if (value === undefined) {
      notice.set(null);
      draft.set("");
      tierPickerOpen.set(true);
      return;
    }
    if (value !== "default") {
      const catalog = await readExecutionTierCatalog(sdk).catch(() => null);
      if (!isCurrent()) return;
      if (!catalog) {
        notice.set(chinese() ? "无法读取执行权限目录。" : "Could not read the execution tier catalogue.");
        return;
      }
      if (!catalog.choices.some(({ id }) => id === value)) {
        const ids = catalog.choices.map(({ id }) => id).join(", ");
        notice.set(chinese() ? `未知执行档位：${value}。可用档位：${ids || "无"}。`
          : `Unknown execution tier: ${value}. ${ids ? `Choose ${ids}.` : "No execution tiers are available."}`);
        return;
      }
      if (!canSend()) return waitForIdle();
    }
    if (await selectSessionOption("exec_tier", value === "default" ? null : value) && isCurrent()) {
      notice.set(null);
      tierPickerOpen.set(false);
      draft.set("");
    }
  };
  const localCommand = () => sdk.active() && !composing && isAppearanceCommand(draft());
  const chooseDirectory = (choice: DirectoryChoice, command?: string) => {
    if (!sdk.active() || workingDirectoryDisabled() || projectConversation()) return;
    notice.set(null);
    if (sessionKey() !== null) return directory.request(choice, command);
    initialDirectory.set(choice.action === "reset" ? null : choice.path);
    if (command) draft.set("");
  };
  type Providers = { ids: string[]; selected: string; query: string; busy: boolean };
  const providers = signal<Providers | null>(null);
  effect(() => { sessionKey(); providers.set(null); });
  const refreshProvider = async () => {
    const current = providers();
    if (!current || current.busy || !canShortcut()) return;
    const loading = { ...current, busy: true };
    providers.set(loading);
    const valid = () => providers() === loading && sdk.active();
    try {
      const result = await sdk.invoke("providers.modelsRefresh", { provider: current.selected }) as { providers: {provider: string; ok: boolean; stale: boolean; error?: string}[] };
      if (!valid()) return;
      const row = result.providers.find(item => item.provider === current.selected);
      notice.set(!row ? `No refresh result for ${current.selected}` : !row.ok ? row.error || "Refresh failed" : row.stale ? "Showing cached models" : "Models refreshed");
      const catalog = await sdk.invoke("providers.catalog", { view: "all" });
      if (!valid()) return;
      const ids = PanelModel.matchingChatProviders(catalog, current.query) as string[] | null;
      if (!ids?.length) { providers.set(null); notice.set("No matching providers"); return; }
      providers.set({ ...current, ids, selected: ids.includes(current.selected) ? current.selected : ids[0] });
    } catch (error) {
      if (valid()) { providers.set(current); report(error); }
    }
  };
  effect(() => {
    if (providers()) cleanup(keymap.bind(defaultKey("chat.refresh-provider")!, () => { void refreshProvider(); }, { when: "always", overFocused: true }));
  });

  const actionView = (name: string, arg: string, entries: CommandGroup[]) => {
    const option = (values: string[]) => {
      if (!values.includes(arg)) throw new Error(`/${name} ${values.join("|")}`);
      return arg;
    };
    switch (name) {
      case "help": notice.set(entries.map(e => `/${e.name} ${e.param_hint ?? ""}`).join(" · ")); break;
      case "new":
        selectedCommand = null;
        clearDraftTextAndSyncComposer(null);
        startConversation();
        break;
      case "clear": cleared.set(new Set(visibleKeys())); break;
      case "detail":
        if (!arg) { notice.set(`Detail: ${detail} (usage: /detail brief|full)`); break; }
        detail = option(["brief", "full"]);
        expandedTools.set({ value: detail === "full" });
        notice.set(`Detail: ${detail}`);
        break;
      case "diff": layoutOverride.set(option(["auto", "unified", "split"])); break;
      case "verbose":
        verbose.update(value => !value);
        notice.set(`Verbose mode: ${verbose() ? "on" : "off"}`);
        break;
      case "tools":
        if (arg) {
          toolMode.set(option(["off", "new", "all", "verbose"]));
          expandedTools.set({ value: arg === "verbose" });
        }
        notice.set(`tools ${toolMode()}`);
        break;
      case "sessions":
        if (!showAndFocusSessions(true)) openSessions();
        break;
      case "pick-model":
        if (!openModelPicker) throw new Error("Model picker unavailable");
        openModelPicker(arg); break;
      case "agents": {
        const key = sessionKey();
        if (!key) throw new Error("No session attached.");
        void loadChildren(key);
        openWorkspaceFrom("activity");
        break;
      }
      case "context":
        if (!sessionKey()) throw new Error("No session attached.");
        if (!workbench.contextAvailable()) showContext.set(true);
        else if (!workbench.directory("context")) throw new Error("Context unavailable");
        break;
      case "requests":
        if (!approvals.pendingCount() && !clarification.pending()) throw new Error("No pending requests.");
        if (approvals.pendingCount()) openWorkspaceFrom("approvals");
        else focusComposer();
        break;
      case "browser":
        if (!browserAvailable()) throw new Error("Browser workspace unavailable on this host");
        browserTab.set(null); openWorkspaceFrom("browser"); break;
      case "todo": {
        const tasks = plan()?.plan?.items ?? [];
        if (!arg) {
          tasksVisible.update(value => !value);
          notice.set(tasksVisible() ? "Tasks panel shown." : "Tasks panel hidden. /todo to bring it back.");
          break;
        }
        if (arg === "retry") return retryPlan();
        if (!tasks.length) throw new Error("No tasks in this session.");
        if (arg === "next" || arg === "prev") {
          taskIndex = Math.min(tasks.length - 1, Math.max(0, taskIndex + (arg === "next" ? 1 : -1)));
          notice.set(`${taskIndex + 1}. ${tasks[taskIndex].text}`);
          planExpanded.set(true);
        } else planExpanded.set(option(["expand", "collapse"]) === "expand");
        tasksVisible.set(true);
        break;
      }
      case "jump-user": case "tool-output": {
        const key = [...keys()].reverse().find(key => {
          const row = rows.get(key)?.();
          return name === "jump-user" ? row?.kind === "text" && row.role === "user" : row?.kind === "tool" && row.tool_call_id === arg;
        });
        if (!key) throw new Error("No matching message in this conversation.");
        cleared.set(new Set());
        if (name === "jump-user") jumpUser.set({ key });
        else { toolMode.set("all"); inspectTool.set({ key }); }
        break;
      }
      default: throw new Error(`Unavailable command /${name}`);
    }
  };

  const send = async (insert?: "force_insert") => {
    if (targetBlocked() || actionPending || !sdk.active() || composing || thinking.open() || thinking.busy()) return;
    const input = draft();
    providers.set(null);
    const thinkingCommand = /^\/(thinking|think)(?:\s+(.+))?$/is.exec(input.trim());
    if (thinkingCommand) {
      if (!canSend()) return;
      const epoch = conversationEpoch;
      const selected = selectedModel();
      const word = thinkingCommand[1].toLowerCase();
      const entries = await commands().catch(() => []);
      if (epoch !== conversationEpoch || draft() !== input || selected !== selectedModel() || !sdk.active()) return;
      if (!entries.some(c => c.name === word && c.internal_id === "thinking.select" && c.source_type === "builtin")) {
        notice.set(chinese() ? "推理命令不可用。" : "Thinking command unavailable.");
        return;
      }
      if (await thinking.command(thinkingCommand[2]?.trim() ?? "", word === "think") && draft() === input) draft.set("");
      return;
    }
    const appearance = dispatchAppearanceCommand(sdk, input, chinese());
    if (appearance) {
      const epoch = conversationEpoch;
      const revision = draftRevision;
      const result = await appearance;
      if (sdk.active() && epoch === conversationEpoch && revision === draftRevision) {
        draft.set("");
        appearanceReceipt.set(result);
        const submitted = input.trim().toLowerCase();
        if (submitted === "/config" || submitted === "/theme") {
          appearanceMenu.set(submitted === "/config" ? "root" : "theme desktop");
        }
      }
      return;
    }
    const cwdArgument = parseDirectoryCommand(input);
    if (cwdArgument !== null) {
      if (!canSubmit()) return;
      if (projectConversation()) {
        notice.set(chinese() ? "项目对话使用固定目录。" : "Project chats use a fixed directory.");
        return;
      }
      if (!cwdArgument) {
        notice.set(null);
        if (sessionKey()) return directory.request({ action: "inspect" }, input);
        if (!initialDirectory()) notice.set(chinese() ? "智能体默认目录" : "Agent default directory");
        draft.set("");
        return;
      }
      if (cwdArgument === "--reset") return chooseDirectory({ action: "reset" }, input);
      const path = directoryPath(cwdArgument);
      if (path) return chooseDirectory({ action: "switch", path }, input);
      notice.set(chinese() ? "请输入 Core 主机上的绝对路径，或使用 /cwd --reset。" : "Enter an absolute path on the Core host or use /cwd --reset.");
      return;
    }
    const text = input.trim();
    // Only the appearance parser may claim these words. In particular,
    // trimming a multiline paste must not turn it into a settings command.
    if (/^\/(?:config|theme)(?:\s|$)/i.test(text)) return sendDraftMessage(text, insert);
    const tier = /^\/tier(?:\s+(.+))?$/is.exec(text);
    if (tier) return runTierCommand(tier[1]);
    const command = parseModeCommand(text);
    if (command) return runModeCommand(command);
    const original = text ? input : "";
    if (isWorkflowCommand(input)) return sendDraftMessage(input, insert);
    const match = /^\/([^\s/]+)(?:\s+(.*))?$/s.exec(text);
    if (!match) return sendDraftMessage(original, insert);
    const epoch = conversationEpoch;
    const unchanged = () => sdk.active() && epoch === conversationEpoch && draft() === input;
    let entries: CommandGroup[];
    const word = match[1].toLowerCase();
    const child = match[2]?.trim().split(/\s+/)[0]?.toLowerCase();
    const pinned = selectedCommand;
    const previous = knownNames.get(word);
    const previousChild = child ? knownNames.get(`${word} ${child}`) : undefined;
    const isLocal = deviceActions.some(action => action.names.includes(word));
    try {
      entries = isLocal ? mergeActions(word === "help" ? await commands() : [], deviceActions) : await commands();
    } catch {
      if (unchanged()) notice.set(chinese() ? "无法读取命令，请重试。" : "Could not read commands. Try again.");
      return;
    }
    if (!unchanged()) return;
    const rootEntries = entries.filter(c => c.name.toLowerCase() === word);
    const entry = rootEntries.find(c => c.children?.some(item => item.name.toLowerCase() === child)) ?? rootEntries.find(c => !c.is_namespace) ?? rootEntries[0];
    const selectedChild = entry?.children?.find(c => c.name.toLowerCase() === child);
    if (pinned && (pinned.word !== (selectedChild ? `${word} ${child}` : word) || !entry || pinned.identity !== commandIdentity(selectedChild ?? entry))) {
      notice.set(`Unavailable command /${match[1]}`); return;
    }
    const action = entry?.action;
    if (action) {
      const name = action.names[0];
      if (attachments.files().length || composing || thinking.open() || actionPending) {
        notice.set("Submit the command on its own. Your draft and attachments were kept.");
        return;
      }
      if (["new", "undo", "retry", "compress", "memory-mode", "pick-model", "quit"].includes(name) && !canSend()) {
        notice.set("Wait for the current operation to finish."); return;
      }
      if (name === "replay" && match[2]?.trim() && activeRun()) {
        notice.set("Wait for this run to settle before opening a replay."); return;
      }
      if ((name === "new" || name === "sessions") && projectConversation()) {
        notice.set("Project conversation is fixed."); return;
      }
      actionPending = true;
      const session = sessionKey();
      try {
        if (name === "browser" && match[2]?.trim()) {
          const id = match[2].trim();
          const origin = workbench.scope();
          const result = browserAvailable() ? await sdk.invokeOnConnection("browser.workspace", { action: "list" }) as { type: string; tabs?: BrowserWorkspaceTab[] } : null;
          if (!unchanged() || origin !== workbench.scope()) return;
          if (result?.type === "tabs" && result.tabs?.some(tab => tab.id === id)) {
            const opened = await workbench.openBrowser(origin, id, result.tabs);
            if (!opened) throw new Error("Browser resource unavailable.");
            if (unchanged()) draft.set("");
            return;
          } else {
            await openPublishedBrowser(sdk, id, unchanged);
            if (unchanged()) draft.set("");
            return;
          }
        }
        const result = await dispatchAction({ session, current: unchanged,
          invoke: (method, params) => sdk.invoke(method, params), reload: () => load(),
          providers: (query, ids) => providers.set({ query, ids, selected: ids[0], busy: false }),
          view: (word, argument) => actionView(word, argument, entries),
          checkedPrompt,
          stop: async () => { if (!activeRun()) throw new Error("No active run."); await stop(true); },
          quit: async () => {
            if (!sdk.quitClient) throw new Error("Disconnect unavailable");
            clearDraftTextAndSyncComposer(session);
            try { await sdk.quitClient(); } catch (failure) {
              if (sdk.active() && epoch === conversationEpoch && !draft()) draft.set(input);
              throw failure;
            }
          },
          select: key => { draft.set(""); if (!switchConversation(key)) throw new Error("Could not open session"); },
          retryReceipt: () => retryProvenance()?.receipt,
          retry: async (text, receipt) => {
            if (receipt) await sendMessageInternal(text, undefined, undefined, { receipt });
            else { draft.set(text); await sendMessage(text); }
          },
        }, action, match[2]?.trim() ?? "");
        if (unchanged()) { draft.set(""); if (result) notice.set(result); }
      } catch (failure) {
        if (sdk.active() && epoch === conversationEpoch) report(failure);
      } finally { actionPending = false; }
      return;
    }
    if (!pinned && ((previous && !selectedChild && (!entry || previous !== commandIdentity(entry))) ||
        (previousChild && (!selectedChild || previousChild !== commandIdentity(selectedChild))))) {
      selectedCommand = previousChild ? {word: `${word} ${child}`, identity: previousChild} : {word, identity: previous!};
      notice.set(`Unavailable command /${match[1]}`); return;
    }
    const mode = entry?.mode_action;
    if (mode?.kind !== "set") return sendDraftMessage(text, insert);
    const argument = match[2]?.trim();
    const modes = entries.flatMap((entry) => entry.mode_action?.kind === "set" ? [entry.mode_action.id] : []);
    const usage = `/mode ${[...modes, "default"].join(" | ")}`;
    if (attachments.files().length) {
      notice.set(chinese() ? `请单独提交模式命令，草稿和附件已保留。${usage}`
        : `Submit the mode command on its own. Your draft and attachments were kept. ${usage}`);
      return;
    }
    const fixed = fixedMode();
    if (fixed) {
      notice.set(chinese() ? `此会话固定为 ${modeLabel(fixed, true)}模式。` : `This conversation is fixed to ${fixed} mode.`);
      return;
    }
    if (argument) {
      notice.set(chinese() ? `模式命令用法 ${usage}` : `Mode command usage ${usage}`);
      return;
    }
    if (!canSend()) {
      notice.set(chinese() ? "当前轮次结束后可切换模式。" : "Change mode after the current turn finishes.");
      return;
    }
    if (await selectSessionOption("session_mode", mode.id) && unchanged()) draft.set("");
  };
  const forceInsert = () => send("force_insert");

  const stop = async (propagate = false) => {
    const runId = activeRun();
    if (!runId) return;
    const epoch = conversationEpoch;
    const current = () => sdk.active() && epoch === conversationEpoch && activeRun() === runId;
    flushReveal();
    try {
      const receipt = await sdk.invoke("chat.abort", { run_id: runId, session_key: sessionKey() }) as { dropped?: number } | null;
      if (receipt?.dropped && current()) void load();
    } catch (failure) {
      if (propagate) throw failure;
      if (current()) report(failure);
    }
  };
  const canShortcut = () => sdk.chatForeground() && !composing && !thinking.open() && !thinking.busy() && !voiceOpen() && !appearanceMenu() && !tierPickerOpen() && !fullscreen() && !team() && !thoughtTarget() && !workspaceOpen() && !showContext();
  sdk.commands.register({ id: "stop", label: "Stop reply", run: () => { if (canShortcut()) void stop(); } });
  for (const action of deviceActions) {
    const name = action.names[0];
    if (!name || ["stop", "sessions"].includes(name)) continue;
    sdk.commands.register({ id: name, label: `/${name}`, defaultKey: defaultKey(action.id), run: () => {
      if (!canShortcut() || hasFollowUpDraft() || actionPending) return;
      draft.set(`/${name}`);
      if (!action.argument_hint || action.argument_hint.startsWith("[")) void send();
      else focusComposer();
    } });
  }
  effect(() => {
    if (!canShortcut()) return;
    if (clarification.pending()) {
      cleanup(keymap.bind(defaultKey("chat.dismiss-request")!, () => {
        if (canShortcut() && !clarification.blocked() && clarification.pending() && !draft() && !clarification.answer()) clarification.cancel();
      }, { when: "always", overFocused: true }));
      return;
    }
    if (activeRun() && !draft() && thinking.focused()) {
      cleanup(keymap.bind(defaultKey("chat.cancel")!, () => {
        if (canShortcut() && activeRun() && !draft()) void stop();
      }, { when: "always", overFocused: true }));
    }
    if (!thinking.focused()) return;
    if (canShortcut() && !mention.match() && (showCommands() || canForceInsert())) {
      cleanup(keymap.bind("escape", () => {
        if (!canShortcut() || !thinking.focused()) return;
        if (showCommands()) dismissedCommandDraft.set(draft());
        else if (canForceInsert()) void forceInsert();
      }, { when: "always", overFocused: true }));
    }
    cleanup(keymap.bind(defaultKey("chat.newline")!, () => {
      if (!canShortcut() || !thinking.focused()) return;
      const value = `${draft()}\n`;
      editComposer(value, value.length);
    }, { when: "always", overFocused: true }));
  });
  sdk.commands.register({ id: "expand", label: "Toggle tool groups", defaultKey: defaultKey("chat.expand"), run: () => {
    if (canShortcut()) expandedTools.set({ value: !expandedTools()?.value });
  } });

  const conversationName = () => sessionTitle() ?? sessionKey() ?? "New conversation";
  const contextLevel = () => vialLevel(occupancy());
  const contextStatus = () => vialStatus(occupancy(), props.chinese());
  const progressDetail = () => [contextDetail(currentProgress(), props.chinese()), windowDetail(requestWindow(), props.chinese())].filter(Boolean).join(" · ");
  const contextDescription = () => [contextStatus(), progressDetail()].filter(Boolean).join(" · ");

  const windowTop = () => !!props.desktop && !props.desktop.belowHeader();
  const fullTranscript = () => !!props.desktop && !touchLayout() && !roomProjectId() && !fullscreen();
  const transcriptAtWindowTop = () => fullTranscript() && windowTop();
  const paneWidth = signal(0);
  const paneHeight = signal(0);
  const dockHeight = signal(0);
  const columnInset = () => fullTranscript() ? (paneWidth() - chatColumnWidth(paneWidth())) / 2 : 0;
  const topInset = () => transcriptAtWindowTop() ? bleedTopInset() : 0;
  const titleInsets = signal({ left: 0, right: 0 });
  const onMainInsets = (left: number, right: number) => titleInsets.set({ left, right });
  const showHero = () => desktop() && !sessionKey() && keys().length === 0 && !sending() && !fullscreen();
  const edgeColor = () => paneBackdrop() ? token("pane") : token("pane").slice(0, 7);
  const wideComposer = () => fullTranscript() || (horizontalSizeClass() !== "compact" && (props.desktop !== undefined || platform.os === "web"));
  const enlargedCompact = () => !wideComposer() && props.fontFactor() > 1;
  const stackedComposer = () => enlargedCompact() || horizontalSizeClass() === "compact";
  const showCommands = () => !mention.match() && !fullscreen() && !sending() && !directory.busy()
    && draft().trimStart().startsWith("/") && !isAppearanceCommand(draft())
    && parseDirectoryCommand(draft()) === null && draft() !== dismissedCommandDraft();
  const chinese = props.chinese;
  const appearanceChoices = () => {
    const menu = appearanceMenu();
    const choice = (en: string, zh: string, next: string) => ({ label: chinese() ? zh : en, next });
    if (menu === "root") return [choice("Configure font", "设置字体", "font"), choice("Configure theme", "设置主题", "theme")];
    if (menu === "font" || menu === "theme") return [choice("Configure Desktop", "设置桌面", menu + " desktop"),
      ...(platform.os === "web" ? [] : [choice("Configure TUI", "设置 TUI", menu + " tui")])];
    const prefix = "/config " + menu + " ";
    if (menu.startsWith("font ")) return [choice("Font family", "字族", prefix + "family "),
      choice("Font size", "字号", prefix + "size "), choice("Reset font", "重置字体", prefix + "reset")];
    if (menu === "theme tui") return [choice("Theme name", "主题名", prefix), choice("Reset theme", "重置主题", prefix + "reset")];
    return [choice("System", "系统", "/theme system"), choice("Light", "浅色", "/theme light"),
      choice("Dark", "深色", "/theme dark"), choice("Reset theme", "重置主题", "/theme reset")];
  };
  const requestedTask = signal<{ id: string; runId: string } | undefined>(undefined);
  const openTeam = (selected: TeamConversation, task?: { id: string; runId: string }) => {
    requestedTask.set(task);
    exporting.set(null);
    resetWorkspace();
    thoughtTarget.set(null);
    team.set(selected);
    hideWorkspace();
  };
  const canCreateTeam = () => canChangeConversation() && (!desktopHost || sessionKey() === null ||
    (historyReady() && !historyFailed() && !recovering() && sessionAgent() !== null &&
      agentChange()?.state !== "switching" && agentChange()?.state !== "checking"));
  const createTeam = () => <TeamRosterPopover sdk={sdk} chinese={chinese} leader={teamLeader}
    conversation={sessionKey} density={props.desktop?.density?.()} disabled={() => !canCreateTeam()}
    onCreated={openTeam} />;
  const sessionWorkspace = () => <Sessions sdk={sdk} desktop={desktop()} chinese={chinese}
    registerFilterFocus={props.registerFilterFocus} density={props.desktop?.density}
    filterAgentId={() => filterAgentId()}
    teamAgent={previewAgent} selectedTeam={() => team()?.id ?? null} unreadTeam={id => unreadTeams().has(id)}
    createTeam={!desktop() ? createTeam : undefined}
    onTeamName={(id, name) => team.update(value => value?.id === id ? { ...value, name } : value)}
    onTeamRemoved={id => {
      if (team()?.id === id) team.set(null);
      clearTeamUnread(id, nextTeamRevision);
    }}
    focusRequest={focusSessions} onFocusHandled={() => focusSessions.set(null)} workspace={{
    selected: sessionKey, localRun,
    disabled: () => !canChangeConversation(),
    select: (key, name) => {
      if (key === sessionKey() || switchConversation(key, false, { name })) {
        team.set(null);
        hideWorkspace();
      }
    },
    deleted: (key) => {
      desktopDrafts.delete(key);
      sdk.dropSheets?.(key);
      if (key === sessionKey() && switchConversation(null, true)) notice.set("Conversation deleted.");
    },
    openTeam,
  }} />;
  const needsNewDraft = () => !!sessionKey() || sending() || sdk.chatSendUnknown(null);
  const startConversation = () => {
    if (!canChangeConversation()) return;
    if (desktopHost ? switchConversation(null, false, { fresh: true }) : !needsNewDraft() || switchConversation(null)) {
      team.set(null);
      resetWorkspace();
      focusComposer();
    }
  };
  effect(() => {
    // Availability loss unmounts Voice and disposes its turn while leaving the explanation visible.
    if (!props.voiceAvailable() && voiceHold()) releaseVoiceHold();
    if (fullscreen() || workspaceOpen() || thoughtTarget() || team()) {
      closeVoice();
      conversationActionsOpen.set(false);
      confirmingClear.set(false);
    }
  });
  const composersBlocked = () => targetBlocked() || sdk.chatSendUnknown(sessionKey()) ||
    sending() || directory.busy() || !!activeRun() || waitingForAdmission() || recovering() || !!clarification.pending() ||
    (clearing() !== null && clearing() === sessionKey());
  const thinking = createThinking({ sdk, session: sessionKey, model: selectedModel, agent: currentAgent, ready: historyReady, chinese,
    independent: () => desktopHost && !projectConversation(),
    focus: focusComposer, notice: text => notice.set(text), disabled: () => composersBlocked() || savingSessionOption(),
    shortcut: () => canSend() && !showCommands() && !voiceOpen() && !workspaceOpen() && !team() && !thoughtTarget() && !appearanceMenu(),
    prepareSession: async (key, current) => {
      const path = initialDirectory();
      if (!path || projectConversation()) return;
      await directory.prepareSession(key, path, current);
      if (initialDirectory() !== path) throw new Error(chinese() ? "工作目录已变更，请重试。" : "Working directory changed. Try again.");
    },
    bind: (key, target) => {
      if (!sdk.rememberChat(key)) throw new Error("Could not bind the new session");
      const epoch = ++conversationEpoch;
      if (props.desktop) optionSource = "firstTurn";
      model.reset(key);
      batch(() => {
        if (target) confirmBinding(target);
        sessionKey.set(key);
      });
      return () => {
        if (props.desktop && sdk.active() && epoch === conversationEpoch && key === sessionKey()) void load();
      };
    },
  });
  const mention = createDirectMention(sdk, draft, () => desktopHost, thinking.composing, sessionKey, draftSelection);
  function resetAgentOptions() {
    firstMode = null;
    selectedCommand = null;
    knownNames.clear();
    catalog = null;
    modeCatalog.set(null);
    modeHelp.set(null);
    sessionMode.set(null);
    fixedMode.set(null);
    modeRoute.set(null);
    sessionTier.set(null);
    draftTier.set(null);
    selectedModel.set(null);
    initialDirectory.set(null);
    retryProvenance.set(null);
  }
  const switchBlock = () => {
    if (projectConversation() || (sessionKey() && !binding())) return "unknown_origin";
    if (sending() || sdk.chatSendUnknown(sessionKey()) || recovering() || waitingForAdmission() || unconfirmed() ||
        historyFailed() || (clearing() !== null && clearing() === sessionKey())) return "uncertain";
    if (approvals.pendingCount() || clarification.pending()) return "approval";
    if (queuedFollowUps().length) return "queue";
    if (activeRun() || settling()) return "running";
    return binding()?.blocked;
  };
  const canSwitchAgent = () => sdk.active() && !team() && !switchBlock() && !agentChange() && !thinking.busy() &&
    !actionPending && canChangeConversation() && !directory.busy();
  const inputWidth = signal(0);
  const messagePlaceholder = () => {
    const neutral = chinese() ? "发送消息…" : "Message Aleph";
    if (!fullTranscript() || !canSwitchAgent() || mention.failed()) return neutral;
    if (!mention.agents()?.some(agent => agent.id !== currentAgent())) return neutral;
    const width = inputWidth() / props.fontFactor();
    if (width < 100) return chinese() ? "@ 切换" : "@ switch";
    if (width < 260) return chinese() ? "@ 切换 Agent" : "@ to switch";
    return chinese() ? "发消息，输入 @ 切换 Agent" : "Message · @ to switch agents";
  };
  function editComposer(value: string, caret?: number) {
    desktopControls?.cancelSidebarAutoFocus?.();
    batch(() => {
      const change = agentChange();
      if (change?.state === "failed" && change.reason !== "conflict" && change.reason !== "unknown") agentChange.set(null);
      dismissedCommandDraft.set(null);
      if (caret !== undefined) mention.selection.set({ start: caret, end: caret });
      mention.change(value);
    });
  }
  function finishDirectMention() {
    if (composing || agentChange()?.state === "switching") return;
    const edited = mention.consume();
    if (!edited || team() || !sdk.chatForeground()) return;
    composer?.focus();
    const epoch = conversationEpoch;
    requestAnimationFrame(() => {
      if (sdk.active() && epoch === conversationEpoch && sdk.chatForeground() && !team() && !composing && draft() === edited.text) {
        composer?.setSelection(edited.selection.start, edited.selection.end);
      }
    });
  }
  async function selectDirectAgent(id: string) {
    const match = mention.match();
    if (!match || !canSwitchAgent() || !mention.agents()?.some(agent => agent.id === id)) return;
    const key = sessionKey();
    const epoch = conversationEpoch;
    const current = () => sdk.active() && epoch === conversationEpoch && key === sessionKey();
    const changed = id !== currentAgent();
    mention.track(match);
    closeVoice();
    mention.dismiss();
    let confirmed: AgentBinding | null = null;
    if (key && changed) {
      const previous = binding();
      if (!previous) return;
      agentChange.set({ state: "switching" });
      let failure: SwitchReason | null = null;
      try {
        confirmed = await sdk.switchChatAgent({ session_key: key, agent_id: id, expected_revision: previous.revision,
          request_id: newIdempotencyKey() });
      } catch (error) {
        failure = switchFailure(error);
      } finally {
        if (!current() && sdk.active() && sessionKey() === key) void load();
      }
      if (!current()) return;
      if (!confirmed || !observeBinding(confirmed)) {
        mention.track(null);
        const reason = knownBinding?.revision !== previous.revision ? "conflict" : failure ?? "conflict";
        const refresh = reason === "conflict" || reason === "unknown";
        agentChange.set({ state: refresh ? "checking" : "failed", reason });
        if (refresh) void load();
        return;
      }
    }
    batch(() => {
      if (changed) {
        appliedOptionRead = ++sessionOptionRead;
        resetAgentOptions();
        if (confirmed) {
          binding.set(confirmed);
          sessionAgent.set(confirmed.agent_id);
        } else newChatAgent.set(id);
      }
      agentChange.set(null);
      finishDirectMention();
    });
    if (confirmed && key) {
      void directory.request({ action: "inspect" }, undefined, true);
      refreshSessionOptions(key);
    }
  }
  const switchReason = () => {
    const change = agentChange();
    return change ? change.state === "switching" ? null : change.reason : mention.match() ? switchBlock() : null;
  };
  const workingDirectoryDisabled = () => !canSubmit() || voiceOpen() || directory.snapshot()?.state === "restricted";
  const selectedDirectory = () => {
    if (sessionKey() === null) return initialDirectory();
    const snapshot = directory.snapshot();
    return snapshot?.state === "default" ? null : snapshot?.cwd;
  };
  const defaultDirectoryPath = () => {
    const snapshot = directory.snapshot();
    return fullTranscript() && sessionKey() && snapshot?.state === "default" ? snapshot.cwd : undefined;
  };
  const toolDisplay = () => !fullTranscript() ? undefined
    : chatColumnWidth(paneWidth()) < 560 * props.fontFactor() ? "icon" : "label";
  const pickWorkingDirectory = () => <If when={!projectConversation()}>
    <Each of={[sessionKey() ?? ""]}>
      {(key) => <ComposerProjects toolDisplay={toolDisplay()} sdk={sdk} chinese={chinese()} workingDirectory={{
        selected: selectedDirectory(), defaultPath: defaultDirectoryPath(),
        draft: sessionKey() === null, disabled: workingDirectoryDisabled(),
        select: (choice) => {
          if ((sessionKey() ?? "") === key()) void chooseDirectory(choice);
        },
      }} />}
    </Each>
  </If>;
  const composerVoiceScope = (): ComposerVoiceScope => {
    const epoch = conversationEpoch;
    let key = sessionKey();
    const agent = currentAgent();
    const expected = binding();
    const directoryUnchanged = directory.guardSubmission();
    const projectId = roomProjectId();
    const active = () => sdk.active() && voiceOpen() && props.voiceAvailable() &&
      epoch === conversationEpoch && key === sessionKey() && projectId === roomProjectId();
    return {
      sessionKey: key,
      projectId,
      agentId: !key && !projectConversation() ? agent : null,
      turnOptions: conversationTurnOptions(),
      expectedBinding: expected,
      canSubmit: () => active() && !targetBlocked() && agent === currentAgent() && expected?.revision === binding()?.revision && directoryUnchanged(),
      active,
      onReceipt: (receipt) => {
        if (!active() || (key !== null && receipt.session_key !== key) || !sdk.rememberChat(receipt.session_key)) return;
        if (receipt.agent_binding) confirmBinding(receipt.agent_binding);
        if (key === null) {
          sdk.rememberChatComposer(null, null);
          key = receipt.session_key;
          model.reset(key);
          initialDirectory.set(null);
          sessionKey.set(key);
          sessionTitle.set(null);
          void refreshTitle();
        }
        void load(receipt.run_id);
      },
    };
  };
  const voiceLabel = () => chinese() ? "语音对话" : "Voice conversation";
  // Toolbar glyph buttons: the narrow composer row keeps its larger press target.
  const composerToolbarIconClass = () => fullTranscript() ? "size-7 shrink-0 items-center justify-center rounded-full" : wideComposer() ? "shrink-0" : "size-10 shrink-0";
  const startVoiceHold = () => {
    if (voiceOpen() || composersBlocked() || !props.voiceAvailable()) return;
    const phase = signal<"held" | "released">("held");
    let finish!: (submit: boolean) => void;
    const released = new Promise<boolean>((resolve) => { finish = resolve; });
    batch(() => {
      voiceHold.set({ phase, released, end: (submit) => {
        if (submit) phase.set("released");
        finish(submit);
      } });
      voiceOpen.set(true);
    });
  };
  const cancelVoiceHold = () => {
    if (voiceHold()?.phase() === "held") closeVoice();
  };
  const voiceIconState = () => {
    const phase = voiceStatus()?.phase ?? "idle";
    if (phase === "listening") return "recording";
    return voiceOpen() && phase !== "error" && (phase !== "idle" || voiceHold()?.phase() === "held") ? "busy" : "idle";
  };
  const voiceIcon = () => <VoiceOrb reducedMotion={reduceMotion()} state={voiceIconState()} />;
  const voice = () => <ComposerPopover open={voiceOpen()} change={(open) => {
    if (!open) closeVoice();
    else if (!composersBlocked()) voiceOpen.set(true);
  }} trigger={platform.os === "macos" ?
    <View role="button" focusable class={composerToolbarIconClass()} disabled={composersBlocked()}
      accessibilityLabel={voiceLabel()} tooltip={voiceLabel()} delayLongPress={450} onLongPress={startVoiceHold}
      onTouchEnd={() => voiceHold()?.end(true)} onTouchCancel={cancelVoiceHold} onMouseLeave={cancelVoiceHold}>
      {voiceIcon}
    </View> :
    <PanelAction tone="quiet" icon class={composerToolbarIconClass()} disabled={composersBlocked()}
      accessibilityLabel={voiceLabel()} tooltip={voiceLabel()}>
      {voiceIcon}
    </PanelAction>
  }>
    <If when={voiceOpen()}>
      <If when={props.voiceAvailable()} else={<View class="gap-1">
        <Text class="text-xs text-muted-foreground">{
          chinese() ? "语音服务不可用" : "Voice service is unavailable"
        }</Text>
        <Text class="text-xs text-muted-foreground">{
          chinese() ? "请前往「设置 → 执行」开启语音。" : "Turn on Voice in Settings → Execution."
        }</Text>
      </View>}>
        <Voice sdk={sdk} compact composerScope={composerVoiceScope} chinese={chinese()} hold={voiceHold} onStatus={status => {
          voiceStatus.set(status);
          if (status?.phase === "error" && status.reason === "send" && binding() && sdk.active() && !sdk.chatSendUnknown(sessionKey())) void load();
        }} />
      </If>
    </If>
  </ComposerPopover>;
  const fileHost = conversationFileHost();
  const canDownload = !!(fileHost.saveNativeArtifact || fileHost.downloadArtifact);
  const exportMarkdown = async (action: MarkdownAction) => {
    const key = sessionKey();
    if (!key || !historyReady() || !sdk.active() || exporting() || (action === "download" && !canDownload)) return;
    const epoch = conversationEpoch;
    const connection = sdk.connectionScope();
    const request = { action };
    const current = () => exporting() === request && sdk.active() && connection === sdk.connectionScope() &&
      key === sessionKey() && epoch === conversationEpoch && historyReady();
    const canNotify = () => current() && typeof notice() !== "string";
    exporting.set(request);
    notice.set(null);
    focusComposer();
    try {
      if (action === "export") {
        const filename = await exportConversationArtifact(sdk, key, "markdown");
        if (canNotify()) notice.set({ info: chinese() ? `已导出 ${filename}` : `Exported ${filename}` });
        return;
      }
      const result = await saveConversationMarkdown(sdk, key, action, current, fileHost);
      if (!canNotify() || result === "stale" || result === "cancelled") return;
      notice.set({ info: {
        copied: chinese() ? "已复制完整对话" : "Copied the full conversation.",
        "copy-requested": chinese() ? "已请求复制，请粘贴确认" : "Copy requested. Paste to confirm.",
        saved: chinese() ? "已保存 Markdown 文件" : "Saved Markdown file.",
        "download-started": chinese() ? "已发起下载" : "Download started.",
      }[result] });
    } catch (error) {
      if (!canNotify()) return;
      if (error instanceof RpcError && (error.code === RESOURCE_NOT_FOUND || error.code === PERMISSION_DENIED)) {
        notice.set(chinese() ? "会话不可用或无权访问。" : "Conversation unavailable or permission denied.");
      } else {
        notice.set({
          copy: chinese() ? "无法复制 Markdown。" : "Could not copy Markdown.",
          download: chinese() ? "无法下载 Markdown。" : "Could not download Markdown.",
          export: chinese() ? "无法确认导出结果，请检查对话文件。" : "Could not confirm the export. Check conversation files.",
        }[action]);
      }
    } finally {
      if (exporting() === request) exporting.set(null);
    }
  };
  const markdownButton = (action: "copy" | "download") => {
    const label = () => action === "copy" ? (chinese() ? "复制 Markdown" : "Copy Markdown")
      : (chinese() ? "下载 Markdown" : "Download Markdown");
    const unavailable = () => {
      if (!sessionKey() || !historyReady()) return chinese() ? "请先打开对话" : "Open a conversation first";
      if (action === "download" && !canDownload) return chinese() ? "此设备不支持下载" : "Download unavailable on this device";
    };
    return <PanelAction tone="quiet" icon class={composerToolbarIconClass()} accessibilityLabel={label()}
      accessibilityDescription={unavailable()} tooltip={unavailable() ?? label()} busy={exporting()?.action === action}
      disabled={!!unavailable() || exporting() !== null} onPress={() => void exportMarkdown(action)}>
      <WorkbenchIcon name={action} color="foreground" />
    </PanelAction>;
  };
  const clearConversation = async () => {
    const key = sessionKey();
    if (!key || !confirmingClear() || !canSend() || clearing()) return;
    const epoch = conversationEpoch;
    const current = () => sdk.active() && key === sessionKey() && epoch === conversationEpoch;
    confirmingClear.set(false);
    conversationActionsOpen.set(false);
    clearing.set(key);
    notice.set(null);
    try {
      const result = await sdk.invoke("chat.clear", { session_key: key }) as { session_key?: string; cleared?: boolean } | null;
      if (!current()) return;
      if (result?.session_key !== key || typeof result.cleared !== "boolean") throw new Error("Invalid clear receipt");
      await load();
    } catch (error) {
      if (current()) notice.set(error instanceof RpcError ? error.message
        : chinese() ? "无法确认清空结果，请重新加载会话。" : "Could not confirm the clear. Reload the conversation.");
    } finally {
      clearing.set(null);
    }
  };
  const clearDraft = (): void => {
    batch(() => {
      draft.set("");
      dismissedCommandDraft.set("");
    });
  };
  const checkedPrompt = (prompt: { run: string; text: string } | null): string => {
    const provenance = retryProvenance();
    if (!provenance || provenance.session !== sessionKey() || !prompt?.text.trim() || provenance.run !== prompt.run || provenance.text !== prompt.text) {
      throw new Error(chinese() ? "无法确认上次提示的完整输入来源。" : "The previous prompt input provenance is unavailable.");
    }
    if (provenance.attachments) {
      throw new Error(chinese() ? "无法重建上次提示所需的附件。" : "The attachments required by the previous prompt cannot be reconstructed.");
    }
    return prompt.text;
  };
  const retryLastPrompt = () => {
    try {
      void sendMessageInternal(checkedPrompt(lastCommittedPrompt()), undefined, undefined, { receipt: retryProvenance()?.receipt });
    } catch (failure) { report(failure); }
  };
  const conversationActions = () => <If when={sessionKey() && historyReady()}>
    <ComposerPopover open={conversationActionsOpen()} change={(open) => {
      conversationActionsOpen.set(open);
      confirmingClear.set(false);
    }} trigger={
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()}
        accessibilityLabel={chinese() ? "会话操作" : "Conversation actions"}>
        <WorkbenchIcon name="more" color="muted-foreground" />
      </PanelAction>
    }>
      <View class="gap-1">
        <If when={confirmingClear()} else={<>
          <ComposerChoice title={chinese() ? "导出 Markdown" : "Export Markdown"} disabled={exporting() !== null}
            onPress={() => { conversationActionsOpen.set(false); void exportMarkdown("export"); }} />
          <ComposerChoice title={chinese() ? "清除草稿" : "Clear draft"} disabled={!draft() && attachments.files().length === 0}
            onPress={() => { conversationActionsOpen.set(false); clearDraft(); }} />
          <ComposerChoice title={chinese() ? "清空对话记录" : "Clear conversation history"} disabled={!canSend() || clearing() !== null}
            onPress={() => confirmingClear.set(true)} />
        </>}>
          <Text class="px-2 py-1 text-xs text-muted-foreground">{chinese()
            ? "清空本会话的消息记录。此操作无法撤销。"
            : "This permanently clears the messages in this conversation."}</Text>
          <View class="flex-row justify-end gap-2">
            <PanelAction tone="quiet" testID="clear-conversation-cancel" onPress={() => confirmingClear.set(false)}><Text>{chinese() ? "取消" : "Cancel"}</Text></PanelAction>
            <PanelAction tone="danger" testID="clear-conversation-confirm" disabled={!canSend()} onPress={() => void clearConversation()}>
              <Text class="text-destructive">{chinese() ? "确认清空" : "Confirm clear"}</Text>
            </PanelAction>
          </View>
        </If>
      </View>
    </ComposerPopover>
  </If>;
  const pickModel = () => <ModelPicker toolDisplay={toolDisplay()} sdk={sdk} request={show => { openModelPicker = show; }} selected={selectedModel()} select={(choice) => selectedModel.set(choice)}
    disabled={composersBlocked()} compact={wideComposer()} chinese={(fullTranscript() || desktop()) && chinese()} />;
  const pickReasoning = () => <ReasoningPicker toolDisplay={toolDisplay()} state={thinking} compact={wideComposer()} chinese={chinese()}
    disabled={composersBlocked() || savingSessionOption()} />;
  const pickMode = () => <ChatSessionOptions toolDisplay={toolDisplay()} sdk={sdk} kind="mode" value={fixedMode() ?? sessionMode()}
    fixed={fixedMode() !== null} chinese={chinese()} inheritedMode={inheritedMode} loadModes={() => loadModeCatalog(true)}
    select={(value) => selectSessionOption("session_mode", value)} disabled={composersBlocked() || savingSessionOption()} />;
  const pickTier = () => <ChatSessionOptions toolDisplay={toolDisplay()} sdk={sdk} kind="exec_tier" value={draftTier()?.value ?? sessionTier()}
    open={tierPickerOpen} chinese={chinese()} select={(value) => selectSessionOption("exec_tier", value)} disabled={!canSend()} />;
  const attach = () => <PanelAction tone="quiet" icon class={fullTranscript() ? floatingToolClass("attachment") : composerToolbarIconClass()}
    disabled={savingSessionOption() || waitingForAdmission() || attachments.picking() || !attachments.available()}
    accessibilityLabel={chinese() ? "添加附件" : "Attach files"} onPress={() => void attachments.choose()}>
    <WorkbenchIcon name="attach" color="muted-foreground" />
  </PanelAction>;
  const submitFollowUp = () => <>
    <If when={queueControls() && hasQueuedWork()}>
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()} disabled={!localCommand() && (!canSubmit() || !hasFollowUpDraft())}
        onPress={() => void send()} tooltip={chinese() ? "加入队列" : "Queue follow-up"}
        accessibilityLabel={chinese() ? "加入队列" : "Queue follow-up"}>
        <WorkbenchIcon name="queue" color="foreground" />
      </PanelAction>
    </If>
    <If when={hasQueuedWork() ? queueControls() : fullTranscript()}>
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()} disabled={!hasQueuedWork() || (!localCommand() && !canForceInsert())}
        onPress={() => void forceInsert()} tooltip={chinese() ? "强制插入" : "Force insert"}
        accessibilityLabel={chinese() ? "强制插入" : "Force insert"}>
        <WorkbenchIcon name="forceInsert" color="foreground" />
      </PanelAction>
    </If>
  </>;
  const iconSubmit = () => fullTranscript() || desktop();
  const submitClass = () => fullTranscript() ? "size-9 rounded-full shrink-0" : desktop() ? "rounded-full" : "px-4";
  const sendButton = () => <If when={activeRun() && !localCommand()} else={
    <If when={localCommand() || !hasQueuedWork()}>
      <PanelAction tone="primary" icon={iconSubmit()} class={submitClass()}
        disabled={!localCommand() && (!canSubmit() || (!draft().trim() && !attachments.files().some((file) => "capture" in file)))}
        onPress={() => void send()} tooltip={chinese() ? "发送" : "Send"}
        accessibilityLabel={chinese() ? "发送" : "Send"}>
        <Text class="text-sm text-primary-foreground">{iconSubmit() ? "↑" : "Send"}</Text>
      </PanelAction>
    </If>
  }>
    <PanelAction icon={iconSubmit()} class={submitClass()}
      onPress={() => void stop()} tooltip={chinese() ? "停止" : "Stop"} accessibilityLabel={chinese() ? "停止" : "Stop"}>
      <Text class="text-sm text-foreground">{iconSubmit() ? "■" : "Stop"}</Text>
    </PanelAction>
  </If>;
  const companion = () => <If when={props.showPixelCompanion()}>
    <PixelCompanion working={sending() || !!activeRun()} complete={companionComplete() && !activeRun()} />
  </If>;
  const composerTools = () => <>
    {attach()}{companion()}{pickWorkingDirectory()}{pickModel()}{pickMode()}{pickTier()}{pickReasoning()}
  </>;
  const composerActions = () => <>
    <If when={fullTranscript()}>{markdownButton("copy")}{markdownButton("download")}</If>
    {submitFollowUp()}{voice()}{sendButton()}
  </>;
  const openSessions = () => sdk.navigate("aleph:overview", { section: "sessions", session_key: sessionKey() });
  const showAndFocusSessions = (search: boolean): boolean => {
    if (!desktop() || composing || !props.desktop || fullscreen() || thoughtTarget() || team()) return false;
    if (!props.desktop.showSidebar()) props.desktop.toggleSidebar();
    focusSessions.set({ search });
    return true;
  };
  sdk.commands.register({
    id: "find-conversation", label: chinese() ? "搜索对话" : "Find conversation",
    defaultKey: defaultKey("chat.sessions"), run: () => {
      if (canShortcut() && !projectConversation() && !showAndFocusSessions(true)) openSessions();
    },
  });
  const desktopControls = props.desktop;
  if (desktopControls) {
    desktopControls.setSidebarToggle(() => {
      if (desktopControls.showSidebar()) {
        desktopControls.toggleSidebar();
        focusComposer();
      } else if (!showAndFocusSessions(false)) {
        desktopControls.toggleSidebar();
      }
    });
    desktopControls.setSidebarContent({
      sessions: sessionWorkspace,
      compactActions: () => <If when={fullTranscript()}>
        <NavigationRow class="justify-center" density={desktopControls.density?.()} disabled={!canChangeConversation()}
          label={chinese() ? "新建聊天" : "Start new conversation"} onPress={startConversation}>
          <WorkbenchIcon name="compose" />
        </NavigationRow>
        <NavigationRow class="justify-center" density={desktopControls.density?.()} disabled={!canChangeConversation()}
          label={chinese() ? "返回会话" : "Back to sessions"} onPress={openSessions}>
          <WorkbenchIcon name="sessions" />
        </NavigationRow>
      </If>,
      createTeam,
      newConversation: startConversation,
      disabled: () => !canChangeConversation(),
    });
    cleanup(() => {
      desktopControls.setSidebarToggle(null);
      desktopControls.setSidebarContent(null);
    });
  }

  const sessionReady = () => !!sessionKey() && historyReady() && !waitingForAdmission();
  workbench.activate();
  effect(() => {
    if (!workbench.available("design_draft")) designTitle = null;
    if (!workbench.available("canvas")) canvasTitle = null;
    if (!workbench.available("research")) researchHistory = false;
    if (workbench.contextAvailable() && showContext()) showContext.set(false);
  });
  const filesAvailable = () => workbench.available("files");
  const conversationFiles = createConversationFiles(sdk, () => filesAvailable() ? sessionKey() : null, (count) => {
    if (!workspaceOpen()) unreadFiles.update((prior) => Math.min(10, prior + count));
  });
  const browserAvailable = () => workbench.available("browser");
  const designAvailable = () => workbench.available("design");
  const showDesignOpener = () => designAvailable() && (effectiveMode() === "design" || !!designRouteRun());
  const trayAvailable = () => workbench.available("tray");
  let routed: string | null = null;
  effect(() => {
    const id = routeCanvas();
    if (!id) { routed = null; return; }
    if (id === routed || !workbench.available("canvas") || !sdk.chatForeground()) return;
    routed = id;
    workbench.openResource({ session: sessionKey() ?? "", kind: "canvas", id });
  });
  const pinningDraft = signal(false);
  async function pinDraft(entry: ReturnType<typeof attachments.files>[number]) {
    if (pinningDraft() || !trayAvailable()) return;
    pinningDraft.set(true);
    const origin = workbench.scope();
    const epoch = conversationEpoch;
    try {
      const payload = await draftAttachmentPayload(entry);
      if (!payload || !sdk.active() || epoch !== conversationEpoch || origin !== workbench.scope()) return;
      await pinTrayDraft(sdk, payload);
      if (sdk.active() && epoch === conversationEpoch && origin === workbench.scope()) selectWorkspace("tray");
    } catch {
      if (sdk.active() && epoch === conversationEpoch) notice.set(chinese() ? "无法固定此文件。" : "Could not pin this file.");
    } finally {
      if (sdk.active()) pinningDraft.set(false);
    }
  }
  async function pinFile(session: string, id: string) {
    const origin = workbench.scope();
    const epoch = conversationEpoch;
    try {
      await pinTrayArtifact(sdk, session, id);
      if (sdk.active() && epoch === conversationEpoch && origin === workbench.scope() && visibleWorkspace() === "files") selectWorkspace("tray");
    } catch {
      if (sdk.active() && epoch === conversationEpoch) notice.set(chinese() ? "无法固定此文件。" : "Could not pin this file.");
    }
  }
  const resyncingConversation = () => recovering() && !historyFailed();
  const awaitingApproval = () => approvals.pendingCount() > 0;
  const replying = () => agentChange()?.state !== "switching" && !recovering() && !awaitingApproval() && ((activeRun() && !canResume()) || sending() || !!settling());
  const replyLabel = () => {
    if (!chinese()) return "Aleph · replying";
    const tail = rows.get(keys().at(-1) ?? "")?.();
    if (tail?.kind === "tool") return "正在处理…";
    return settling() || (tail?.kind === "text" && tail.streaming && tail.text) ? "正在回复…" : "正在思考…";
  };
  const showNewConversation = () => !props.projectRoom && (!desktop() || !props.desktop?.showSidebar());
  const showHistoryTools = () => historyReady() && !waitingForAdmission();
  const showConversationTitleRow = () => roomProjectId() || horizontalSizeClass() === "compact" ||
    !desktop() || sessionKey() || touchLayout();
  const showConversationTools = () => resyncingConversation() || trayAvailable() || awaitingApproval() || replying() ||
    (sessionKey() && (showNewConversation() || showHistoryTools())) || showDesignOpener() || browserAvailable();
  const showContextFallback = () => !!sessionKey() && showHistoryTools() && !workbench.contextAvailable();
  const contextButton = () => (
    <PanelAction ref={(node) => { contextTrigger = node; }} class="shrink-0 flex-row gap-1.5"
      accessibilityLabel={chinese() ? "上下文" : "Context"} accessibilityDescription={contextDescription()} tooltip={contextDescription()}
      expanded={showContext()} onPress={() => showContext.set(!showContext())}>
      <ContextVial level={contextLevel} progress={currentProgress} omitted={hasOmissions} chinese={chinese} />
    </PanelAction>
  );
  const contextPanel = (close: () => void) => (
    <If when={sessionKey()}>
      <View class="gap-1">
        <View class="flex-row flex-wrap gap-2">
          <PanelMeta numeric>{() => vialShort(occupancy()) ?? contextStatus()}</PanelMeta>
          <Text class="text-xs text-muted-foreground" style={{ fontVariant: ["tabular-nums"] }}>{contextStatus()}</Text>
          <If when={cachePercentage() !== null}>
            <Text class="text-xs text-muted-foreground" style={{ fontVariant: ["tabular-nums"] }}>
              {() => `${chinese() ? "缓存" : "Cache"} ${cachePercentage()}%`}
            </Text>
          </If>
        </View>
        <If when={currentProgress() || hasOmissions()}>
          <Text class="text-xs text-foreground" style={{ fontVariant: ["tabular-nums"] }}>{progressDetail()}</Text>
        </If>
        <ContextSheet session={sessionKey} turnTokens={turnTokens} sdk={sdk} chinese={chinese}
          project={(raw) => model.contextView(raw)} close={close} />
      </View>
    </If>
  );
  const researchRun = () => {
    const run = activeRun();
    const route = turnRoute();
    return run && (effectiveMode() === "research" || (route?.mode === "research" && route.run_id === run)) ? run : null;
  };
  const discoverResearch = async () => {
    if (recovering()) return;
    const request = ++discovery;
    const run = researchRun();
    const key = sessionKey();
    const scope = workbench.scope();
    if (!run || !key || scope?.run !== run || scope.session !== key || !workbench.available("research") || team() || fullscreen() || thoughtTarget() || !sdk.chatForeground()) return;
    try {
      const items = await listResearch(sdk, key);
      const match = items.find(item => item.run_id === run);
      if (!match || request !== discovery || recovering() || !sdk.active() || scope !== workbench.scope() || run !== researchRun()) return;
      workbench.offerResource({ kind: "research", session: key, id: match.study_id }, run);
    } catch {
      // Manual selection shows read errors without displacing another workspace.
    }
  };
  effect(() => { void discoverResearch(); });
  effect(() => {
    if ((!workbench.available("sheet") && !workbench.available("document") && !workbench.available("catalog")) || !sdk.chatForeground() || !sessionKey() || team() || fullscreen() || thoughtTarget()) return;
    return sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { session_key: string; run_id?: string; kind: string; id: string };
      if (recovering() || topic !== "workbench.changed" || (event?.kind !== "sheet" && event?.kind !== "document" && event?.kind !== "surface") || event.session_key !== sessionKey() ||
          !event.run_id || event.run_id !== activeRun() || !event.id || (event.kind === "surface" && workbench.resource()?.key.kind === "surface" && workbench.resource()?.key.id === event.id) || (workbench.loaded()?.sheet?.key.kind === event.kind && workbench.loaded()?.sheet?.key.id === event.id)) return;
      workbench.offerResource({ session: event.session_key, kind: event.kind, id: event.id }, event.run_id);
    });
  });
  cleanup(sdk.on("research.changed", ({ topic, data }) => {
    if (topic === "research.changed" && (data as { session_key?: string } | null)?.session_key === sessionKey()) {
      void discoverResearch();
    }
  }));
  const recentTools = () => keys().slice(-100).reverse().flatMap((key) => {
    const row = rows.get(key)?.();
    return row?.kind === "tool" ? [row] : [];
  }).slice(0, 20);
  const toolStatus = (status: ToolRow["status"]) => (chinese()
    ? { pending: "等待中", running: "运行中", ok: "已完成", error: "失败" }
    : { pending: "Pending", running: "Running", ok: "Completed", error: "Failed" })[status];
  const restorableDrafts = computed(() => fullscreen() ? [] : sdk.chatDrafts());
  return (
    <View class={desktop() ? "flex-1 min-w-0 flex-row" : "flex-1 min-w-0 flex-row bg-background"}>
      <If when={!props.projectRoom && !desktop() && horizontalSizeClass() !== "compact" && !fullscreen() && !team()}>
        <PaneFrame role="navigation" class="w-60">{sessionWorkspace()}</PaneFrame>
      </If>
      <If when={team()}>{(selected) => <TeamConversationView sdk={sdk} team={selected} chinese={chinese} initialTask={requestedTask()} windowTop={windowTop()} preferredWorkspaceWidth={props.workspaceWidth()} onWorkspaceWidth={props.changeWorkspaceWidth}
        unreadRevision={id => unreadTeams().get(id) ?? 0} onHistoryRead={clearTeamUnread}
        close={() => team.set(null)} />}</If>
      <If when={thoughtTarget()}>
        {(target) => <ThoughtReader sdk={sdk} target={target()} chinese={chinese} close={() => thoughtTarget.set(null)} />}
      </If>
      <Workbench sdk={sdk} controller={workbench} hidden={team() !== null || thoughtTarget() !== null}
        windowTop={windowTop()}
        band={fullscreen() ? null : { unread: unreadFiles, toggle: toggleWorkspace, buttonRef: workspaceButtonRef,
          mainHandlesWindowDrag: transcriptAtWindowTop, onMainInsets }}
        preferredWidth={props.workspaceWidth()} onCommitWidth={props.changeWorkspaceWidth} chinese={chinese()} main={
      <PanelBleed enabled={transcriptAtWindowTop()}>
      <View onLayout={({ bounds }) => { paneWidth.set(bounds.size.width); paneHeight.set(bounds.size.height); }}
        class={fullTranscript() ? "flex-1 min-w-0 min-h-0" : desktop() ? "flex-1 min-w-0 gap-2 px-3 pb-3" : "flex-1 min-w-0 gap-2 p-4"}>
        <If when={fullTranscript()}>
          <View role="header" accessible accessibilityLevel={1} accessibilityLabel={conversationName()}
            class="absolute top-0 size-px pointer-events-none" />
        </If>
        <If when={!fullTranscript() && !fullscreen() && (showConversationTitleRow() || showConversationTools())}>
          <View class={desktop() ? "gap-1" : "gap-1 border-b border-border pb-2"}>
            <View class={showConversationTitleRow() ? "flex-row items-center gap-2" : "hidden"}>
              <If when={roomProjectId()}>{(id) =>
                <PanelAction tone="quiet" disabled={!canChangeConversation()}
                  onPress={() => {
                    if (props.projectRoom) props.projectRoom.back();
                    else sdk.navigate("aleph:projects", { project_id: id() });
                  }}>
                  <Text>{chinese() ? "返回项目" : "Back to project"}</Text>
                </PanelAction>
              }</If>
              <If when={horizontalSizeClass() === "compact" && !roomProjectId()}>
                <PanelAction tone="quiet" accessibilityLabel="Back to sessions" label="Sessions" disabled={!canChangeConversation()}
                  onPress={openSessions} />
              </If>
              <View class="flex-1 min-w-0">
                <If when={!desktop() || sessionKey()}>
                  <View role="header" accessible accessibilityLevel={1} accessibilityLabel={conversationName()}
                    testID="chat-conversation-title" tooltip={conversationName()}>
                    <Text accessibilityElementsHidden class="font-semibold text-foreground" style={{ numberOfLines: 2 }}>
                      {conversationName()}
                    </Text>
                  </View>
                </If>
              </View>
              <If when={touchLayout()}>
                <WorkspaceToggle open={visibleWorkspace() !== null} chinese={chinese()} icon={enlargedCompact()}
                  buttonRef={workspaceButtonRef} onPress={toggleWorkspace} unread={unreadFiles()} />
              </If>
            </View>
            <View class={showConversationTools() ? "flex-row flex-wrap items-center gap-2" : "hidden"}>
              <If when={resyncingConversation()}><Text class="text-xs text-muted-foreground">Resyncing conversation…</Text></If>
              <If when={trayAvailable()}>
                <PanelAction ref={rememberOpener("tray")} onPress={() => openWorkspaceFrom("tray")}
                  accessibilityLabel={chinese() ? "打开文件托盘" : "Open file tray"} expanded={visibleWorkspace() === "tray"}
                  label={chinese() ? "托盘" : "Tray"} />
              </If>
              <If when={awaitingApproval() && workbench.available("approvals")}>
                <PanelAction ref={rememberOpener("approvals")} onPress={() => openWorkspaceFrom("approvals")}>
                  <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{chinese() ? "等待审批" : "Waiting for approval"}</Text>
                </PanelAction>
              </If>
              <If when={replying()}>
                <ReplyStatus foreground={sdk.chatForeground} label={replyLabel()} />
              </If>
              <If when={sessionKey()}>
                <If when={showNewConversation()}>
                  <PanelAction tone="quiet" accessibilityLabel="Start new conversation" disabled={!canChangeConversation()}
                    onPress={startConversation} label="New conversation" />
                </If>
                <If when={showHistoryTools()}>
                  {contextButton()}
                  <If when={filesAvailable()}>
                    <PanelAction tone="quiet" ref={rememberOpener("files")}
                      onPress={() => openWorkspaceFrom("files")} accessibilityLabel={chinese() ? "打开会话文件" : "Open conversation files"}
                      expanded={visibleWorkspace() === "files"} label={chinese() ? "文件" : "Files"} />
                  </If>
                  <If when={workbench.available("activity")}>
                    <PanelAction ref={rememberOpener("activity")}
                      onPress={() => openWorkspaceFrom("activity")} expanded={visibleWorkspace() === "activity"}
                      label={chinese() ? "活动" : "Activity"} />
                  </If>
                </If>
              </If>
              <If when={showDesignOpener()}>
                <PanelAction ref={rememberOpener("design")} class="self-start" onPress={() => openWorkspaceFrom("design")}
                  label={chinese() ? "原型预览" : "Prototype preview"} />
              </If>
              <If when={browserAvailable()}>
                <PanelAction ref={rememberOpener("browser")} onPress={() => openWorkspaceFrom("browser")}
                  label={chinese() ? "打开浏览器" : "Browser"} />
              </If>
            </View>
          </View>
        </If>
        <If when={showContext()}>{contextPanel(closeContext)}</If>
        <If when={loading()}>
          <Text class="text-muted-foreground" style={{ marginTop: topInset(), marginLeft: columnInset() }}>Loading conversation…</Text>
        </If>
        <If when={!loading() && historyReady()}>
          <If when={(desktop() || props.welcome?.()) && !sessionKey() && keys().length === 0 && !sending() && !fullscreen()}
            else={<TranscriptList topInset={topInset()} columnInset={columnInset()} titleInsets={titleInsets()}
            dockHeight={fullTranscript() ? dockHeight() + 24 : 0} keys={() => visibleKeys().filter(k => !cleared().has(k) && (toolMode() !== "off" || rows.get(k)?.()?.kind !== "tool"))}
            jumpUser={jumpUser} verbose={verbose} showProgress={() => toolMode() !== "new"} expandedTools={expandedTools} callKeys={keys} group={group} groupAnchor={groupAnchor} row={(key) => rows.get(key)} sdk={sdk} session={sessionKey} revealPhase={revealPhase} typingSpeed={props.typingSpeed}
            onRevealPending={onRevealPending} fullscreen={fullscreen} inspectRequest={inspectTool} dismissInspectRequest={() => inspectTool.set(null)} setFullscreen={setFullscreen}
            liveArrivals={liveArrivals} followRequest={followRequest} recovering={recovering}
            liveTimeline={() => !!activeRun() || !!settling() || sending()}
            outcome={outcome} canViewOutcome={canViewOutcome} onOutcomeVisible={onOutcomeVisible} chinese={chinese}
            canJump={() => !fullscreen() && !thoughtTarget() && !showContext()}
            onThoughts={(run) => {
              const session = sessionKey();
              if (session && sdk.active()) thoughtTarget.set({ session, run });
            }}
            retryLastPrompt={retryLastPrompt}
            scrollback={scrolling} loadingOlder={loadingOlder} olderFailed={olderFailed}
            loadOlder={() => void loadOlder()} reloadLatest={() => void load()}
            canLoadOlder={() => !waitingForAdmission()}
            diagram={(source) => model.mermaidView(source) as Diagram}
            diff={diff} />}>
            <If when={props.welcome?.() && !draft()} else={<ChatHero chinese={chinese} seed={(prompt) => { draft.set(prompt); focusComposer(); }} />}>
              <View class="flex-1 items-center justify-center gap-3 px-4">
                <Text role="header" class="text-xl font-semibold text-foreground">{chinese() ? "AI 已接通" : "AI connected"}</Text>
                <Text class="text-muted-foreground">{chinese() ? "点击一句话发送，或直接输入你的想法。" : "Choose a message to send or type your own."}</Text>
                <If when={props.welcome?.() === "tools"}>
                  <PanelAction label={chinese() ? "帮我设置 Aleph" : "Help me set up Aleph"} onPress={() => {
                    props.dismissWelcome?.();
                    void sendMessage(chinese() ? "我第一次使用 Aleph，请先问我想做什么，再帮我设置。" : "I'm new to Aleph. Ask what I want to do, then help me set it up.");
                  }} />
                </If>
                <PanelAction tone="quiet" label={chinese() ? "你能帮我做哪些事？" : "What can you help me with?"} onPress={() => {
                  props.dismissWelcome?.();
                  void sendMessage(chinese() ? "你能帮我做哪些事？" : "What can you help me with?");
                }} />
              </View>
            </If>
          </If>
        </If>
        <If when={fullTranscript() && historyReady() && !loading() && !showHero()}>
          <EdgeFade edge="bottom" height={dockHeight() + 64} color={edgeColor()} />
        </If>
        <If when={transcriptAtWindowTop()}>
          <PanelTitleDragMargins width={columnInset()} />
        </If>
        <GrowingComposer floating={fullTranscript()} stackActions={stackedComposer()} width={paneWidth()} viewport={paneHeight()}
          fontFactor={props.fontFactor()} onDockHeight={dockHeight.set}
          inlineClass={fullscreen() ? "hidden" : wideComposer()
            ? `${panelCard()} gap-1.5 px-3 py-2` : stackedComposer() ? "gap-1" : "flex-row items-end gap-2"}
          tools={<>{composerTools()}{conversationActions()}</>}
          leading={<If when={!wideComposer() && !stackedComposer()}>{companion}{attach}</If>}
          input={(style, measure) => (
            <PanelInput
              style={style()} onContentSizeChange={({ size }) => measure(size.height)}
              ref={(node) => { composer = node; }}
              value={draft()}
              onPaste={({ text }) => mention.paste(text)} onSelectionChange={mention.selection.set}
              onChange={({ value }) => editComposer(value)}
              onFocus={() => thinking.focused.set(true)} onBlur={() => thinking.focused.set(false)}
              onCompositionChange={({ composing: active }) => {
                if (active) desktopControls?.cancelSidebarAutoFocus?.();
                composing = active;
                thinking.composing.set(active);
                if (!active) finishDirectMention();
              }}
              onKeyPress={({ key }) => {
                if (key !== "Escape" || composing || thinking.open()) return;
                if (mention.match()) mention.dismiss();
                else if (showCommands()) dismissedCommandDraft.set(draft());
                else if (canForceInsert()) void forceInsert();
                else if (!activeRun()) showAndFocusSessions(false);
              }}
              onSubmit={() => {
                // GTK submits only after its input method declines Enter. IBus
                // can commit the text without reporting the end of preedit to JS.
                if (platform.os === "linux") { composing = false; thinking.composing.set(false); finishDirectMention(); }
                void send();
              }}
              multiline
              submitBehavior="submit"
              onLayout={({ bounds }) => inputWidth.set(bounds.size.width)}
              placeholder={messagePlaceholder()}
              accessibilityLabel={chinese() ? "消息" : "Message"}
              autoFocus
              appearance={wideComposer() ? "plain" : undefined}
              class={fullTranscript() ? "" : wideComposer() ? "min-h-9 px-1 py-1.5" : stackedComposer() ? "min-h-10" : "flex-1"}
            />
          )}
          actions={<If when={fullTranscript()} else={
            <View class={wideComposer() ? "flex-row items-end gap-2" : "flex-row flex-wrap items-center gap-1"}>
              <If when={wideComposer()} else={<If when={stackedComposer()}>{companion}{attach}</If>}>
                <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">{composerTools()}</View>
              </If>
              {conversationActions()}{composerActions()}
            </View>
          }>{composerActions}</If>}>
        <If when={fullTranscript() && (resyncingConversation() || awaitingApproval() || replying() || showContextFallback() || currentProgress() || hasOmissions())}>
          <View class="flex-row flex-wrap items-center gap-2">
            <If when={resyncingConversation()}><Text class="text-xs text-muted-foreground">Resyncing conversation…</Text></If>
            <If when={awaitingApproval()}>
              <PanelAction ref={rememberOpener("approvals")} onPress={() => openWorkspaceFrom("approvals")}>
                <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{chinese() ? "等待审批" : "Waiting for approval"}</Text>
              </PanelAction>
            </If>
            <If when={replying()}><ReplyStatus foreground={sdk.chatForeground} label={replyLabel()} /></If>
            <If when={showContextFallback()} else={
              <If when={currentProgress() || hasOmissions()}>
                <ContextVial level={contextLevel} progress={currentProgress} omitted={hasOmissions} chinese={chinese} />
              </If>
            }>{contextButton}</If>
          </View>
        </If>
        <If when={!fullscreen() && activeRun()}>
          <If when={canResume()}>
            <PanelStatus message="Aleph reports no active run; the previous outcome is unknown." />
          </If>
          <If when={canResume()} else={
            <If when={missingPrefix()}>
              <PanelAction tone="quiet" class="self-start" onPress={() => void load()} label="Check live status" />
            </If>
          }>
            <PanelAction tone="quiet" class="self-start" onPress={() => apply(model.resumeComposing() as Patch)}
              label="Resume composing" />
          </If>
        </If>
        <If when={missingPrefix()}><PanelStatus message="Earlier live updates may be missing." /></If>
        <If when={unconfirmed()}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="min-w-0 text-sm text-muted-foreground">Some turns are not yet confirmed in history.</Text>
            <PanelAction class="shrink-0" onPress={() => void load()} label="Refresh history" />
          </View>
        </If>
        <If when={droppedUnconfirmed()}><PanelStatus message="The oldest unconfirmed turn exceeded the preview limit." /></If>
        <If when={limited()}><PanelStatus message="Some earlier tool details are unavailable." /></If>
        <If when={haltLabel()}>{(label) => <PanelStatus message={"Run ended: " + label()} />}</If>
        <If when={!fullscreen() && !projectConversation()}>
          <DirectoryStatus state={directory} chinese={chinese()} draftPath={sessionKey() ? null : initialDirectory()}
            defaultInMenu={!!defaultDirectoryPath()} disabled={workingDirectoryDisabled()} />
        </If>
        <If when={providers()}>{current => <View class="gap-1">
          <Scroll class="max-h-40"><Each of={current().ids}>{id => <PanelAction onPress={() => providers.set({ ...current(), selected: id() })} disabled={current().busy}>
            <Text class={id() === current().selected ? "font-bold" : ""}>{id()}</Text>
          </PanelAction>}</Each></Scroll>
          <View class="flex-row gap-2">
            <PanelAction disabled={current().busy} onPress={() => { void refreshProvider(); }}><Text>{chinese() ? "刷新提供方" : "Refresh provider"}</Text></PanelAction>
            <PanelAction onPress={() => providers.set(null)}><Text>{chinese() ? "关闭" : "Close"}</Text></PanelAction>
          </View>
        </View>}</If>
        <If when={noticeText()}>{(text) => <PanelStatus error={typeof notice() === "string"} message={text()} />}</If>
        {props.openProviderSettings && /provider|model[_ ]not[_ ]found|api[_ ]key|quota|authentication|模型|密钥|余额/i.test(noticeText() ?? "") && (
          <PanelAction tone="quiet" label={chinese() ? "检查 AI 连接" : "Check AI connection"} onPress={() => props.openProviderSettings?.()} />
        )}
        <If when={appearanceReceipt()}>{(text) => <PanelStatus message={text()} />}</If>
        <If when={!!appearanceMenu()}>
          <View class="flex-row flex-wrap gap-1">
            <Each of={appearanceChoices()} key={item => item.next}>{item => (
              <PanelAction tone="quiet" label={item().label} onPress={() => {
                const next = item().next;
                if (!next.startsWith("/")) return appearanceMenu.set(next);
                draft.set(next);
                focusComposer();
              }} />
            )}</Each>
            <PanelAction tone="quiet" label={chinese() ? "关闭设置选项" : "Dismiss choices"} onPress={() => appearanceMenu.set("")} />
          </View>
        </If>
        <If when={fullscreen() ? null : turnRoute()}>{(route) =>
          <PanelStatus message={modeRouteLabel(route(), !!activeRun(), chinese())} />
        }</If>
        <If when={modeHelp()}>{(text) => <PanelStatus message={text()} />}</If>
        <If when={historyError()}>{text => <PanelStatus error message={text()} />}</If>
        <If when={!fullscreen() && historyFailed()}>
          <PanelAction tone="quiet" class="self-start" onPress={() => { void load(); }} label="Retry history" />
        </If>
        <If when={restorableDrafts().length > 0}>
          <Scroll class="max-h-24 shrink-0" scrollbar>
            <Each of={restorableDrafts()} key={item => item.draft}>{(item, index) => {
              const label = () => {
                const choice = item();
                if (choice.status === "unknown") return chinese() ? "恢复发送结果未知的草稿" : "Restore unconfirmed draft";
                if (choice.status === "failed") return chinese() ? "恢复发送失败的草稿" : "Restore failed draft";
                const saved = chinese() ? "返回已保留的草稿" : "Return to saved draft";
                return choice.summary === undefined ? saved : `${saved} ${index() + 1} · ${choice.summary}`;
              };
              return <PanelAction tone="quiet" class="self-start max-w-full" accessibilityLabel={label()} disabled={!canChangeConversation()}
                onPress={() => switchConversation(null, false, { restoreDraft: item().draft })}>
                <Text class="truncate text-sm text-foreground">{label()}</Text>
              </PanelAction>;
            }}</Each>
          </Scroll>
        </If>
        <If when={!fullscreen() && sdk.chatSendUnknown(sessionKey())}>
          <View class="flex-row items-center gap-2">
            <PanelStatus message="A send may have reached Aleph. Check Sessions before sending again." />
            <PanelAction tone="quiet" accessibilityLabel="Dismiss send notice" onPress={() => sdk.dismissChatSendUnknown(sessionKey())} label="Dismiss" />
          </View>
        </If>
        <If when={!fullscreen()}>
          <Scroll class={wideComposer() ? "shrink-0" : plan() || directory.correction() ? "max-h-16 shrink-0" : "max-h-48 shrink-0"} scrollbar>
            <View class="gap-2">
              <Questionnaire state={clarification} fontFactor={props.fontFactor} />
              <If when={visibleWorkspace() !== "approvals" && historyReady() && !waitingForAdmission() && sessionKey()}>
                <ExecutionApprovalList state={approvals} />
              </If>
              <If when={!wideComposer()}>{pickModel}{pickMode}{pickTier}{pickReasoning}{pickWorkingDirectory}</If>
            </View>
          </Scroll>
          <View class="gap-1">
            <If when={attachments.files().length > 0}>
              <Text class="text-xs text-muted-foreground">512 KiB per message</Text>
            </If>
            <Each of={attachments.files()} key={(entry) => entry.id}>
              {(entry) => (
                <View class="flex-row items-center gap-2">
                  <If when={draftAttachmentImage(entry())}>{(src) => (
                    <Image src={src()} class="h-12 w-16 rounded" style={{ objectFit: "contain" }}
                      accessibilityLabel={chinese() ? "已选元素截图" : "Selected element screenshot"} />
                  )}</If>
                  <Text class="flex-1 text-sm text-foreground">{draftAttachmentName(entry())}</Text>
                  <If when={trayAvailable() && (!("capture" in entry()) || !!draftAttachmentImage(entry()))}>
                    <PanelAction disabled={pinningDraft()}
                      accessibilityLabel={`${chinese() ? "固定" : "Pin"} ${draftAttachmentName(entry())}`} onPress={() => void pinDraft(entry())}
                      label={chinese() ? "固定" : "Pin"} />
                  </If>
                  <PanelAction tone="quiet" disabled={attachments.picking()} accessibilityLabel={`Remove ${draftAttachmentName(entry())}`}
                    onPress={() => attachments.remove(entry().id)} label="Remove" />
                </View>
              )}
            </Each>
            <If when={attachments.error()}>{(error) => <PanelStatus error message={error()} />}</If>
          </View>
        </If>
        <If when={!fullscreen() && !team() && !thoughtTarget() && historyReady() ? sessionKey() : null}>
          {(key) => <RunActivity sdk={sdk} session={key()} chinese={chinese} revision={workflowRevision()} projectId={roomProjectId()}
            agentRevision={() => projectConversation() ? undefined : binding()?.revision} onAnswered={() => void load()} onOpenTask={(runId, id, target) => {
            if (!target) return;
            openTeam(target, { runId, id });
          }} />}
        </If>
        <If when={!fullscreen() && visibleWorkspace() !== "activity" && historyReady() && !waitingForAdmission() ? sessionKey() : null}>
          <Activity plan={visiblePlan} nodes={children} canOpen={canChangeConversation} fontFactor={props.fontFactor} openChild={openChild}
            chinese={chinese} planExpanded={planExpanded} togglePlan={() => planExpanded.update((open) => !open)} retryPlan={retryPlan} />
        </If>
        <If when={!fullscreen() && (queuedFollowUps().length > 0 || recoverableDrafts().length > 0)}>
          <PanelFloat inset class="px-3 py-1.5"><Scroll class="max-h-36">
            <If when={queuedFollowUps().length > 0}>
              <Text class="text-xs text-muted-foreground" accessibilityLiveRegion="polite">
                {() => chinese() ? `待发送 ${queuedFollowUps().length} 条` : `Queued follow-ups (${queuedFollowUps().length})`}
              </Text>
            </If>
            <Each of={queuedFollowUps().filter(entry => entry.message || entry.owned)} key={entry => entry.run_id}>
              {entry => <View class="flex-row flex-wrap items-center gap-1">
                <Text class="min-w-0 flex-1 text-sm text-foreground" style={{ numberOfLines: 1 }}>
                  {entry().message || (chinese() ? "仅附件" : "Attachments only")}
                </Text>
                <If when={entry().directory}>{(origin) =>
                  <Text class="max-w-48 truncate text-xs text-muted-foreground" accessibilityLabel={origin().cwd}>
                    {chinese() ? `提交目录 · ${origin().cwd ?? "智能体默认目录"}` : `Queued in ${origin().cwd ?? "agent default folder"}`}
                  </Text>
                }</If>
                <If when={entry().owned && queueControls()}>
                  <PanelAction tone="quiet" testID={`queued-edit-${entry().run_id}`} disabled={draftQueueBusy()} onPress={() => void changeQueuedDraft(entry(), "edit")}>
                    <Text>{chinese() ? "取回编辑" : "Edit draft"}</Text>
                  </PanelAction>
                  <PanelAction tone="quiet" testID={`queued-remove-${entry().run_id}`} disabled={draftQueueBusy()} onPress={() => void changeQueuedDraft(entry(), "remove")}>
                    <Text>{chinese() ? "移除" : "Remove"}</Text>
                  </PanelAction>
                </If>
              </View>}
            </Each>
            <Each of={recoverableDrafts()} key={item => item.recovery_id}>{item => {
              const confirm = () => pendingAcknowledgements().has(item().recovery_id);
              return <PanelAction tone="quiet" disabled={draftQueueBusy() || (!confirm() && !canRecoverDraft())}
                onPress={() => void claimRecoveredDraft(item())}>
                <Text>{confirm() ? (chinese() ? "确认取回" : "Confirm recovery") : (chinese() ? "取回草稿" : "Recover draft")}</Text>
              </PanelAction>;
            }}</Each>
          </Scroll></PanelFloat>
        </If>
        <If when={desktopHost && !projectConversation() && currentAgent() && currentAgent() !== "main"}>
          <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{`@${currentAgent()}`}</Text>
        </If>
        <If when={unavailableAgent()}>{id => <PanelStatus error message={chinese()
          ? `@${id()} 不可用。输入 @ 选择其他 Agent。` : `@${id()} is unavailable. Type @ to choose another agent.`} />}</If>
        <If when={agentChange()?.state === "switching"}>
          <PanelStatus message={chinese() ? "正在切换 Agent…" : "Switching agents…"} />
        </If>
        <If when={switchReason()}>{reason => <View class="flex-row flex-wrap items-center gap-1">
          <PanelStatus error message={switchMessage(reason(), chinese())} />
          <If when={sessionKey()}>
            <PanelAction tone="quiet" label={chinese() ? "刷新当前 Agent" : "Refresh current agent"}
              onPress={() => { mention.retry(); void load(); }} />
          </If>
          <If when={!roomProjectId()}>
            <PanelAction tone="quiet" label={chinese() ? "新建独立聊天" : "Start independent chat"} onPress={startConversation} />
          </If>
          <If when={!agentChange() || agentChange()?.state === "failed"}>
            <PanelAction tone="quiet" label={draftTarget() && binding()
              ? (chinese() ? `确认目标 @${currentAgent()}` : `Confirm agent @${currentAgent()}`)
              : (chinese() ? "继续编辑" : "Resume editing")}
              onPress={() => { mention.dismiss(); draftTarget.set(null); agentChange.set(null); focusComposer(); }} />
          </If>
        </View>}</If>
        <If when={mention.match() && !agentChange() && !switchBlock()}>
          <If when={mention.failed()} else={
            <AgentSuggestions kind="direct" agents={mention.agents} query={() => mention.match()?.query ?? ""}
              focused={thinking.focused} chinese={chinese} dismiss={mention.dismiss} select={agent => void selectDirectAgent(agent.id)} />
          }>
            <PanelAction tone="quiet" label={chinese() ? "重新加载 Agent" : "Reload agents"} onPress={mention.retry} />
          </If>
        </If>
        <If when={showCommands()}>
          <ChatCommands sdk={sdk} draft={draft} load={commands} thinking={thinking.levels}
            chinese={chinese} modeIds={() => modeCatalog()?.ids ?? []}
            ensureCatalog={() => { void loadModeCatalog(); }}
            select={(text, choice) => {
              selectedCommand = choice.internal_id ? { word: choice.syntax.slice(1).toLowerCase(), identity: commandIdentity(choice) } : null;
              batch(() => { dismissedCommandDraft.set(text); draft.set(text); });
              focusComposer();
            }} />
        </If>
        </GrowingComposer>
      </View>
      </PanelBleed>} render={{
        context: () => contextPanel(closeWorkspace),
        catalog: () => <CatalogPanel sdk={sdk} session={sessionKey()!} id={workbench.resource()?.key.id}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("catalog")}
          modelOverride={selectedModelOverride} agentBinding={() => projectConversation() ? null : binding()}
          send={(request, recovery) => {
            if (request.session_key !== sessionKey() || visibleWorkspace() !== "catalog" || team() ||
              (roomProjectId() && request.project_id !== roomProjectId())) return Promise.resolve("refused");
            return recovery ? recoverCatalogSend(request)
              : sendMessageInternal(request.message, undefined, undefined, { catalogRequest: request });
          }} />,
        trade: () => <TradePanel sdk={sdk} key={sessionKey()!} readOnly={!sdk.workspaceViews().some(v => v.id === "trade" && v.permissions.includes("workbench.trade"))} />,
        document: () => <SheetPane kind="document" sdk={sdk} session={sessionKey()!} chinese={chinese} draft={workbench.loaded()?.sheet}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("document")} />,
        sheet: () => <SheetPane sdk={sdk} session={sessionKey()!} chinese={chinese} draft={workbench.loaded()?.sheet}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("sheet")}
          feedback={text => {
            if (workbench.loaded()?.sheet?.key.session !== sessionKey() || visibleWorkspace() !== "sheet") return;
            draft.set(draft() ? `${draft()}\n${text}` : text);
            workbench.close();
          }} />,
        files: () => <ConversationFiles openOffice={key => workbench.openResource(key)} sheets={workbench.available("sheet") ? () => workbench.directory("sheet") : undefined} sessionKey={sessionKey()!} projectId={activeProjectId()} sdk={sdk} chinese={chinese}
          files={conversationFiles} pin={trayAvailable() ? (id) => pinFile(sessionKey()!, id) : undefined} />,
        research: () => <ResearchPane sdk={sdk} sessionKey={sessionKey()!} chinese={chinese} run={researchRun}
          selected={workbench.loaded()?.research ?? null} viewport={workbench.viewport()} capture={workbench.capture}
          historyOnly={researchHistory} openHistory={explicit => {
            researchHistory = explicit;
            workbench.directory("research");
          }} openStudy={item => {
            researchHistory = false;
            workbench.openResource({ kind: "research", session: item.session_key, id: item.study_id });
          }} />,
        tray: () => <WorkspaceTray sdk={sdk} chinese={chinese()} capacity={attachments.capacity}
          attachmentTarget={() => attachments.picking() ? null : String(conversationEpoch)}
          attach={attachments.addEncoded} attached={closeWorkspace} />,
        design_draft: () => <CanvasLibrary sdk={sdk} designSession={sessionKey()!} designInstance={workbench.loaded()?.designInstance}
          requestedCanvas={workbench.resource()?.key.id}
          canSend={canSend} send={sendMessage} draft={() => designTitle} setDraft={value => { designTitle = value; }}
          initial={workbench.loaded()?.canvas} viewport={workbench.viewport()} capture={workbench.capture}
          onSelect={id => id ? workbench.openResource({ kind: "design_draft", session: sessionKey()!, id }) : workbench.directory("design_draft")} />,
        canvas: () => <CanvasLibrary sdk={sdk} requestedCanvas={workbench.resource()?.key.id} canSend={canSend} send={sendMessage}
          draft={() => canvasTitle} setDraft={value => { canvasTitle = value; }}
          initial={workbench.loaded()?.canvas} viewport={workbench.viewport()} capture={workbench.capture}
          onSelect={id => id ? workbench.openResource({ kind: "canvas", session: sessionKey() ?? "", id }) : workbench.directory("canvas")} />,
        browser: () => <BrowserWorkspace sdk={sdk} beginFeedback={designAvailable() ? () => beginDesignCapture("browser") : undefined}
          selectedTab={workbench.loaded()?.selectedTab ?? browserTab()}
          initialTabs={workbench.loaded()?.tabs}
          onSelectTab={id => { browserTab.set(id); workbench.rememberBrowser(id); }} onBinding={(available) => { if (!available) browserTab.set(null); }} />,
        activity: () =>
          <Scroll class="flex-1 min-h-0" scrollbar>
            <View class="gap-2 p-3">
              <Activity plan={visiblePlan} nodes={children} canOpen={canChangeConversation}
                fontFactor={props.fontFactor} expanded openChild={openChild} chinese={chinese} retryPlan={retryPlan} />
              <If when={recentTools().length > 0} else={
                <PanelEmpty text={chinese() ? "暂无近期工具调用" : "No recent tool calls"} />
              }>
                <Text class="text-sm font-semibold text-foreground">{chinese() ? "近期工具调用" : "Recent tool calls"}</Text>
                <Each of={recentTools()} key={(row) => row.key}>
                  {(row) => <PanelAction onPress={() => inspectTool.set({ key: row().key })}
                    label={`${row().display_name} · ${toolStatus(row().status)}`} />}
                </Each>
              </If>
            </View>
          </Scroll>,
        approvals: () => <Scroll class="flex-1 min-h-0" scrollbar>
          <View class="gap-2 p-3"><ExecutionApprovalList state={approvals} showEmpty /></View>
        </Scroll>,
        design: () => <DesignPreview sdk={sdk} sessionKey={sessionKey()!} chinese={chinese} beginCapture={beginDesignCapture} />,
      }} />
    </View>
  );
}
