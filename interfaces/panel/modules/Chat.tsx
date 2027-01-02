import { canQuote, designPick, includesRange, type SourceFeedback, type SourceView, currentSource, selectionView, sourceGrant, isSheetSelection, isWorkspaceSelection, workspaceFeedback, watchSelectionRevisions } from "./chat/workspaceSelection";
import { receiptMessage, type ReceiptFields, MessageError, terminationReason, type MessageRef, type Translator } from "../i18n";
import { TradePanel } from "./chat/TradePanel";
import { readSheet, type CatalogSend, sheetAvailable } from "./chat/workbenchDraft";
import { reviewAllowed, reviewKey, reviewSlot, type CodeReference } from "./chat/codeReview";
import { currentLines } from "./chat/WorkspaceComposition";
import { applicationGrant, CatalogPanel, catalogMemory, readCatalog } from "./chat/CatalogView";
import { matchesAnswer, type AnswerSheets } from "./chat/AnswerSheets";
import { SheetPane } from "./chat/SheetEditor";
// Core owns committed history. Rust folds authorized live presentation into
// the same list, while TSX owns RPC lifetimes and composer interaction.
import { batch, cleanup, computed, effect, horizontalSizeClass, host, Image, keymap, platform, reduceMotion, Scroll, signal, type InputRef, type Signal, type ViewRef, Text, token, untracked, View } from "nsh";
import { ChatModel, PanelModel } from "aleph/panel";
import { paneBackdrop, type Density, type DiffViewMode } from "../shell/prefs";
import { bleedTopInset, PanelTitleDragMargins } from "../ui/TitleBand";
import { chatGlass, EdgeFade, floatingToolClass, NavigationRow, PanelAction, PanelBleed, panelCard, panelGround, PanelEmpty, PanelFloat, PanelInput, PanelStatus, touchLayout } from "../ui";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import { Workbench, createWorkbench } from "./chat/Workbench";
import { WorkspaceToggle } from "../shell/WorkspacePane";
import { sessions as worktreeSessions, type Snapshot as WorktreeSnapshot } from "./worktrees/selection";
import { readAgentBinding, selectionDenied, type FeedbackRequest, type ChatComposerState, type AgentBinding, AUTH_REQUIRED, AUTH_FAILED, HOST_UNAVAILABLE, PERMISSION_DENIED, RESOURCE_NOT_FOUND, SESSION_BUSY, type PanelEvent, type PanelSdk, RpcError } from "../shell/sdk";
import type { ComposerVoiceScope } from "./voiceTurn";
import { readOutcome, ReplyStatus, type OutcomeRef, type SessionOutcome } from "./chat/SessionActivity";
import { GrowingComposer } from "../ui/GrowingComposer";
import { chatColumnWidth, chatToolDisplay } from "../ui/chatColumn";
import { TranscriptList, type RenderedTranscript } from "./chat/TranscriptList";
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
import { Sessions, title, type SessionRow } from "./Sessions";
import { Recovery, recoveryControls, type RecoveryView } from "./chat/Recovery";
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
import { SendArrow, VoiceOrb } from "./chat/ComposerIcons";
import { vialLevel, vialShort, vialStatus } from "./chat/vialLevel";
import { CanvasLibrary, type CanvasTitleDraft } from "./chat/CanvasLibrary";
import { BrowserWorkspace, type BrowserWorkspaceTab } from "./chat/BrowserWorkspace";
import { DesignPreview, type DesignCapture } from "./chat/DesignPreview";
import type { CanvasAttachment, CanvasSendResult } from "./chat/CanvasEditor";
import { ConversationFiles, createConversationFiles, exportConversationArtifact, saveConversationMarkdown } from "./chat/ConversationFiles";
import { conversationFileHost } from "./chat/conversationExport";
import { ModelPicker, ModelResolution, type ChatModelChoice, type ResolvedModel } from "./chat/ModelPicker";
import { createThinking, ReasoningPicker } from "./chat/ReasoningPicker";
import { ChatSessionOptions, readExecutionTierCatalog } from "./chat/ChatSessionOptions";
import { modeLabel, modeRouteLabel, readModeCatalog } from "./chat/modeCommands";
import { modeRouteForTurn, parseModeCommand, resolveModeValue, type ModeCatalog, type ModeCommand, type ModeRoute } from "./chat/sessionModes";
import { ComposerChoice, ComposerPopover, composerTrigger } from "./chat/ComposerPopover";
import { ComposerProjects, DirectoryStatus } from "./chat/ComposerProjects";
import { createSessionDirectory, type DirectoryChoice, directoryPath, parseDirectoryCommand } from "./chat/directory";
import { Voice, type ComposerVoiceHold } from "./Voice";
import { createExecutionApprovals, ExecutionApprovalList } from "./chat/ExecutionApprovals";
import { ATTACHMENT_LIMIT_ERROR, attachmentsWithinLimit, encodedAttachmentsWithinLimit, createDraftAttachments, type DraftFile, draftAttachmentImage, draftAttachmentName, draftAttachmentPayload, withDesignFeedback } from "./chat/draftAttachments";
import { ResearchPane } from "./chat/ResearchPane";
import { listResearch } from "./chat/research";
import { pinTrayArtifact, pinTrayDraft, WorkspaceTray } from "./chat/WorkspaceTray";
import { Questionnaire } from "./chat/Questionnaire";
import { appearanceReceiptSignal, dispatchAppearanceCommand, isAppearanceCommand } from "./chat/appearanceCommand";
import { useClarification } from "./chat/clarification";
import { applicationReceipt, createHistoryResults, type HistoryResult, appendFeedback, evidenceRow, sameResource, toolObjects, type EvidenceRef, type ResultActions, type ResultLink, type SelectionFeedback } from "./chat/workspaceReferences";
import { Diff, type Change, type DiffSource } from "./chat/Diff";
import { offlineBlock, withAnswerEdits, type AnswerRow } from "./chat/ChatAnswer";
import type { Diagram } from "./chat/MessageBody";
import { newIdempotencyKey } from "./chatIdempotency";

function historyDenied(failure: unknown): failure is RpcError {
  return failure instanceof RpcError && [AUTH_REQUIRED, AUTH_FAILED, PERMISSION_DENIED, RESOURCE_NOT_FOUND].includes(failure.code);
}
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
  session_instance?: string;
  context_progress?: unknown;
  outcome?: SessionOutcome | null;
  outcome_without_reply?: boolean;
  session_key: string;
  canonical_session_key?: string;
  plan?: unknown;
  plan_stamp?: unknown;
  messages: (HistoryResult & {
    role: string; run_id?: string; message_id?: string; timestamp?: string; author_agent_id?: string;
    workspace_feedback?: { version?: number; items?: { component?: string }[] };
    content?: string; context_tokens?: number; context_window?: number; total_tokens?: number;
  })[];
  active_run?: string | null;
  pending?: QueuedFollowUp[];
  recoverable_drafts?: RecoverableDraft[];
  queue_controls?: boolean;
  session?: {
    recovery?: RecoveryView | null;
    agent_binding?: AgentBinding | null; agent_id?: string | null; mode?: string | null; fixed_mode?: string | null;
    default_mode?: string | null; mode_route?: ModeRoute | null; exec_tier?: string | null; project_id?: string | null;
    last_run?: { disposition?: string; run_id?: string | null } | null;
  };
  run_observation?:
    | { status: "snapshot" | "changes"; cursor: string; markers: { phase: string; run_id: string }[] }
    | { status: "resync_required" | "unavailable" };
};

type SourceGrants = Record<SourceView, string | null>;
type HistoryRead = { history: History; sources: SourceGrants; reviewGrant: string | null; grant: string | null };

type Occupancy = { used?: number; window: number };

type TextRow = {
  kind: "text"; key: string; role: string; text: string; streaming: boolean;
  author_agent_id?: string; assistant_run_id?: string; settled_run_id?: string;
  evidence?: CodeReference[];
  workspace_feedback?: { ranges: number; cells: number; component?: undefined } | { ranges: number; component: "paragraph" | "chart" | "evidence" };
};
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
export type ChatRow = TextRow | ToolRow | AnswerRow;
type RunState = {
  activeRun: string | null; missingPrefix: boolean; unconfirmed: boolean; droppedUnconfirmed: boolean; canResume: boolean;
  requestAnswerHistory?: boolean;
};
type VisibleSplice = { remove: string[]; insert: string[]; before?: string };
type PlanPatch = Partial<Plan> & { planRequest?: number };
type Patch = RunState & PlanPatch & ReceiptFields & {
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

export function submitComposer(
  os: typeof platform.os, composing: Signal<boolean>, finishDirectMention: () => void, send: () => void,
) {
  // GTK submits only after its input method declines Enter. IBus can
  // commit text without reporting the end of preedit to JS.
  if (os === "linux") {
    composing.set(false);
    finishDirectMention();
  } else if (composing()) return;
  send();
}

export function Chat(props: {
  t: Translator;
  welcome?: () => "chat" | "tools" | undefined;
  dismissWelcome?: () => void;
  openProviderSettings?: () => void;
  sdk: PanelSdk;
  registerFilterFocus?: import("../shell/ListFilter").FilterFocusRegistration;
  setReaderMode: (active: boolean) => void;
  canvasRoute?: () => string | null;
  projectRoom?: { draft: Signal<string>; back: () => void; unavailable: () => void };
  voiceAvailable: () => boolean;
  desktop?: {
    belowHeader: () => boolean;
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
  const haltToken = signal<string | null>(null);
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
  const resolution = signal<{ run: string; model: ResolvedModel } | null>(null);
  type SendEvents = { model?: ResolvedModel; canvas?: CanvasReveal; context?: PendingContextFrame; window?: RequestWindow };
  let pendingSendEvents: Map<string, SendEvents> | null = null;
  const holdSendEvent = (run: string, event: SendEvents) => {
    if (!pendingSendEvents) return;
    const prior = pendingSendEvents.get(run);
    pendingSendEvents.delete(run);
    if (pendingSendEvents.size >= 16) pendingSendEvents.delete(pendingSendEvents.keys().next().value!);
    pendingSendEvents.set(run, { ...prior, ...event });
  };
  function applicationSession() {
    const chat = chatInstance();
    return sessionReady() && !applicationHistoryStale() && !historyFailed() && !recovering() && chat?.key === sessionKey() ? chat : null;
  }
  const workbench = createWorkbench({
    applicationSession,
    reviewInstance, onRetainInstance: retainSheetInstance, fullTranscript: () => fullTranscript(),
    sdk, t: props.t, session: () => sessionKey(), project: () => roomProjectId() ?? activeProjectId(),
    ready: () => sessionReady(), run: () => activeRun(), fullscreen: () => !!fullscreen(), team: () => !!team(),
    compact: () => horizontalSizeClass() === "compact", hidden: () => !!thoughtTarget(), editing: () => thinking.focused() && !!draft(), composing: () => composing(), dirty: () => !!draft() || attachments.files().length > 0,
    focusComposer: () => focusComposer(), openerVisible: view => view === "design" ? showDesignOpener() : view === "approvals" ? awaitingApproval() :
      view === "activity" || view === "files" ? showHistoryTools() : true,
    onShow: () => unreadFiles.set(0),
    onReset: () => {
      canvasTitle = null;
      designTitle = null;
      researchHistory = false;
      browserTab.set(null);
      unreadFiles.set(0);
      pendingSendEvents = null;
    },
  });
  const { open: workspaceOpen, visible: visibleWorkspace, from: openWorkspaceFrom, remember: rememberOpener,
    button: workspaceButtonRef, toggle: toggleWorkspace, hide: hideWorkspace,
    reset: resetWorkspace, select: selectWorkspace } = workbench;
  const setFullscreen = (key: string | null) => {
    const apply = () => {
      if (key) showContext.set(false);
      fullscreen.set(key);
      props.setReaderMode(key !== null);
    };
    if (key) hideWorkspace(apply);
    else apply();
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
  const taskId = typeof intent?.worktree_id === "string" ? intent.worktree_id : null;
  const projectConversation = () => taskId !== null || roomProjectId() !== null || activeProjectId() !== null;
  const appearanceReceipt = appearanceReceiptSignal(props.t);
  const appearanceMenu = signal("");
  const clarification = useClarification(sdk, sessionKey, props.t, result => appearanceReceipt.set(result));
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
  const feedbackOwner = signal<string | null>(null);
  const historySources = signal<SourceGrants | null>(null);
  const researchReadGeneration = signal(0);
  const historyReady = signal(sessionKey() === null);
  const reservedTask = signal(!!taskId);
  const outcome = signal<SessionOutcome & { row: string | null } | null>(null);
  const acknowledged = new Map<string, string>();
  const acknowledging = new Set<string>();
  const canViewOutcome = () => sdk.chatForeground() && historyReady() && !historyFailed() && !loading() &&
    !recovering() && !waitingForAdmission() && !fullscreen() && !thoughtTarget() && !showContext() &&
    !team() && !voiceOpen() && !conversationActionsOpen() && !confirmingClear() && !tierPickerOpen() &&
    !visibleWorkspace() && !workbench.picking() && !scrolling().needsLatest;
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
  const approvals = createExecutionApprovals(sdk, () => historyReady() && !reservedTask() && !waitingForAdmission() ? sessionKey() : null);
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
  const notice = signal<string | MessageRef | { info: MessageRef } | null>(null);
  const noticeError = () => {
    const value = notice();
    return typeof value === "string" || (value !== null && !("info" in value));
  };
  const noticeText = () => {
    const value = notice();
    if (value === null || typeof value === "string") return value;
    const message = "info" in value ? value.info : value;
    return props.t(message);
  };
  const retryProvenance = signal<{ session: string; run: string; text: string; attachments: boolean; receipt?: string } | null>(null);
  const lastCommittedPrompt = signal<{ run: string; text: string } | null>(null);
  const draftText = props.projectRoom?.draft ?? signal("");
  const draftOwner = signal<string | undefined>(undefined);
  // Keep the original composer while history is pending. Only expose confirmed feedback.
  function confirmedFeedback(owner?: string) {
    return !owner || (historyReady() && owner === feedbackTextOwner());
  }
  const draft: Signal<string> = Object.assign(
    () => confirmedFeedback(draftOwner()) ? draftText() : "",
    {
      set: (text: string) => batch(() => {
        discardRecovery(owner => !confirmedFeedback(owner));
        draftOwner.set(undefined);
        draftText.set(text);
      }),
      update: (change: (value: string) => string) => draft.set(change(draft())),
    },
  );
  function restoreComposerText(state: ChatComposerState | null) {
    batch(() => {
      if (untracked(draftOwner) !== state?.textOwner) draftOwner.set(state?.textOwner);
      draftText.set(state?.text ?? "");
    });
  }
  const dismissedCommandDraft = signal<string | null>(null);
  const attachmentLimit = { key: "chat_shell.attachment_limit", args: undefined } as const;
  const attachments = createDraftAttachments(sdk.active, undefined,
    () => sdk.chatAttachmentReservations?.(sessionKey()) ?? [],
    file => !("recoveryOwner" in file) || confirmedFeedback(file.recoveryOwner),
    () => { if (!confirmedFeedback(draftOwner())) restoreComposerText(null); });
  function attachmentDisplayName(entry: DraftFile) {
    const name = draftAttachmentName(entry);
    if (!("selection" in entry)) return name;
    const references = attachments.files().filter(file => "selection" in file);
    if (!references.some(file => file.id !== entry.id && file.selection.summary === name)) return name;
    const index = references.findIndex(file => file.id === entry.id) + 1;
    return props.t("chat.panel.numbered_reference", { index: String(index), name });
  }
  // Discard only the original recovery. A pending picker and later edits belong to the current draft.
  function discardRecovery(discard: (owner: string) => boolean) {
    const owner = draftOwner();
    if (owner && discard(owner)) restoreComposerText(null);
    const retained = attachments.retained();
    const keep = retained.filter(file => !("recoveryOwner" in file && file.recoveryOwner && discard(file.recoveryOwner)));
    if (keep.length !== retained.length) attachments.retained.set(keep);
  }
  function discardOtherInstances(instance: string) {
    discardRecovery(owner => JSON.parse(owner)[1] !== instance);
  }
  const draftSelection = signal(0);
  let observedSession = sessionKey();
  let observedComposer = sdk.chatComposer(observedSession);
  const firstTurn = observedSession === null ? observedComposer?.firstTurn : undefined;
  const initialDirectory = signal<string | null>(firstTurn?.directory ?? null);
  const directory = createSessionDirectory(sdk, () => historyReady() && !recovering() && !projectConversation() ? sessionKey() : null,
    draft, props.t);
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
      text: draftText(), textOwner: draftOwner(), files: attachments.retained(), selectedCommand,
      binding: desktopHost && key && !projectConversation() && (draftText() || attachments.files().length)
        ? draftTarget() ?? binding() : null,
      ...(key === null ? { firstTurn: { agent: newChatAgent(), mode: sessionMode(), tier: draftTier()?.value ?? null, directory: initialDirectory() } } : {}),
    });
  };
  const clearDraftTextAndSyncComposer = (key: string | null) => {
    draft.set("");
    rememberComposer(key);
  };
  if (observedComposer) {
    restoreComposerText(observedComposer);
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
        restoreComposerText(retained);
        const target = retained.binding;
        if (target) untracked(() => {
          if (historyReady()) reconcileDraftTarget(target, binding());
          else draftTarget.set(target);
        });
        if (key === null) initialDirectory.set(retained.firstTurn?.directory ?? null);
        if (retained.transferred && retained.transferFiles) attachments.transfer(retained.transferFiles);
        else {
          const files = retained.files as DraftFile[];
          for (const file of untracked(attachments.retained)) {
            if (isWorkspaceSelection(file) && !files.some(item => item.id === file.id)) attachments.remove(file.id);
          }
          attachments.restoreSubmitted(files);
        }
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
      if (stored !== pending.value) notice.set({ key: "chat.panel.mode_save_failed", args: { mode: String(pending.value) } });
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
  const modeHelp = signal<{ current: string | null; ids: readonly string[] | null } | null>(null);
  const modeHelpText = () => {
    const help = modeHelp();
    if (!help) return null;
    if (!help.ids) return props.t("chat.panel.mode_read_failed");
    const current = help.current ? modeLabel(help.current, props.t) : props.t("chat.panel.default");
    const modes = help.ids.map(id => modeLabel(id, props.t)).join(", ") || "—";
    return props.t("chat.panel.mode_help", { current: String(current), modes: String(modes) });
  };
  const savingSessionOption = signal(false);
  const sending = () => sdk.chatSendPending(sessionKey());
  const composing = signal(false);
  const workspaceBlocked = signal(false);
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
  function applicationAccess() {
    const chat = applicationSession(), scope = workbench.scope();
    const grant = scope && chat?.instance && workbench.available("catalog") && applicationGrant(sdk, scope.project, scope.session, chat);
    return grant && chat?.instance ? { grant, instance: chat.instance } : null;
  }
  const historyResults = createHistoryResults(sdk, sessionKey, () => workbench.scope(),
    link => workbench.openResult(link), () => workbench.error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined }), workbench.revision, applicationAccess,
    () => chatInstance()?.key === sessionKey() ? chatInstance()?.instance : undefined,
    (run, call) => completion(resultOwner(), run, call)?.identity === null);
  const resetWindowRequests = () => {
    historyResults.clear();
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
    if (row.kind === "answer") {
      const previous = current?.();
      row = withAnswerEdits(row, previous?.kind === "answer" ? previous : undefined);
    }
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
  const replace = (snapshot: Snapshot, restoring?: Signal<ChatRow>) => {
    const { rows: committed, visibleOrder, groups: snapshotGroups, limited: detailLimited, unconfirmedRuns: _, ...state } = snapshot;
    const next = committed.map((row) => {
      // A keyed item can stay mounted across a fast confirmation. Reconnect
      // its signal only when the model returns the same authorized answer.
      if (row.kind === "answer" && restoring?.().key === row.key) rows.set(row.key, restoring);
      upsert(row);
      return row.key;
    });
    const retained = new Set(next);
    let hidden: Signal<ChatRow> | undefined;
    for (const [key, entry] of rows) {
      if (retained.has(key)) continue;
      if (snapshot.requestAnswerHistory) {
        const row = entry();
        if (row.kind === "answer" && row.answer.run_id === snapshot.activeRun && row.source_seq === undefined) hidden = entry;
      }
      rows.delete(key);
    }
    batch(() => {
      scrolling.set(state);
      keys.set(next);
      updateGroups([...groups.keys()], snapshotGroups);
      visibleKeys.set(visibleOrder);
      runState(state);
      limited.set(detailLimited);
    });
    return hidden;
  };
  const report = (failure: unknown) => {
    const error = failure as Error;
    if (error.message !== "disposed") notice.set(error instanceof MessageError ? error.ref : error.message);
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
    recovery.reset();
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
      resolution.set(null);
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
      workbench.clearContext();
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

  // A child read starts while the workbench still belongs to its parent.
  const chatInstance = signal<{ key: string; instance?: string; sheetInstance?: string; grant: string | null } | null>(null);
  const applicationHistoryStale = signal(false);
  function retainSheetInstance(sheetInstance: string) {
    const chat = chatInstance();
    if (!chat || chat.key !== sessionKey() || chat.instance !== undefined) return;
    const grant = historyGrant(chat.key);
    if (grant && (chat.sheetInstance !== sheetInstance || chat.grant !== grant)) {
      discardOtherInstances(sheetInstance);
      chatInstance.set({ ...chat, sheetInstance, grant });
    }
  }
  const reviewHistory = signal<{ grant: string; instance: string } | null>(null);
  function reviewGrant(key: string) {
    const { endpoint, subject } = sdk.connection();
    return subject && reviewAllowed(sdk, key) ? JSON.stringify([endpoint, subject, sdk.generation, sdk.workspaceGeneration(), sdk.catalogGrantGeneration(), key]) : null;
  }
  function historyGrant(key: string) {
    const { endpoint, subject } = sdk.connection();
    return sheetAvailable(sdk, key) ? JSON.stringify([endpoint, subject, sdk.generation, sdk.workspaceGeneration(),
      key, sdk.sheetGrantGeneration()]) : null;
  }
  function reviewInstance() {
    const key = sessionKey(), history = reviewHistory();
    return key && history && history.grant === reviewGrant(key) ? history.instance : undefined;
  }
  function historySourceGrant(key: string, view: SourceView) {
    const grant = sourceGrant(sdk, key, view);
    return grant && view === "research" ? JSON.stringify([grant, researchReadGeneration()]) : grant;
  }
  function sourceGrants(key: string) {
    return { document: sourceGrant(sdk, key, "document"), trade: sourceGrant(sdk, key, "trade"), research: historySourceGrant(key, "research") };
  }
  function bindHistoryGrant(key: string, { history, grant, reviewGrant: review, sources }: HistoryRead) {
    const current = historyGrant(key), catalog = reviewGrant(key);
    const active = sourceGrants(key);
    model.bindFeedbackGrant(JSON.stringify([current, active]));
    model.bindReviewGrant(catalog ?? "");
    const feedback = current && current === grant, evidence = catalog && catalog === review;
    const allowed = (note: History["messages"][number]["workspace_feedback"]) => {
      if (note?.version === 4) return sources.research && sources.research === active.research;
      if (note?.version !== 3) return feedback;
      const component = note.items?.[0]?.component;
      const view = component === "paragraph" ? "document" : component === "chart" ? "trade" : null;
      return view && sources[view] && sources[view] === active[view];
    };
    // A late page must not hide newer rows. Bind visibility to the grants used to filter this snapshot.
    const messages = history.messages.map(message => ({ ...message,
      ...(!allowed(message.workspace_feedback) && { workspace_feedback: null }), ...(!evidence && { tool_call: null }),
    }));
    return { history: { ...history, messages, feedback_read_grant: JSON.stringify([grant, sources]) }, sources: active };
  }
  const readLatestHistory = async (key: string, room: string | null, cursor: string | null) => {
    let reserved = false;
    const grant = historyGrant(key), review = reviewGrant(key), sources = sourceGrants(key);
    const history = (await sdk.invoke("chat.history", {
      session_key: key, limit: HISTORY_LIMIT, scrollback: {}, context_progress: true,
      ...(room ? { room_project_id: room } : {}),
      run_observation: cursor ? { cursor } : {},
    }).catch(async (failure) => {
      // Core reserves the session key on task creation. Chat metadata starts with the first turn.
      if (!taskId || !reservedTask() || !(failure instanceof RpcError) || failure.code !== RESOURCE_NOT_FOUND) throw failure;
      const tree = await sdk.invoke("worktrees.get", { worktree_id: taskId }) as WorktreeSnapshot;
      if (tree.id !== taskId || tree.state !== "ready" || !worktreeSessions(tree).includes(key)) throw failure;
      reserved = true;
      return { session_key: key, messages: [] };
    })) as History;
    if (history?.session_key !== key || !Array.isArray(history.messages)) throw new MessageError(props.t, { key: "chat.panel.history_unavailable", args: undefined });
    if (taskId && sdk.active() && !reserved) reservedTask.set(false);
    return { history, grant, reviewGrant: review, sources };
  };

  const workflowRevision = signal(0);
  function confirmAnswer(state: RunState, hidden?: Signal<ChatRow>, pendingCommits: string[] = []) {
    if (state.requestAnswerHistory && state.activeRun && !recovering()) {
      void load(undefined, undefined, undefined, { run: state.activeRun, hidden, pendingCommits });
      return true;
    }
    return false;
  }
  const load = async (terminalRun?: string, preparedHistory?: HistoryRead, correction?: number, confirmation?: { run: string; hidden?: Signal<ChatRow>; pendingCommits: string[] }) => {
    const answerRun = confirmation?.run;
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
    const recoveryRead = recovery.begin();
    if (!answerRun) outcome.set(null);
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
    const ownsHistory = () => valid() && request === historyRequest;
    const current = () => ownsHistory() && recovery.current(recoveryRead);
    // A scope change or failed read can invalidate the ticket without replacing this request.
    const discardUnconfirmed = () => {
      if (ownsHistory() && unconfirmed()) apply(model.discardSealedAnswers() as Patch);
    };
    let reconciled = false;
    const rereadCommits = () => {
      setTimeout(() => {
        if (current()) void load();
        else discardUnconfirmed();
      }, COMMIT_REREAD_MS);
    };
    if (recovering()) historyError.set(null);
    try {
      const room = roomProjectId();
      const position = sdk.observationPosition();
      const cursor = !preparedHistory && position?.target === key ? position.cursor : null;
      let read = preparedHistory ?? await readLatestHistory(key, room, cursor);
      if (cursor && current() && read.history.run_observation?.status === "resync_required") {
        sdk.rememberObservation(null);
        read = await readLatestHistory(key, room, null);
      }
      const { history } = read;
      if (planRequest) finishPlanRead(generation, planRequest, history);
      if (!valid() || (answerRun && answerRun !== activeRun())) return;
      const confirmed = readAgentBinding(history.session?.agent_binding);
      observeRun(history);
      if (!observeBinding(confirmed)) {
        if (confirmed?.revision === knownBinding?.revision) throw new MessageError(props.t, { key: "chat_shell.binding_mismatch", args: undefined });
        return;
      }
      if (!current() || settling()) {
        if (!refreshChangedBinding(confirmed)) applyModeAndTier(history, optionRequest);
        return;
      }
      if (recovery.accept(recoveryRead, history.session?.recovery) === "stale") return;
      const messages = history.messages;
      const previous = binding();
      const change = agentChange();
      const prompt = messages.findLast(row => row.role === "user");
      const reply = messages.findLast(row => row.role === "assistant");
      const committedPrompt = prompt?.run_id && prompt.run_id === reply?.run_id && typeof prompt.content === "string"
        ? { run: prompt.run_id, text: prompt.content } : null;
      const observation = history.run_observation;
      const observed = observation?.status === "snapshot" || observation?.status === "changes" ? observation : undefined;
      const bound = bindHistoryGrant(key, read);
      const snapshot = model.replaceHistory({
        ...bound.history,
        live_status_stale: liveRevision !== revision,
        terminal_run: terminalRun ?? null,
      }, null) as Snapshot | null;
      if (!snapshot) throw new MessageError(props.t, { key: "chat.panel.history_unavailable", args: undefined });
      const previousChat = chatInstance();
      const chat = { key, instance: read.history.session_instance, grant: read.grant,
        sheetInstance: read.history.session_instance === undefined && historyReady() && !recovering() &&
          previousChat?.key === key && read.grant && previousChat.grant === read.grant ? previousChat.sheetInstance : undefined };
      if (chat.instance) discardOtherInstances(chat.instance);
      batch(() => { chatInstance.set(chat); applicationHistoryStale.set(false); });
      reviewHistory.set(read.reviewGrant && read.history.session_instance && read.reviewGrant === reviewGrant(key)
        ? { grant: read.reviewGrant, instance: read.history.session_instance } : null);
      latestHistoryRead = optionRequest;
      sdk.rememberObservation(typeof observed?.cursor === "string" ? { target: key, cursor: observed.cursor } : null);
      if (snapshot.scrollbackReset) { resetWindowRequests(); authors.clear(); }
      rememberAuthors(messages);
      let hidden: Signal<ChatRow> | undefined;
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
        // A session switch can finish activating the workbench during the history read.
        feedbackOwner.set(workbench.scope()?.session === key ? sheetOwner() : null);
        historySources.set(bound.sources);
        hidden = replace(snapshot, confirmation?.hidden);
        contextProgress.update((prior) => restoreContextProgress(prior, history.context_progress, key, progressAtRead));
        const terminal = liveRevision === revision ? readOutcome(history.outcome) : null;
        if (terminal) {
          const row = snapshot.rows.find((row) => row.kind === "text" && row.settled_run_id === terminal.result.run_id && row.text.trim());
          if (row || history.outcome_without_reply === true) {
            outcome.set({ ...terminal, row: row?.key ?? null });
          }
        }
        if (recovered && !reservedTask()) {
          flushReveal();
          void loadChildren(key);
        }
      });
      // Only a recoverable legacy owner needs a directory read after reopening.
      if (chat.instance === undefined && !chat.sheetInstance && read.grant && read.grant === historyGrant(key) &&
          needsSheetConfirmation(key)) {
        void sdk.invoke("workbench.list", { session: key, presentation: "editor" }).then(result => {
          const instance = (result as { session_instance?: string })?.session_instance;
          if (current() && chatInstance() === chat && read.grant === historyGrant(key) && typeof instance === "string" && instance) {
            retainSheetInstance(instance);
          }
        }, () => { /* Keep unverified feedback hidden. */ });
      }
      if (deferred && deferred === deferredSessionOptionRefresh && history.session) deferredSessionOptionRefresh = null;
      flushSessionOptionRefresh();
      historyResults.add(messages);
      void loadDetails(key, messages, true);
      // Confirmation replaces this request, so it must also own any outstanding commit reread.
      const pendingCommits = snapshot.unconfirmedRuns.filter(run => run === terminalRun ||
        confirmation?.pendingCommits.includes(run) ||
        (observed?.status === "changes" && Array.isArray(observed.markers) && observed.markers.some(marker =>
          marker?.phase === "finished" && marker.run_id === run)));
      if (!answerRun && current() && confirmAnswer(snapshot, hidden, pendingCommits)) return;
      if (pendingCommits.length) rereadCommits();
      reconciled = true;
    } catch (failure) {
      if (planRequest) acceptPlan(generation, { kind: "failed", request: planRequest });
      if (current()) {
        const denied = historyDenied(failure);
        if (answerRun && !denied) {
          if (answerRun === activeRun()) {
            report(failure);
            if (confirmation?.pendingCommits.length) rereadCommits();
          }
          return;
        }
        recovery.clear();
        if (denied) denyHistory(key);
        historyError.set((failure as Error).message);
      }
    } finally {
      request.pending = false;
      if (!reconciled) discardUnconfirmed();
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
      const grant = historyGrant(key), review = reviewGrant(key), sources = sourceGrants(key);
      const history = (await sdk.invoke("chat.history", {
        session_key: key, limit: HISTORY_LIMIT, scrollback: { before },
        ...(room ? { room_project_id: room } : {}),
      })) as History;
      if (!current() || before !== scrolling().nextBefore) return;
      if (history?.session_key !== key || !Array.isArray(history.messages)) throw new MessageError(props.t, { key: "chat.panel.history_invalid", args: undefined });
      const bound = bindHistoryGrant(key, { history, grant, reviewGrant: review, sources });
      const snapshot = model.prependHistory(bound.history, before) as Snapshot | null;
      if (!snapshot) throw new MessageError(props.t, { key: "chat.panel.history_mismatch", args: undefined });
      rememberAuthors(history.messages);
      batch(() => {
        feedbackOwner.set(workbench.scope()?.session === key ? sheetOwner() : null);
        historySources.set(bound.sources);
        replace(snapshot);
      });
      if (!snapshot.needsLatest) {
        historyResults.add(history.messages);
        void loadDetails(key, history.messages, false);
      }
    } catch (failure) {
      if (!current() || before !== scrolling().nextBefore) return;
      olderFailed.set(true);
      if (historyDenied(failure)) {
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
    if (patch.error) notice.set(receiptMessage(patch) ?? { key: "chat.panel.the_reply_failed_error", args: { error: String(patch.error) } });
    if (patch.reconcile) {
      // A stopped run can withdraw a pending card without an approval decision.
      if (patch.terminalRun && approvals.pendingCount() && !approvals.writing()) void approvals.refresh();
      void load(patch.terminalRun, undefined, patch.planRequest);
    } else confirmAnswer(patch);
  };

  const resultLinks = signal<{ owner: string; run: string; call?: string; link: ResultLink }[]>([]);
  // A completion can precede its directory read or yield no link at all. Retain only bounded result identities.
  type Completion = { owner: string; run: string; call: string; identity: string | null };
  const completions = signal<Completion[]>([]);
  function completion(owner: string | null, run: string, call: string) {
    return completions().find(item => item.owner === owner && item.run === run && item.call === call);
  }
  const evidence = signal<EvidenceRef | null>(null);
  function resultOwner() {
    const scope = workbench.scope();
    return scope && JSON.stringify([scope.endpoint, scope.subject, scope.connection, scope.project, scope.project_generation, scope.session]);
  }
  function sheetOwner() {
    const owner = resultOwner();
    return owner && JSON.stringify([owner, sdk.sheetGrantGeneration()]);
  }
  async function rememberResults(run: string, call: unknown, tool: string, success?: { output?: unknown }) {
    const owner = resultOwner(), session = sessionKey();
    if (!owner || !session || recovering() || !historyReady()) return;
    const callId = typeof call === "string" ? call : undefined;
    const prior = callId ? completion(owner, run, callId) : undefined;
    const output = success?.output;
    const application = tool === "workspace_document" && applicationReceipt(session, tool, run, call, output, applicationAccess(), applicationAccess);
    const objects = application ? [] : toolObjects(session, tool, output);
    let pending: Completion | undefined;
    if (callId) {
      // Never retain tool output, document bodies, or error text. A null identity blocks this address.
      const identity = application ? JSON.stringify([tool, application.ref.key.id, application.ref.revision, application.instance, application.requestId]) :
        objects.length ? JSON.stringify([tool, objects.slice(-HISTORY_LIMIT).map(ref => [ref.key.kind, ref.key.id, ref.revision])]) : null;
      if (prior) {
        if (prior.identity !== identity) {
          historyResults.block(run, callId, HISTORY_LIMIT);
          if (prior.identity === null) return;
          completions.update(items => items.map(item => item === prior ? { ...item, identity: null } : item));
          resultLinks.update(items => items.filter(item => item.owner !== owner || item.run !== run || item.call !== callId));
        }
        return;
      }
      const retained = completions().filter(item => item.owner === owner);
      // Never evict a conflicting address to admit another call from the same run.
      if (retained.length === HISTORY_LIMIT) {
        const previousRun = retained.findIndex(item => item.run !== run);
        if (previousRun === -1) return;
        retained.splice(previousRun, 1);
      }
      if (identity === null) historyResults.block(run, callId);
      pending = { owner, run, call: callId, identity };
      completions.set([...retained, pending]);
    }
    if (application) {
      const link: ResultLink = { ref: application.ref, instance: application.instance,
        current: () => application.current() && resultLinks().some(item => item.link === link) };
      resultLinks.update(items => [...items.filter(item => item.owner === owner), { owner, run, call: callId, link }].slice(-HISTORY_LIMIT));
      return;
    }
    if (!objects.length) return;
    const links: ResultLink[] = [];
    if (tool === "canvas") links.push(...objects.map(ref => ({ ref })));
    else {
      // Ordinary document replies omit the session instance. Bind only while the original directory is authorized.
      try {
        const directory = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as {
          session_instance: string; keys: ResultLink["ref"]["key"][] };
        if (!directory.session_instance) return;
        for (const ref of objects) if (directory.keys.some(key => sameResource(key, ref.key))) {
          links.push({ ref, instance: directory.session_instance });
        }
      } catch { return; }
    }
    if (owner !== resultOwner() || !sdk.active() || (pending && !completions().includes(pending))) return;
    resultLinks.update(previous => {
      const retained = previous.filter(item => item.owner === owner);
      const fresh = links.filter(link => !retained.some(item => item.run === run && item.call === callId &&
        sameResource(item.link.ref.key, link.ref.key)));
      return [...retained, ...fresh.map(link => ({ owner, run, call: callId, link }))].slice(-HISTORY_LIMIT);
    });
  }

  function revealCanvas(event: CanvasReveal) {
    if (!sdk.active() || !sessionKey() || (event.session && event.session !== sessionKey()) || !historyReady() ||
        recovering() || waitingForAdmission()) return;
    workbench.offerResource({ kind: "canvas", session: sessionKey()!, id: event.id }, event.run, event.seq);
  }

  const onStream = (event: PanelEvent) => {
    const data = event.data as ReceiptFields & { run_id?: string; model_info?: ResolvedModel; session_key?: string; seq?: number; ahead?: number; error?: string; summary?: { total_tokens?: number; token_breakdown?: object }; event?: {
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
    if (taskId && event.topic === "stream.run_accepted" && data?.session_key === sessionKey()) reservedTask.set(false);
    // A first turn or a batch launch may originate in the task list, outside this composer.
    const admitted = (queued || submittingFollowUp || (taskId && !sending() && !run)) &&
      event.topic === "stream.run_accepted" && data?.session_key === sessionKey();
    if (data?.run_id && data.session_key === sessionKey() && event.topic === "stream.run_queued" && typeof data.ahead === "number") {
      const entry = { ...queued, run_id: data.run_id, ahead: data.ahead };
      ++queueRevision;
      queuedFollowUps.update((entries) => [...entries.filter((item) => item.run_id !== entry.run_id), entry]
        .sort((left, right) => left.ahead - right.ahead));
    } else if (queued && (admitted || terminal || failed)) {
      ++queueRevision;
      queuedFollowUps.update((entries) => entries.filter((entry) => entry !== queued));
      if (failed && data?.error_code !== "CANCELLED" && data?.run_id !== run && queued.owned) {
        notice.set(receiptMessage(data ?? {}) ?? data?.error ?? ({ key: "chat.panel.queued_failed", args: undefined }));
      }
    }
    if (event.topic === "stream.model_resolved" && data?.run_id && data.model_info?.provider && data.model_info.model &&
        (!data.session_key || data.session_key === sessionKey())) {
      if (data.run_id === run) resolution.set({ run, model: data.model_info });
      else if (pendingSendEvents) holdSendEvent(data.run_id, { model: data.model_info });
    }
    if (event.topic === "stream.agent_trace" && data?.run_id && data.run_id === run &&
        (!data.session_key || data.session_key === sessionKey()) && data.event?.kind === "tool_call_completed" &&
        data.event.call?.tool_name && data.event.result && Number.isSafeInteger(data.seq) && data.seq! >= 0) {
      void rememberResults(run, data.event.call.tool_id, data.event.call.tool_name, data.event.result.Success);
    }
    const halt = terminal && data?.summary ? model.haltToken(data.summary) ?? null : null;
    if (event.topic === "stream.agent_trace" && data?.run_id && data.event?.kind === "tool_call_completed" &&
        data.event.call?.tool_name === "canvas" && typeof data.seq === "number" && Number.isSafeInteger(data.seq) && data.seq >= 0 &&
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
        haltToken.set(halt);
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
        haltToken.set(null);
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
  const recovery = recoveryControls(sdk, () => ({ key: sessionKey(), selection: conversationEpoch }),
    () => load(), () => stop(true), key => roomProjectId() !== null
      ? sdk.navigate("aleph:chat", { session_key: key })
      : switchConversation(key), props.t);
  sdk.on("sessions.changed", ({ topic, data }) => {
    if (topic === "sessions.changed" && (data as { session_key?: string } | null)?.session_key === sessionKey()) {
      workflowRevision.update(n => n + 1);
      if (sdk.connection().workspace_apps_v1) applicationHistoryStale.set(true);
      void load();
    }
  });
  sdk.on("connection.", (event) => {
    if (sessionKey() && (event.topic === "connection.warning" || event.topic === "connection.stale")) {
      childRequest = null;
      ++childNavigation;
      invalidateHistory();
      ++discovery;
      recovery.reset();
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

  const canChangeConversation = () => !composing() && !savingSessionOption() && !attachments.picking();
  const switchConversation = (key: string | null, force = false,
    { name = null, preparedHistory, restoreDraft, fresh, newCommand }: {
      name?: string | null; preparedHistory?: HistoryRead; restoreDraft?: string; fresh?: boolean; newCommand?: () => boolean;
    } = {}, discard = false,
  ): boolean => {
    if ((!force && !canChangeConversation()) || (key !== null && key === sessionKey())) return false;
    if (newCommand && !newCommand()) return false;
    if (!force && !newCommand && !workbench.saveBeforeSwitch(next => switchConversation(key, false,
      { name, preparedHistory, restoreDraft, fresh }, next), discard)) return false;
    if (!sdk.rememberChat(key)) return false;
    if (newCommand) draft.set("");
    ++conversationEpoch;
    exporting.set(null);
    recovery.reset();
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
    composing.set(false);
    workspaceBlocked.set(false);
    workbench.clearContext();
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
      haltToken.set(null);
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
      restoreComposerText(retained);
      selectedModel.set(null);
      if (key === null) newChatAgent.set(retained?.firstTurn?.agent ?? (desktopHost ? "main" : null));
      sessionMode.set(restored?.mode ?? null);
      fixedMode.set(null);
      modeRoute.set(null);
      latestRun.set(null);
      resolution.set(null);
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
      else if (checkDeletion && switchConversation(null, true)) notice.set({ key: "chat.panel.deleted_elsewhere", args: undefined });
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
      const preparedHistory = await readLatestHistory(key, null, null);
      if (current() && switchConversation(key, false, { preparedHistory }) && changed) retryPlan();
    } catch {
      if (current()) notice.set({ key: "chat.panel.subagent_unavailable", args: undefined });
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
  if (!taskId && sessionTitle() === null) void refreshTitle();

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
        const message = failure instanceof RpcError && failure.code === SESSION_BUSY
          ? failure.message : props.t(field === "session_mode" ? "chat_shell.mode_unconfirmed" : "chat_shell.tier_unconfirmed");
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
      notice.set({ key: "chat.panel.mode_separate", args: undefined });
      return;
    }
    const fixed = fixedMode();
    if (fixed && command.kind === "select") {
      notice.set({ key: "chat.panel.fixed_mode", args: { mode: String(fixed) } });
      return;
    }
    if (command.kind === "invalid") {
      notice.set({ key: "chat.panel.mode_usage", args: undefined });
      return;
    }
    const catalog = command.kind === "select" && command.value === "default"
      ? null : await loadModeCatalog(true);
    if (!isCurrent()) return;
    if (command.kind === "help") {
      const ids = catalog?.ids ?? [];
      const current = fixedMode() ?? sessionMode() ?? catalog?.defaultId ?? null;
      modeHelp.set(catalog ? { current, ids } : { current: null, ids: null });
      draft.set("");
      return;
    }
    if (!catalog && command.value !== "default") {
      notice.set({ key: "chat.panel.mode_read_failed", args: undefined });
      return;
    }
    const resolved = resolveModeValue(command.value, catalog);
    if (!resolved.ok) {
      notice.set(resolved.error);
      return;
    }
    if (!canSend()) {
      notice.set({ key: "chat.panel.mode_busy", args: undefined });
      return;
    }
    // A refused patch keeps the draft, so the user can try again.
    if (await selectSessionOption("session_mode", resolved.value) && isCurrent()) draft.set("");
  };

  const canSubmit = () => !targetBlocked() && sdk.active() && !composing() && !sending() && !directory.busy() && !savingSessionOption() && !attachments.picking() &&
    !waitingForAdmission() && !recovering() && !clarification.pending() && !sdk.chatSendUnknown(sessionKey()) &&
    (clearing() === null || clearing() !== sessionKey());
  const hasQueuedWork = () => !!activeRun() || (queueControls() && queuedFollowUps().length > 0);
  const canQueue = () => queueControls() && canSubmit() && hasQueuedWork();
  const canSend = () => canSubmit() && !hasQueuedWork();
  const hasFollowUpDraft = () => !!draft().trim() || attachments.files().length > 0;
  const canForceInsert = () => canQueue() && (hasFollowUpDraft() || queuedFollowUps().some((entry) => entry.owned));

  let draftRevision = 0;
  effect(() => { draft(); sessionKey(); ++draftRevision; appearanceReceipt.set(""); appearanceMenu.set(""); });
  let recoveryDraftRevision = 0;
  effect(() => { draft(); attachments.files(); team(); ++recoveryDraftRevision; });
  const canRecoverDraft = () => historyReady() && !waitingForAdmission() && !team() && !composing() &&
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
    if (reply?.status !== "acknowledged") throw new MessageError(props.t, { key: "chat.panel.draft_missing", args: undefined });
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
      if (!attachments.restoreEncoded(restored.attachments)) throw new MessageError(props.t, attachmentLimit);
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
        throw new MessageError(props.t, { key: "chat.panel.withdraw_unconfirmed", args: undefined });
      }
      const item = { ...reply, run_id: entry.run_id };
      if (action === "edit" && !isRecoverableDraft(item)) throw new MessageError(props.t, { key: "chat.panel.invalid_recovery", args: undefined });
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

  function lineOwner() {
    const owner = resultOwner(), instance = reviewInstance();
    return owner && instance && sdk.connection().workspace_selection_v2 === true && workbench.available("catalog") &&
      sessionReady() && !historyFailed() && !recovering() ? JSON.stringify([owner, sdk.catalogGrantGeneration(), instance]) : null;
  }
  function sourceOwner(view: SourceView, instance?: string) {
    const chat = chatInstance(), owner = resultOwner();
    if (!owner || !instance || chat?.instance !== instance || chat.key !== sessionKey() || !sessionReady() ||
        historyFailed() || recovering() || !workbench.available(view)) return null;
    const grant = sourceGrant(sdk, chat.key, view);
    return grant && JSON.stringify([owner, grant, instance]);
  }
  function feedbackGrant(files: DraftFile[]) {
    const first = files[0];
    if (!first || !("selection" in first)) return null;
    const view = selectionView(first);
    if (!view || files.some(file => selectionView(file) !== view)) return null;
    if (view === "catalog") return lineOwner();
    if (view === "sheet") return workbench.available(view) ? sheetOwner() : null;
    return sourceOwner(view, first.selection.instance);
  }
  function designBinding(id: string, instance: string, revision: string) {
    const scope = workbench.scope();
    if (!sdk.active() || !scope || scope.session !== sessionKey() || !workbench.available("design_draft") || !instance) return null;
    return { endpoint: scope.endpoint, subject: scope.subject, project: scope.project, session: scope.session,
      generation: JSON.stringify([scope.connection, scope.project_generation]), kind: "design_draft", id, instance, revision };
  }
  async function currentDesign({ ref, instance }: Omit<SelectionFeedback, "note">) {
    const { key, revision, selection } = ref;
    if (!instance || key.session !== sessionKey() || !("shape_id" in selection)) return false;
    const source = designBinding(key.id, instance, revision);
    if (!source) return false;
    const pick = designPick(source, "main", [selection.shape_id]);
    let changed = false;
    const stop = sdk.on("canvas.updated", ({ data }) => {
      const event = data as { canvas_id?: string; revision?: number } | null;
      if (event?.canvas_id === key.id && String(event.revision) !== revision) changed = true;
    });
    try {
      const directory = await sdk.invoke("workbench.list", { session: key.session, presentation: "design_draft" }) as {
        session_instance: string; keys: (typeof key)[] };
      if (changed || directory.session_instance !== instance || !directory.keys.some(item => sameResource(item, key)) ||
          !canQuote(pick, designBinding(key.id, instance, revision))) return false;
      const { canvas } = await sdk.invoke("canvas.get", { canvas_id: key.id }) as {
        canvas: { id: string; revision: number; shapes: { id: string }[] } };
      return !changed && Number.isSafeInteger(canvas.revision) && canQuote(pick, designBinding(canvas.id, directory.session_instance, String(canvas.revision))) &&
        canvas.shapes.filter(shape => shape.id === selection.shape_id).length === 1;
    } catch { return false; } finally { stop(); }
  }
  function isDesignSelection(file: DraftFile) {
    return "selection" in file && file.selection.ref.key.kind === "design_draft";
  }
  async function returnDesign(feedback: SelectionFeedback, current: () => boolean) {
    const epoch = conversationEpoch, revision = recoveryDraftRevision, resource = workbench.resource();
    const valid = await currentDesign(feedback);
    if (!current() || epoch !== conversationEpoch || resource !== workbench.resource() || revision !== recoveryDraftRevision) return true;
    if (valid) returnSelection(feedback);
    return valid;
  }
  let sourceRead = 0;
  function sourceFeedback(view: SourceView, instance?: string): SourceFeedback | undefined {
    const owner = sourceOwner(view, instance), origin = workbench.resource();
    if (!owner || !instance || !origin) return;
    return async (ref, summary, current) => {
      const token = ++sourceRead, epoch = conversationEpoch, revision = recoveryDraftRevision;
      const valid = () => token === sourceRead && epoch === conversationEpoch && revision === recoveryDraftRevision &&
        origin === workbench.resource() && owner === sourceOwner(view, instance) && current();
      if (!valid()) return;
      const read = researchReadGeneration();
      const available = await currentSource(sdk, ref, instance).catch(() => false);
      if (!valid()) return;
      if (!available || (view === "research" && read !== researchReadGeneration())) {
        notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
        return;
      }
      returnSelection({ ref, summary, instance, note: "" }, view === "trade" ? origin.key : undefined);
    };
  }

  function returnSelection({ ref, summary, instance, note }: SelectionFeedback, surface?: SelectionFeedback["ref"]["key"]) {
    const lines = ref.key.kind === "surface", design = ref.key.kind === "design_draft";
    const files = attachments.files();
    const source = ref.key.kind === "research" ? "research" : ref.key.kind === "simulation" ? "trade" : ref.key.kind === "document" ? "document" : null;
    const loaded = workbench.loaded();
    const loadedInstance = source === "research" ? chatInstance()?.instance : surface ? loaded?.catalog?.session_instance : design ? loaded?.designInstance : lines ? reviewInstance() : source === "trade" ? loaded?.recordInstance : loaded?.sheet?.instance();
    const owner = source ? sourceOwner(source, instance) : lines ? lineOwner() : ref.key.kind === "sheet" ? sheetOwner() : resultOwner();
    if (!owner || ref.key.session !== sessionKey() || visibleWorkspace() !== (surface || lines ? "catalog" : source ?? ref.key.kind) || composing() || sending() ||
        (design ? files.length > 0 : files.some(isDesignSelection)) ||
        (surface && (surface.kind !== "surface" || source !== "trade")) ||
        !sameResource(workbench.resource()?.key, surface ?? ref.key) || ((lines || design || instance) && loadedInstance !== instance) ||
        !attachments.addSelection({ ref, instance, summary }, owner)) {
      notice.set({ key: "workbench.panel.cannot_attach_feedback_to_the_current_draft", args: undefined });
      return;
    }
    draft.set(appendFeedback(draft(), note));
    if (source || lines || design || ref.key.kind === "sheet") workbench.returnToComposer();
    else workbench.close();
  }

  function beginSheetFeedback() {
    const owner = sheetOwner(), epoch = conversationEpoch, revision = recoveryDraftRevision;
    return (feedback: SelectionFeedback) => {
      if (!sdk.active() || epoch !== conversationEpoch || owner !== sheetOwner()) return;
      if (revision !== recoveryDraftRevision) {
        notice.set({ key: "workbench.panel.cannot_attach_feedback_to_the_current_draft", args: undefined });
        return;
      }
      returnSelection(feedback);
    };
  }

  async function currentSelection(entry: DraftFile) {
    if (!("selection" in entry)) return true;
    const { ref, instance } = entry.selection;
    const { key, revision, selection } = ref;
    if (key.session !== sessionKey() || entry.owner !== (isWorkspaceSelection(entry) ? feedbackGrant([entry]) : resultOwner())) return false;
    try {
      if (key.kind === "surface" && "type" in selection && selection.type === "lines" && instance && instance === reviewInstance()) {
        const project = workbench.scope()?.project;
        if (catalogMemory(sdk, key.session, project, key.id)?.evidenceInstance !== instance) return false;
        const read = await readCatalog(sdk, { ...key, kind: "surface" }, project);
        return entry.owner === lineOwner() && read.session_instance === instance && read.document.revision === revision &&
          read.can_edit === true && currentLines(read, selection);
      }
      if (key.kind === "sheet" && "type" in selection && selection.type === "cells" && instance && workbench.available("sheet")) {
        const result = await readSheet(sdk, { ...key, kind: "sheet" }, "editor");
        const grid = result.document.body;
        return entry.owner === sheetOwner() && workbench.available("sheet") && result.session_instance === instance &&
          result.document.revision === revision && grid.kind === "sheet" && includesRange(grid, selection);
      }
      if ((key.kind === "research" || key.kind === "document" || key.kind === "simulation") && instance) {
        return await currentSource(sdk, ref, instance) && entry.owner === feedbackGrant([entry]);
      }
      if (key.kind === "design_draft") return currentDesign(entry.selection);
      if (key.kind === "canvas" && "shape_id" in selection && workbench.available("canvas")) {
        const { canvas } = await sdk.invoke("canvas.get", { canvas_id: key.id }) as {
          canvas: { id: string; revision: number; shapes: { id: string }[] } };
        return entry.owner === resultOwner() && workbench.available("canvas") && canvas.id === key.id &&
          String(canvas.revision) === revision && canvas.shapes.some(shape => shape.id === selection.shape_id);
      }
    } catch { return false; }
    return false;
  }

  function beginDesignCapture(view: "design" | "browser" = "design") {
    const owner = resultOwner();
    if (!owner || !canSend() || !attachments.available() || !designAvailable() || !workbench.available(view)) return null;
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
      owner === resultOwner() && text === draft() && files === attachments.files() && attachments.addDesignCapture(capture, view, owner);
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
  async function recoverStructuredSend(params: Record<string, unknown>, target: AgentBinding | null,
      lookup: "catalog_recovery" | "workspace_feedback_recovery"): Promise<CanvasSendResult> {
    const { session_key: key, idempotency_key: attempt } = params;
    if (typeof key !== "string" || typeof attempt !== "string" || !sdk.chatSendUnknown(key, attempt)) return "refused";
    const epoch = conversationEpoch;
    const lease = sdk.acquireChatSend(key, { attempt, text: "", files: [], binding: target });
    if (!lease) return "refused";
    try {
      // Older Gateways require a string message and cannot dispatch this lookup as a new turn.
      await sdk.sendChat({ ...params, message: { [lookup]: params.message } }, lease, target);
    } catch (failure) {
      if (lookup === "workspace_feedback_recovery" && selectionDenied(failure)) {
        if (sdk.active() && epoch === conversationEpoch && key === sessionKey()) {
          notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
        }
        return "refused";
      }
      return "unknown";
    }
    // The receipt may name a finished run. Only history can tell us which run is active.
    if (sdk.active() && epoch === conversationEpoch && key === sessionKey()) await load();
    return "sent";
  }
  const recoverCatalogSend = (request: CatalogSend) =>
    recoverStructuredSend(catalogParams(request), request.binding ?? null, "catalog_recovery");
  const feedbackMatches = (request: FeedbackRequest) => request.owner === feedbackGrant(request.files) &&
    request.binding?.revision === binding()?.revision && request.binding?.agent_id === binding()?.agent_id;
  const feedbackLookup = () => {
    const request = sdk.feedbackRequest(sessionKey());
    return request && feedbackMatches(request) ? request : undefined;
  };
  function feedbackTextOwner(selectionInstance?: string) {
    const chat = chatInstance(), owner = resultOwner(), agent = binding();
    if (!owner || !chat || chat.key !== sessionKey() || !historyReady() || historyFailed() || recovering()) return null;
    // A new selection is provisional until currentSelection verifies it before dispatch.
    const sheetInstance = chat.grant === historyGrant(chat.key) ? chat.sheetInstance : undefined;
    const instance = chat.instance === undefined ? sheetInstance ?? selectionInstance : chat.instance;
    if (!instance || (selectionInstance !== undefined && selectionInstance !== instance)) return null;
    if (chat.instance !== undefined) return JSON.stringify([owner, instance, agent?.agent_id, agent?.revision]);
    // Without a history instance, even text-only recovery depends on the original sheet grant.
    return workbench.available("sheet") ? JSON.stringify([sheetOwner(), instance, agent?.agent_id, agent?.revision]) : null;
  }
  function needsSheetConfirmation(key: string) {
    // Rebuild the owner with its candidate instance to check scope, grant and agent before I/O.
    const composer = sdk.chatComposer(key);
    const eligible = (owner?: string | null) => {
      if (!owner) return false;
      const [, instance] = JSON.parse(owner);
      return owner === feedbackTextOwner(instance);
    };
    return eligible(composer?.textOwner) || composer?.failedFeedback?.some(item => eligible(item.textOwner)) ||
        (composer?.files as DraftFile[] | undefined)?.some(file => "selection" in file && eligible(file.recoveryOwner)) ||
        eligible(sdk.feedbackRequest(key)?.textOwner) || sdk.chatAttachmentReservations?.(key).some(file =>
          "selection" in file && isSheetSelection(file) && file.owner === sheetOwner() && eligible(file.recoveryOwner));
  }
  const failedFeedback = () => sdk.chatComposer(sessionKey())?.failedFeedback?.find(request =>
    request.textOwner === feedbackTextOwner() && (!("params" in request) || feedbackMatches(request)));
  const canRestoreFeedback = () => canRecoverDraft() && !targetBlocked() && !sdk.chatSendUnknown(sessionKey());
  function restoreFeedback() {
    const key = sessionKey(), request = failedFeedback();
    if (!key || !request || !canRestoreFeedback()) return;
    sdk.restoreFeedbackDraft(key, request);
    focusComposer();
  }
  function checkFeedbackReceipt() {
    const request = feedbackLookup();
    if (request) void recoverStructuredSend(request.params, request.binding, "workspace_feedback_recovery");
  }

  const sendMessageInternal = async (text: string, canvasAttachments?: CanvasAttachment[], queueMode?: QueueMode, retry?: { receipt?: string; catalogRequest?: CatalogSend }): Promise<CanvasSendResult> => {
    const preserveDraft = retry !== undefined;
    const sendingCanvas = canvasAttachments && !sessionKey() ? workbench.resource() : null;
    const key = sessionKey();
    const interruptRun = queueMode === "force_insert" ? activeRun() : null;
    if (queueMode === "force_insert" && !canForceInsert()) return "refused";
    if (queueMode ? !key || !canQueue() : !canSend()) return "refused";
    const originalFiles = attachments.files();
    const filesUnchanged = () => {
      const current = attachments.files();
      return current.length === originalFiles.length && current.every((file, index) => file === originalFiles[index]);
    };
    const submittedFiles = preserveDraft ? [] : [...originalFiles];
    if (!canvasAttachments && submittedFiles.some(file => "expiredResearch" in file)) {
      notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
      return "refused";
    }
    const design = !canvasAttachments && submittedFiles.some(isDesignSelection);
    if (design && (submittedFiles.length !== 1 || text !== draft() || queueMode || taskId || text.trimStart().startsWith("/"))) {
      notice.set({ key: "workbench.panel.selection_separate", args: undefined });
      return "refused";
    }
    const selection = !canvasAttachments && submittedFiles.some(isWorkspaceSelection);
    const view = selection ? selectionView(submittedFiles[0]) : undefined;
    const lines = view === "catalog";
    const owner = selection ? feedbackGrant(submittedFiles) : undefined;
    const feedback = selection && workspaceFeedback(submittedFiles, text, key, owner);
    if (selection && (text !== draft() || queueMode || taskId || text.trimStart().startsWith("/") ||
        !view || submittedFiles.some(file => selectionView(file) !== view))) {
      notice.set({ key: lines ? "chat.panel.evidence_separate" : "workbench.panel.selection_separate", args: undefined });
      return "refused";
    }
    if (selection && !feedback) {
      notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
      return "refused";
    }
    const expiredCaptures = () => submittedFiles.filter(file => "capture" in file &&
      (file.owner !== resultOwner() || !designAvailable() || !workbench.available(file.view)));
    const rejectCaptures = (files: DraftFile[]) => {
      for (const file of files) attachments.remove(file.id);
      notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
      return "refused" as const;
    };
    if (!canvasAttachments) {
      const expired = expiredCaptures();
      if (expired.length) return rejectCaptures(expired);
    }
    const message = canvasAttachments || retry?.catalogRequest ? text : withDesignFeedback(text, submittedFiles);
    if (!message && queueMode !== "force_insert" && !(queueMode === "queue" && submittedFiles.length)) return "refused";
    if (canvasAttachments ? !encodedAttachmentsWithinLimit(canvasAttachments) : !attachmentsWithinLimit(submittedFiles)) {
      notice.set(attachmentLimit);
      return "refused";
    }
    const submittedBinding = retry?.catalogRequest ? retry.catalogRequest.binding ?? null : binding();
    const submittedText = draft();
    const submittedRevision = draftRevision;
    const submittedEpoch = conversationEpoch;
    const params: Record<string, unknown> = retry?.catalogRequest ? catalogParams(retry.catalogRequest) : {
      ...conversationTurnOptions(), ...chatTurnInput(message, retry?.receipt), channel: "gui:chat", stream: true, idempotency_key: newIdempotencyKey(),
    };
    if (key) params.session_key = key;
    else if (params.independent_chat) params.agent_id = newChatAgent();
    if (queueMode) params.queue_mode = queueMode;
    if (interruptRun) params.interrupt_run_id = interruptRun;
    const room = roomProjectId();
    if (room && !retry?.catalogRequest) params.project_id = room;
    if (taskId) params.worktree_id = taskId;
    if (feedback) params.message = feedback;
    const request = feedback && owner ? { params, owner, binding: submittedBinding, text: submittedText, files: submittedFiles,
      textOwner: feedbackTextOwner(feedback.selection.items[0].session_instance) } : undefined;
    const lease = sdk.acquireChatSend(key, {
      attempt: feedback ? String(params.idempotency_key) : retry?.catalogRequest?.idempotency_key,
      feedback: request,
      canRestoreFeedback: request && ((textOnly) => sdk.active() && submittedEpoch === conversationEpoch && key === sessionKey() &&
        request.textOwner === feedbackTextOwner() && (textOnly ? !targetBlocked() : feedbackMatches(request)) &&
        !composing() && !attachments.picking()),
      text: canvasAttachments ? "" : preserveDraft ? text : submittedText,
      files: canvasAttachments ? [] : submittedFiles,
      binding: desktopHost && key && !projectConversation() ? submittedBinding : null,
    });
    if (!lease) return "refused";
    closeVoice();
    const sendIsStale = () => !sdk.active() || submittedEpoch !== conversationEpoch || key !== sessionKey();
    ++childNavigation;
    haltToken.set(null);
    notice.set(null);
    if (canvasAttachments) {
      if (canvasAttachments.length) params.attachments = canvasAttachments;
    } else if (submittedFiles.length) {
      const revisions = feedback ? watchSelectionRevisions(sdk, feedback) : undefined;
      try {
        const directoryUnchanged = directory.guardSubmission();
        for (const file of submittedFiles) {
          if ("selection" in file && !await currentSelection(file)) {
            lease.finish("refused");
            if (!sendIsStale() && filesUnchanged()) {
              if (!selection) attachments.remove(file.id);
              notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
            }
            return "refused";
          }
        }
        const payload = feedback || design ? [] : await attachments.payload(submittedFiles);
        if (!attachments.active() || sendIsStale() || !filesUnchanged() || submittedRevision !== draftRevision || !directoryUnchanged()) {
          lease.finish("refused");
          return "refused";
        }
        // File encoding can outlive the grant that authorized the captured pixels.
        const expired = expiredCaptures();
        if (expired.length) {
          // Refusal restores submitted attachments. Remove revoked captures after settlement.
          lease.finish("refused");
          return rejectCaptures(expired);
        }
        if (!encodedAttachmentsWithinLimit(payload)) {
          notice.set(attachmentLimit);
          lease.finish("refused");
          return "refused";
        }
        if (feedback || design) {
          const changed = design ? !workbench.available("design_draft") || !("selection" in submittedFiles[0]) || submittedFiles[0].owner !== resultOwner()
            : revisions?.changed() || owner !== feedbackGrant(submittedFiles);
          if (changed || targetBlocked() ||
              submittedBinding?.revision !== binding()?.revision || submittedBinding?.agent_id !== binding()?.agent_id ||
              room !== roomProjectId() || composing()) {
            lease.finish("refused");
            notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
            return "refused";
          }
          const chat = chatInstance();
          if (feedback && view === "sheet" && (!chat?.sheetInstance || chat.grant !== historyGrant(chat.key))) {
            retainSheetInstance(feedback.selection.items[0].session_instance);
          }
        } else params.attachments = payload;
      } catch {
        if (attachments.active() && !sendIsStale()) notice.set({ key: "chat.panel.attachment_read_failed", args: undefined });
        lease.finish("refused");
        return "refused";
      } finally {
        revisions?.release();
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
      if (taskId) reservedTask.set(false);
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
            restoreComposerText(retained);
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
      if (pending?.model) resolution.set({ run: result.run_id, model: pending.model });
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
        if (feedback && failure.code === -32602 && failure.message === "Invalid params: invalid type: map, expected a string") {
          // The unsupported-service notice promises a retained draft, which requires a verified owner.
          notice.set({ key: !request?.textOwner || request.textOwner !== feedbackTextOwner() ? "workbench.panel.selection_unavailable"
            : lines ? "chat.panel.evidence_unsupported" : "workbench.panel.selection_unsupported", args: undefined });
          return "refused";
        }
        if (feedback && selectionDenied(failure)) {
          notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
          return "refused";
        }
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
      notice.set({ key: "chat.panel.tier_separate", args: undefined });
      return;
    }
    if (value && /\s/.test(value)) {
      notice.set({ key: "chat.panel.tier_usage", args: undefined });
      return;
    }
    const waitForIdle = () => notice.set({ key: "chat.panel.tier_busy", args: undefined });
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
        notice.set({ key: "chat.panel.tier_read_failed", args: undefined });
        return;
      }
      if (!catalog.choices.some(({ id }) => id === value)) {
        const ids = catalog.choices.map(({ id }) => id).join(", ");
        notice.set(ids ? { key: "chat.panel.tier_unknown", args: { tier: String(value), choices: String(ids) } } : { key: "chat.panel.tier_no_choices", args: { tier: String(value) } });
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
  const localCommand = () => sdk.active() && !composing() && isAppearanceCommand(draft());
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
      notice.set(!row ? { key: "chat.panel.refresh_missing", args: { provider: String(current.selected) } } : !row.ok ? row.error || { key: "chat.panel.refresh_failed", args: undefined } : row.stale ? { key: "chat.panel.showing_cached_models", args: undefined } : { key: "chat.panel.models_refreshed", args: undefined });
      const catalog = await sdk.invoke("providers.catalog", { view: "all" });
      if (!valid()) return;
      const ids = PanelModel.matchingChatProviders(catalog, current.query) as string[] | null;
      if (!ids?.length) { providers.set(null); notice.set({ key: "chat.panel.no_matching_providers", args: undefined }); return; }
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
      case "clear":
        workbench.navigation(true);
        cleared.set(new Set(visibleKeys()));
        break;
      case "detail":
        if (!arg) { notice.set({ key: "chat.panel.detail_usage", args: { detail: String(detail) } }); break; }
        detail = option(["brief", "full"]);
        expandedTools.set({ value: detail === "full" });
        notice.set({ key: "chat.panel.detail_detail", args: { detail: String(detail) } });
        break;
      case "diff": layoutOverride.set(option(["auto", "unified", "split"])); break;
      case "verbose":
        verbose.update(value => !value);
        notice.set(verbose() ? { key: "chat.panel.verbose_mode_on", args: undefined } : { key: "chat.panel.verbose_mode_off", args: undefined });
        break;
      case "tools":
        if (arg) {
          toolMode.set(option(["off", "new", "all", "verbose"]));
          expandedTools.set({ value: arg === "verbose" });
        }
        notice.set({ key: "chat.panel.tools_mode", args: { mode: String(toolMode()) } });
        break;
      case "sessions":
        if (!showAndFocusSessions(true)) openSessions();
        break;
      case "pick-model":
        if (!openModelPicker) throw new MessageError(props.t, { key: "chat_shell.picker_unavailable", args: undefined });
        openModelPicker(arg); break;
      case "agents": {
        const key = sessionKey();
        if (!key) throw new MessageError(props.t, { key: "chat.panel.no_session", args: undefined });
        void loadChildren(key);
        openWorkspaceFrom("activity");
        break;
      }
      case "context":
        if (!sessionKey()) throw new MessageError(props.t, { key: "chat.panel.no_session", args: undefined });
        if (!workbench.contextAvailable()) showContext.set(true);
        else if (!workbench.directory("context")) throw new MessageError(props.t, { key: "chat_shell.context_unavailable", args: undefined });
        break;
      case "requests":
        if (!approvals.pendingCount() && !clarification.pending()) throw new MessageError(props.t, { key: "chat.panel.no_requests", args: undefined });
        if (approvals.pendingCount()) openWorkspaceFrom("approvals");
        else focusComposer();
        break;
      case "browser":
        if (!browserAvailable()) throw new MessageError(props.t, { key: "chat.panel.browser_unavailable", args: undefined });
        browserTab.set(null); openWorkspaceFrom("browser"); break;
      case "todo": {
        const tasks = plan()?.plan?.items ?? [];
        if (!arg) {
          tasksVisible.update(value => !value);
          notice.set(tasksVisible() ? { key: "chat.panel.tasks_panel_shown", args: undefined } : { key: "chat.panel.tasks_hidden", args: undefined });
          break;
        }
        if (arg === "retry") return retryPlan();
        if (!tasks.length) throw new MessageError(props.t, { key: "chat.panel.no_tasks", args: undefined });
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
        if (!key) throw new MessageError(props.t, { key: "chat.panel.no_message", args: undefined });
        cleared.set(new Set());
        if (name === "jump-user") jumpUser.set({ key });
        else { toolMode.set("all"); inspectTool.set({ key }); }
        break;
      }
      default: throw new MessageError(props.t, { key: "chat_shell.command_unavailable", args: { name } });
    }
  };

  const send = async (insert?: "force_insert") => {
    if (targetBlocked() || actionPending || !sdk.active() || composing() || thinking.open() || thinking.busy()) return;
    const input = draft();
    if (attachments.files().some(file => isWorkspaceSelection(file) || isDesignSelection(file))) return sendDraftMessage(input, insert);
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
        notice.set({ key: "chat.panel.thinking_unavailable", args: undefined });
        return;
      }
      if (await thinking.command(thinkingCommand[2]?.trim() ?? "", word === "think") && draft() === input) draft.set("");
      return;
    }
    const appearance = dispatchAppearanceCommand(sdk, input);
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
        notice.set({ key: "chat.panel.project_directory_fixed", args: undefined });
        return;
      }
      if (!cwdArgument) {
        notice.set(null);
        if (sessionKey()) return directory.request({ action: "inspect" }, input);
        if (!initialDirectory()) notice.set({ key: "chat.panel.agent_directory", args: undefined });
        draft.set("");
        return;
      }
      if (cwdArgument === "--reset") return chooseDirectory({ action: "reset" }, input);
      const path = directoryPath(cwdArgument);
      if (path) return chooseDirectory({ action: "switch", path }, input);
      notice.set({ key: "chat.panel.cwd_usage", args: undefined });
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
      if (unchanged()) notice.set({ key: "chat.panel.commands_failed", args: undefined });
      return;
    }
    if (!unchanged()) return;
    const rootEntries = entries.filter(c => c.name.toLowerCase() === word);
    const entry = rootEntries.find(c => c.children?.some(item => item.name.toLowerCase() === child)) ?? rootEntries.find(c => !c.is_namespace) ?? rootEntries[0];
    const selectedChild = entry?.children?.find(c => c.name.toLowerCase() === child);
    if (pinned && (pinned.word !== (selectedChild ? `${word} ${child}` : word) || !entry || pinned.identity !== commandIdentity(selectedChild ?? entry))) {
      notice.set({ key: "chat.panel.command_unavailable", args: { command: String(match[1]) } }); return;
    }
    const action = entry?.action;
    if (action) {
      const name = action.names[0];
      if (attachments.files().length || composing() || thinking.open() || actionPending) {
        notice.set({ key: "chat.panel.command_separate", args: undefined });
        return;
      }
      if (["new", "undo", "retry", "compress", "memory-mode", "pick-model", "quit"].includes(name) && !canSend()) {
        notice.set({ key: "chat.panel.busy", args: undefined }); return;
      }
      if (name === "replay" && match[2]?.trim() && activeRun()) {
        notice.set({ key: "chat.panel.replay_busy", args: undefined }); return;
      }
      if ((name === "new" || name === "sessions") && projectConversation()) {
        notice.set({ key: "chat.panel.project_fixed", args: undefined }); return;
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
            if (!opened) throw new MessageError(props.t, { key: "chat.panel.browser_resource", args: undefined });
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
          stop: async () => { if (!activeRun()) throw new MessageError(props.t, { key: "chat.panel.no_run", args: undefined }); await stop(true); },
          quit: async () => {
            if (!sdk.quitClient) throw new MessageError(props.t, { key: "chat.panel.disconnect_unavailable", args: undefined });
            clearDraftTextAndSyncComposer(session);
            try { await sdk.quitClient(); } catch (failure) {
              if (sdk.active() && epoch === conversationEpoch && !draft()) draft.set(input);
              throw failure;
            }
          },
          beforeNew: async (topic, create) => canChangeConversation() ? workbench.beforeNew(topic, create) : null,
          select: (key, current) => {
            if (!switchConversation(key, false, { newCommand: current })) throw new MessageError(props.t, { key: "chat.panel.open_failed", args: undefined });
          },
          retryReceipt: () => retryProvenance()?.receipt,
          retry: async (text, receipt) => {
            if (receipt) await sendMessageInternal(text, undefined, undefined, { receipt });
            else { draft.set(text); await sendMessage(text); }
          },
        }, action, match[2]?.trim() ?? "");
        if (result !== false && unchanged()) { draft.set(""); if (result) notice.set(result); }
      } catch (failure) {
        if (sdk.active() && epoch === conversationEpoch) report(failure);
      } finally { actionPending = false; }
      return;
    }
    if (!pinned && ((previous && !selectedChild && (!entry || previous !== commandIdentity(entry))) ||
        (previousChild && (!selectedChild || previousChild !== commandIdentity(selectedChild))))) {
      selectedCommand = previousChild ? {word: `${word} ${child}`, identity: previousChild} : {word, identity: previous!};
      notice.set({ key: "chat.panel.command_unavailable", args: { command: String(match[1]) } }); return;
    }
    const mode = entry?.mode_action;
    if (mode?.kind !== "set") return sendDraftMessage(text, insert);
    const argument = match[2]?.trim();
    const modes = entries.flatMap((entry) => entry.mode_action?.kind === "set" ? [entry.mode_action.id] : []);
    const usage = `/mode ${[...modes, "default"].join(" | ")}`;
    if (attachments.files().length) {
      notice.set({ key: "chat.panel.mode_command_with_usage", args: { usage: String(usage) } });
      return;
    }
    const fixed = fixedMode();
    if (fixed) {
      notice.set({ key: "chat.panel.fixed_mode", args: { mode: String(fixed) } });
      return;
    }
    if (argument) {
      notice.set({ key: "chat.panel.mode_syntax", args: { usage: String(usage) } });
      return;
    }
    if (!canSend()) {
      notice.set({ key: "chat.panel.mode_wait", args: undefined });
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
  // A virtualized list can contain authorized rows it has never mounted. Track row identities, not keys reused on refresh.
  const rendered: RenderedTranscript = {
    answers: new WeakSet(), prose: new WeakMap(),
    feedbackVisible: component => {
      const key = sessionKey();
      if (component) {
        const view = component === "evidence" ? "research" : component === "paragraph" ? "document" : "trade";
        const grant = key && historySourceGrant(key, view);
        return !!grant && historySources()?.[view] === grant && workbench.scope()?.session === key &&
          sessionReady() && !recovering() && !historyFailed() && workbench.available(view);
      }
      return !!key && !!feedbackOwner() && feedbackOwner() === sheetOwner() && sessionReady() && !recovering() &&
        !historyFailed() && workbench.available("sheet") && sheetAvailable(sdk, key);
    },
  };
  if (!props.projectRoom && sdk.registerOfflineReader) cleanup(sdk.registerOfflineReader(() => {
    if (!sessionKey() || projectConversation() || team() || !historyReady() || historyFailed() || loading() ||
        recovering() || waitingForAdmission() || fullscreen() || thoughtTarget() || showContext() || voiceOpen() || visibleWorkspace()) return null;
    let answer: AnswerRow | undefined;
    let prose: TextRow | undefined;
    const order = visibleKeys();
    for (let i = order.length - 1; i >= 0; i--) {
      const key = order[i];
      if (cleared().has(key)) continue;
      const row = rows.get(key)?.();
      if (!row || row.kind === "tool") continue;
      if (row.kind === "text" && row.role === "user") break;
      if (row.kind === "text" && (row.role !== "assistant" || !row.text.trim())) continue;
      if (row.kind === "answer") {
        if (!rendered.answers.has(row)) break;
        if (answer || (prose && prose.assistant_run_id !== row.answer.run_id)) break;
        answer = row;
      } else {
        if (!rendered.prose.has(row) || (answer && row.assistant_run_id !== answer.answer.run_id)) break;
        prose ??= row;
        if (!prose.assistant_run_id) break;
      }
      if (answer && prose) break;
    }
    if (!answer && !prose) return null;
    const run = answer?.answer.run_id ?? prose?.assistant_run_id;
    // Legacy history may omit run IDs. A live run always needs an explicit match.
    const current = activeRun() ?? (run ? latestRun() : null);
    if (current && run !== current) return null;
    const visible = prose && rendered.prose.get(prose)?.();
    if (!answer && !visible?.text) return null;
    return { block: answer && offlineBlock(answer), text: visible?.text,
      incomplete: !!activeRun() || !!prose?.streaming || !!visible?.pending || answer?.answer.block.complete === false };
  }));

  const canShortcut = () => sdk.chatForeground() && !composing() && !thinking.open() && !thinking.busy() && !voiceOpen() && !appearanceMenu() && !tierPickerOpen() && !fullscreen() && !team() && !thoughtTarget() && !workspaceOpen() && !showContext();
  sdk.commands.register({ id: "stop", label: props.t("chat.panel.stop_reply"), run: () => { if (canShortcut()) void stop(); } });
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
  sdk.commands.register({ id: "expand", label: props.t("chat.panel.toggle_tool_groups"), defaultKey: defaultKey("chat.expand"), run: () => {
    if (canShortcut()) expandedTools.set({ value: !expandedTools()?.value });
  } });

  const conversationName = () => sessionTitle() ?? (taskId ? props.t("chat.panel.task_conversation") : sessionKey() ?? props.t("chat.panel.new_conversation"));
  const contextLevel = () => vialLevel(occupancy());
  const contextStatus = () => vialStatus(occupancy(), props.t);
  const progressDetail = () => [contextDetail(currentProgress(), props.t), windowDetail(requestWindow(), props.t)].filter(Boolean).join(" · ");
  const contextDescription = () => [contextStatus(), progressDetail()].filter(Boolean).join(" · ");

  const windowTop = () => !!props.desktop && !props.desktop.belowHeader();
  const fullTranscript = () => !!props.desktop && !touchLayout() && !roomProjectId() && !fullscreen();
  const glass = () => chatGlass(fullTranscript());
  const sharedAction = () => platform.os === "macos" ? fullTranscript() : glass();
  const hasCapture = () => attachments.files().some((file) => "capture" in file);
  // Whitespace switches the affordance without making an empty message sendable.
  const voiceSlot = computed(() => sharedAction() && !draft().length && !hasCapture() && !activeRun());
  const transcriptAtWindowTop = () => fullTranscript() && windowTop();
  const paneWidth = signal(0);
  const paneHeight = signal(0);
  const dockHeight = signal(0);
  const columnInset = () => fullTranscript() ? (paneWidth() - chatColumnWidth(paneWidth())) / 2 : 0;
  const topInset = () => transcriptAtWindowTop() ? bleedTopInset() : 0;
  const titleInsets = signal({ left: 0, right: 0 });
  const onMainInsets = (left: number, right: number) => titleInsets.set({ left, right });
  const showHero = () => desktop() && !sessionKey() && keys().length === 0 && !sending() && !fullscreen();
  const dockInset = () => fullTranscript() ? dockHeight() + 24 : 0;
  const bottomFade = () => fullTranscript() && !glass() && historyReady() && !loading() && !showHero() ? dockHeight() + 64 : 0;
  const edgeColor = () => paneBackdrop() ? token("pane") : token("pane").slice(0, 7);
  const narrowTask = () => !!taskId && paneWidth() < 500 * props.fontFactor();
  const wideComposer = () => fullTranscript() || (!narrowTask() && horizontalSizeClass() !== "compact" && (props.desktop !== undefined || platform.os === "web"));
  const enlargedCompact = () => !wideComposer() && props.fontFactor() > 1;
  const stackedComposer = () => narrowTask() || enlargedCompact() || horizontalSizeClass() === "compact";
  const showCommands = () => !mention.match() && !fullscreen() && !sending() && !directory.busy()
    && draft().trimStart().startsWith("/") && !isAppearanceCommand(draft())
    && parseDirectoryCommand(draft()) === null && draft() !== dismissedCommandDraft();
  const appearanceChoices = () => {
    const menu = appearanceMenu();
    const choice = (label: string, next: string) => ({ label, next });
    if (menu === "root") return [choice(props.t("chat.panel.configure_font"), "font"), choice(props.t("chat.panel.configure_theme"), "theme")];
    if (menu === "font" || menu === "theme") return [choice(props.t("chat.panel.configure_desktop"), menu + " desktop"),
      ...(platform.os === "web" ? [] : [choice(props.t("chat.panel.configure_tui"), menu + " tui")])];
    const prefix = "/config " + menu + " ";
    if (menu.startsWith("font ")) return [choice(props.t("chat.panel.font_family"), prefix + "family "),
      choice(props.t("chat.panel.font_size"), prefix + "size "), choice(props.t("chat.panel.reset_font"), prefix + "reset")];
    if (menu === "theme tui") return [choice(props.t("chat.panel.theme_name"), prefix), choice(props.t("chat.panel.reset_theme"), prefix + "reset")];
    return [choice(props.t("chat.panel.system"), "/theme system"), choice(props.t("chat.panel.light"), "/theme light"),
      choice(props.t("chat.panel.dark"), "/theme dark"), choice(props.t("chat.panel.reset_theme"), "/theme reset")];
  };
  const requestedTask = signal<{ id: string; runId: string } | undefined>(undefined);
  const openTeam = (selected: TeamConversation, task?: { id: string; runId: string }) => {
    resetWorkspace(() => {
      requestedTask.set(task);
      exporting.set(null);
      thoughtTarget.set(null);
      team.set(selected);
    });
  };
  const canCreateTeam = () => canChangeConversation() && (!desktopHost || sessionKey() === null ||
    (historyReady() && !historyFailed() && !recovering() && sessionAgent() !== null &&
      agentChange()?.state !== "switching" && agentChange()?.state !== "checking"));
  const createTeam = () => <TeamRosterPopover sdk={sdk} t={props.t} leader={teamLeader}
    conversation={sessionKey} density={props.desktop?.density?.()} disabled={() => !canCreateTeam()}
    onCreated={openTeam} />;
  const sessionWorkspace = () => <Sessions sdk={sdk} desktop={desktop()} t={props.t}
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
      if (key === sessionKey()) hideWorkspace(() => team.set(null));
      else if (switchConversation(key, false, { name })) team.set(null);
    },
    deleted: (key) => {
      desktopDrafts.delete(key);
      sdk.dropSheets?.(key);
      if (key === sessionKey() && switchConversation(null, true)) notice.set({ key: "chat.panel.conversation_deleted", args: undefined });
    },
    openTeam,
  }} />;
  const needsNewDraft = () => !!sessionKey() || sending() || sdk.chatSendUnknown(null);
  const startConversation = () => {
    if (!canChangeConversation()) return;
    if (desktopHost ? switchConversation(null, false, { fresh: true }) : !needsNewDraft() || switchConversation(null)) {
      resetWorkspace(() => {
        team.set(null);
        focusComposer();
      });
    }
  };
  effect(() => {
    // Availability loss unmounts Voice and disposes its turn while leaving the explanation visible.
    if (!props.voiceAvailable() && voiceHold()) releaseVoiceHold();
    if (voiceOpen() && sharedAction() && (draft().length || hasCapture())) closeVoice();
    if (fullscreen() || workspaceOpen() || thoughtTarget() || team()) {
      closeVoice();
      conversationActionsOpen.set(false);
      confirmingClear.set(false);
    }
  });
  const composersBlocked = () => targetBlocked() || sdk.chatSendUnknown(sessionKey()) ||
    sending() || directory.busy() || !!activeRun() || waitingForAdmission() || recovering() || !!clarification.pending() ||
    (clearing() !== null && clearing() === sessionKey());
  const thinking = createThinking({ sdk, composing, session: sessionKey, model: selectedModel, agent: currentAgent, ready: () => historyReady() && !reservedTask(), t: props.t,
    independent: () => desktopHost && !projectConversation(),
    focus: focusComposer, notice: text => notice.set(text), disabled: () => composersBlocked() || savingSessionOption(),
    shortcut: () => canSend() && !showCommands() && !voiceOpen() && !workspaceOpen() && !team() && !thoughtTarget() && !appearanceMenu(),
    prepareSession: async (key, current) => {
      const path = initialDirectory();
      if (!path || projectConversation()) return;
      await directory.prepareSession(key, path, current);
      if (initialDirectory() !== path) throw new MessageError(props.t, { key: "chat.panel.cwd_changed", args: undefined });
    },
    bind: (key, target) => {
      if (!sdk.rememberChat(key)) throw new MessageError(props.t, { key: "chat.panel.bind_failed", args: undefined });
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
  const composingForWorkspace = () => platform.os === "web" && composing();
  if (platform.os === "web" && host.available()) {
    cleanup(host.on("aleph.workspace.compositionBlocked", () => {
      if (sdk.chatForeground() && composingForWorkspace()) workspaceBlocked.set(true);
    }));
  }
  const mention = createDirectMention(sdk, draft, () => desktopHost, composing, sessionKey, draftSelection);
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
    const neutral = props.t("chat.panel.message_aleph");
    if (!fullTranscript() || !canSwitchAgent() || mention.failed()) return neutral;
    if (!mention.agents()?.some(agent => agent.id !== currentAgent())) return neutral;
    const width = inputWidth() / props.fontFactor();
    if (width < 100) return props.t("chat_shell.switch_short");
    if (width < 260) return props.t("chat_shell.switch_medium");
    return props.t("chat_shell.switch_long");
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
    if (composing() || agentChange()?.state === "switching") return;
    const edited = mention.consume();
    if (!edited || team() || !sdk.chatForeground()) return;
    composer?.focus();
    const epoch = conversationEpoch;
    requestAnimationFrame(() => {
      if (sdk.active() && epoch === conversationEpoch && sdk.chatForeground() && !team() && !composing() && draft() === edited.text) {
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
  const toolDisplay = (tool: Parameters<typeof chatToolDisplay>[0]) => fullTranscript()
    ? chatToolDisplay(tool, chatColumnWidth(paneWidth()), props.fontFactor()) : undefined;
  const pickWorkingDirectory = () => <If when={!projectConversation()}>
    <Each of={[sessionKey() ?? ""]}>
      {(key) => <ComposerProjects toolDisplay={toolDisplay("directory")} sdk={sdk} t={props.t} workingDirectory={{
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
  const voiceLabel = () => props.t("chat.panel.voice_conversation");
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
  const sharedButton = floatingToolClass("composer");
  // On GTK, spinning over the sampled composer invalidates the backdrop
  // even when nothing is happening. Keep the busy indicator animated.
  const voiceIcon = () => <VoiceOrb size={sharedAction() ? 36 : 20} state={voiceIconState()}
    reducedMotion={reduceMotion() || (platform.os === "linux" && glass() && voiceIconState() === "idle")} />;
  const voiceTrigger = composerTrigger();
  // Keep the live voice session mounted while its trigger doubles as the run's stop control.
  const voiceRun = () => sharedAction() && voiceOpen() && !!activeRun() && !localCommand();
  const triggerLabel = () => voiceRun() ? props.t("chat.panel.stop") : voiceLabel();
  const voice = () => <ComposerPopover selector returnFocus={voiceTrigger.current} open={voiceOpen()} change={(open, reason) => {
    if (!open && reason === "triggerPress" && voiceRun()) void stop();
    else if (!open) closeVoice();
    else if (!composersBlocked()) voiceOpen.set(true);
  }} trigger={platform.os === "macos" || sharedAction() ?
    <View ref={voiceTrigger.ref} role="button" focusable disabled={!voiceRun() && composersBlocked()}
      class={sharedAction() ? `${sharedButton} bg-primary/10 hover:bg-primary/15 active:bg-primary/25 disabled:opacity-40` : composerToolbarIconClass()}
      accessibilityLabel={triggerLabel()} tooltip={triggerLabel()} delayLongPress={450} onLongPress={startVoiceHold}
      onTouchEnd={() => voiceHold()?.end(true)} onTouchCancel={cancelVoiceHold} onMouseLeave={cancelVoiceHold}>
      <If when={voiceRun()} else={voiceIcon}><Text class="text-sm text-foreground">■</Text></If>
    </View> :
    <PanelAction ref={voiceTrigger.ref} tone="quiet" icon class={composerToolbarIconClass()} disabled={composersBlocked()}
      accessibilityLabel={voiceLabel()} tooltip={voiceLabel()}>
      {voiceIcon}
    </PanelAction>
  }>
    <If when={voiceOpen()}>
      <If when={props.voiceAvailable()} else={<View class="gap-1">
        <Text class="text-xs text-muted-foreground">{
          props.t("chat.panel.voice_unavailable")
        }</Text>
        <Text class="text-xs text-muted-foreground">{
          props.t("chat.panel.voice_enable")
        }</Text>
      </View>}>
        <Voice sdk={sdk} compact composerScope={composerVoiceScope} t={props.t} hold={voiceHold} onStatus={status => {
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
    const canNotify = () => current() && !noticeError();
    exporting.set(request);
    notice.set(null);
    focusComposer();
    try {
      if (action === "export") {
        const filename = await exportConversationArtifact(sdk, key, "markdown");
        if (canNotify()) notice.set({ info: { key: "chat.panel.exported_filename", args: { filename } } });
        return;
      }
      const result = await saveConversationMarkdown(sdk, key, action, current, fileHost);
      if (!canNotify() || result === "stale" || result === "cancelled") return;
      notice.set({ info: ({
        copied: { key: "chat_shell.copied", args: undefined },
        "copy-requested": { key: "chat_shell.copy_requested", args: undefined },
        saved: { key: "chat_shell.saved", args: undefined },
        "download-started": { key: "chat_shell.download_started", args: undefined },
      } as const)[result] });
    } catch (error) {
      if (!canNotify()) return;
      if (error instanceof RpcError && (error.code === RESOURCE_NOT_FOUND || error.code === PERMISSION_DENIED)) {
        notice.set({ key: "chat_shell.conversation_unavailable", args: undefined });
      } else {
        notice.set(({
          copy: { key: "chat_shell.copy_failed", args: undefined },
          download: { key: "chat_shell.download_failed", args: undefined },
          export: { key: "chat.panel.export_unconfirmed", args: undefined },
        } as const)[action]);
      }
    } finally {
      if (exporting() === request) exporting.set(null);
    }
  };
  const markdownButton = (action: "copy" | "download") => {
    const label = () => action === "copy" ? props.t("chat_shell.copy_markdown") : props.t("chat_shell.download_markdown");
    const unavailable = () => {
      if (!sessionKey() || !historyReady()) return props.t("chat_shell.open_first");
      if (action === "download" && !canDownload) return props.t("chat_shell.download_unavailable");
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
      if (result?.session_key !== key || typeof result.cleared !== "boolean") throw new MessageError(props.t, { key: "chat.panel.clear_receipt", args: undefined });
      await load();
    } catch (error) {
      if (current()) notice.set(error instanceof RpcError ? error.message
        : { key: "chat.panel.clear_unconfirmed", args: undefined });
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
      throw new MessageError(props.t, { key: "chat.panel.prompt_source_missing", args: undefined });
    }
    if (provenance.attachments) {
      throw new MessageError(props.t, { key: "chat.panel.prompt_files_missing", args: undefined });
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
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()} glass={glass}
        testID={glass() ? "chat-glass-more" : undefined} accessibilityLabel={props.t("chat.panel.conversation_actions")}>
        <WorkbenchIcon name="more" color="muted-foreground" />
      </PanelAction>
    }>
      <View class="gap-1">
        <If when={confirmingClear()} else={<>
          <ComposerChoice title={props.t("chat.panel.export_markdown")} disabled={exporting() !== null}
            onPress={() => { conversationActionsOpen.set(false); void exportMarkdown("export"); }} />
          <ComposerChoice title={props.t("chat.panel.clear_draft")} disabled={!draft() && attachments.files().length === 0}
            onPress={() => { conversationActionsOpen.set(false); clearDraft(); }} />
          <ComposerChoice title={props.t("chat.panel.clear_history")} disabled={!canSend() || clearing() !== null}
            onPress={() => confirmingClear.set(true)} />
        </>}>
          <Text class="px-2 py-1 text-xs text-muted-foreground">{props.t("chat.panel.clear_warning")}</Text>
          <View class="flex-row justify-end gap-2">
            <PanelAction tone="quiet" testID="clear-conversation-cancel" onPress={() => confirmingClear.set(false)}><Text>{props.t("common.cancel")}</Text></PanelAction>
            <PanelAction tone="danger" testID="clear-conversation-confirm" disabled={!canSend()} onPress={() => void clearConversation()}>
              <Text class="text-destructive">{props.t("chat.panel.confirm_clear")}</Text>
            </PanelAction>
          </View>
        </If>
      </View>
    </ComposerPopover>
  </If>;
  const pickModel = () => <ModelPicker toolDisplay={taskId ? "label" : toolDisplay("model")} sdk={sdk} request={show => { openModelPicker = show; }} selected={selectedModel()} select={(choice) => selectedModel.set(choice)}
    disabled={composersBlocked()} compact={wideComposer()} t={props.t} />;
  const pickReasoning = () => <ReasoningPicker toolDisplay={toolDisplay("reasoning")} state={thinking} compact={wideComposer()} t={props.t}
    disabled={composersBlocked() || savingSessionOption()} />;
  const pickMode = () => <ChatSessionOptions toolDisplay={toolDisplay("mode")} sdk={sdk} kind="mode" value={fixedMode() ?? sessionMode()}
    fixed={fixedMode() !== null} t={props.t} inheritedMode={inheritedMode} loadModes={() => loadModeCatalog(true)}
    select={(value) => selectSessionOption("session_mode", value)} disabled={composersBlocked() || savingSessionOption()} />;
  const pickTier = () => <ChatSessionOptions toolDisplay={taskId ? "label" : toolDisplay("tier")} sdk={sdk} kind="exec_tier" value={draftTier()?.value ?? sessionTier()}
    open={tierPickerOpen} t={props.t} select={(value) => selectSessionOption("exec_tier", value)} disabled={!canSend()} />;
  const attach = () => <PanelAction tone="quiet" icon glass={glass} testID={glass() ? "chat-glass-attach" : undefined}
    class={fullTranscript() ? floatingToolClass("attachment", glass()) : composerToolbarIconClass()}
    disabled={savingSessionOption() || waitingForAdmission() || attachments.picking() || !attachments.available()}
    accessibilityLabel={props.t("chat.panel.attach_files")} onPress={() => void attachments.choose()}>
    <WorkbenchIcon name="attach" color="muted-foreground" />
  </PanelAction>;
  const submitFollowUp = () => <>
    <If when={queueControls() && hasQueuedWork()}>
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()} disabled={!localCommand() && (!canSubmit() || !hasFollowUpDraft())}
        onPress={() => void send()} tooltip={props.t("chat.panel.queue_follow_up")}
        accessibilityLabel={props.t("chat.panel.queue_follow_up")}>
        <WorkbenchIcon name="queue" color="foreground" />
      </PanelAction>
    </If>
    <If when={hasQueuedWork() ? queueControls() : fullTranscript()}>
      <PanelAction tone="quiet" icon class={composerToolbarIconClass()} disabled={!hasQueuedWork() || (!localCommand() && !canForceInsert())}
        onPress={() => void forceInsert()} tooltip={props.t("chat.panel.force_insert")}
        accessibilityLabel={props.t("chat.panel.force_insert")}>
        <WorkbenchIcon name="forceInsert" color="foreground" />
      </PanelAction>
    </If>
  </>;
  const iconSubmit = () => fullTranscript() || desktop();
  const submitClass = () => sharedAction() ? sharedButton : fullTranscript() ? "size-9 rounded-full shrink-0" : desktop() ? "rounded-full" : "px-4";
  const sendButton = () => <If when={activeRun() && !localCommand()} else={
    <If when={localCommand() || !hasQueuedWork()}>
      <PanelAction tone={sharedAction() ? "quiet" : "primary"} icon={iconSubmit()}
        class={sharedAction() ? `${sharedButton} border-transparent hover:opacity-90 active:opacity-80` : submitClass()}
        disabled={!localCommand() && (!canSubmit() || (!draft().trim() && !hasCapture()))}
        onPress={() => void send()} tooltip={props.t("chat.send")}
        accessibilityLabel={props.t("chat.send")}>
        <If when={sharedAction()} else={<Text class="text-sm text-primary-foreground">{iconSubmit() ? "↑" : props.t("chat.send")}</Text>}>
          <SendArrow />
        </If>
      </PanelAction>
    </If>
  }>
    <PanelAction icon={iconSubmit()} class={submitClass()}
      onPress={() => void stop()} tooltip={props.t("chat.panel.stop")} accessibilityLabel={props.t("chat.panel.stop")}>
      <Text class="text-sm text-foreground">{iconSubmit() ? "■" : props.t("chat.panel.stop")}</Text>
    </PanelAction>
  </If>;
  const composerTools = () => <>
    {attach()}{pickWorkingDirectory()}{pickModel()}{pickMode()}{pickTier()}{pickReasoning()}
  </>;
  const composerActions = () => <>
    <If when={fullTranscript()}>{markdownButton("copy")}{markdownButton("download")}</If>
    {submitFollowUp()}
    <If when={!sharedAction() || voiceSlot() || voiceOpen()}>{voice}</If>
    <If when={!sharedAction() || (!voiceSlot() && !voiceOpen())}>{sendButton}</If>
  </>;
  const openSessions = () => sdk.navigate("aleph:overview", { section: "sessions", session_key: sessionKey() });
  const showAndFocusSessions = (search: boolean): boolean => {
    if (!desktop() || composing() || !props.desktop || fullscreen() || thoughtTarget() || team()) return false;
    if (!props.desktop.showSidebar()) props.desktop.toggleSidebar();
    focusSessions.set({ search });
    return true;
  };
  sdk.commands.register({
    id: "find-conversation", label: props.t("chat.panel.find_conversation"),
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
          label={props.t("chat.panel.start_new_conversation")} onPress={startConversation}>
          <WorkbenchIcon name="compose" />
        </NavigationRow>
        <NavigationRow class="justify-center" density={desktopControls.density?.()} disabled={!canChangeConversation()}
          label={props.t("chat.panel.back_to_sessions")} onPress={openSessions}>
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
  const conversationFiles = createConversationFiles(props.t, sdk, () => filesAvailable() ? sessionKey() : null, (count) => {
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
      if (sdk.active() && epoch === conversationEpoch) notice.set({ key: "chat.panel.pin_failed", args: undefined });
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
      if (sdk.active() && epoch === conversationEpoch) notice.set({ key: "chat.panel.pin_failed", args: undefined });
    }
  }
  const resyncingConversation = () => recovering() && !historyFailed();
  const awaitingApproval = () => approvals.pendingCount() > 0;
  const replying = () => agentChange()?.state !== "switching" && !recovering() && !awaitingApproval() && ((activeRun() && !canResume()) || sending() || !!settling());
  const replyLabel = () => {
    const tail = rows.get(keys().at(-1) ?? "")?.();
    if (tail?.kind === "tool") return props.t("chat.panel.processing");
    return settling() || (tail?.kind === "text" && tail.streaming && tail.text) ? props.t("chat.panel.replying") : props.t("chat.panel.thinking");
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
      accessibilityLabel={props.t("chat.panel.context")} accessibilityDescription={contextDescription()} tooltip={contextDescription()}
      expanded={showContext()} onPress={() => showContext.set(!showContext())}>
      <ContextVial level={contextLevel} progress={currentProgress} omitted={hasOmissions} t={props.t} />
    </PanelAction>
  );
  const contextPanel = (close?: () => void) => (
    <If when={sessionKey()}>
      <View class="gap-1">
        <View class="flex-row flex-wrap gap-2">
          <If when={vialShort(occupancy())}>{short => <PanelMeta numeric>{short()}</PanelMeta>}</If>
          <Text class="text-xs text-muted-foreground" style={{ fontVariant: ["tabular-nums"] }}>{contextStatus()}</Text>
          <If when={cachePercentage() !== null}>
            <Text class="text-xs text-muted-foreground" style={{ fontVariant: ["tabular-nums"] }}>
              {() => `${props.t("chat.panel.cache")} ${cachePercentage()}%`}
            </Text>
          </If>
        </View>
        <If when={currentProgress() || hasOmissions()}>
          <Text class="text-xs text-foreground" style={{ fontVariant: ["tabular-nums"] }}>{progressDetail()}</Text>
        </If>
        <ContextSheet session={sessionKey} turnTokens={turnTokens} sdk={sdk} t={props.t}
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
    if (!run || !key || scope?.run !== run || scope.session !== key || !workbench.available("research")) return;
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
    if ((!workbench.available("sheet") && !workbench.available("document") && !workbench.available("catalog")) || !sessionKey()) return;
    return sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { session_key: string; session_instance?: string; run_id?: string; kind: string; id: string; revision?: string };
      if (topic === "workbench.changed" && event?.kind === "application" && event.session_key === sessionKey()) {
        workbench.applicationChanged(event.session_instance);
        return;
      }
      if (recovering() || topic !== "workbench.changed" || (event?.kind !== "sheet" && event?.kind !== "document" && event?.kind !== "surface") || event.session_key !== sessionKey() ||
          !event.run_id || event.run_id !== activeRun() || !event.id) return;
      const key = { session: event.session_key, kind: event.kind, id: event.id } as const;
      workbench.handleChange(key, event.run_id, event.revision);
    });
  });
  cleanup(sdk.on("research.changed", ({ topic, data }) => {
    if (topic === "research.changed" && (data as { session_key?: string } | null)?.session_key === sessionKey()) {
      // Privacy is session-wide. Invalidate reads without changing ownership of pending receipts.
      researchReadGeneration.update(value => value + 1);
      void discoverResearch();
    }
  }));
  const resolveEvidence = (ref: EvidenceRef | null) => {
    if (!ref) return null;
    const visible = keys();
    const index = visible.indexOf(ref.message);
    if (index < 0 || index !== visible.lastIndexOf(ref.message)) return null;
    const row = rows.get(ref.message)?.();
    return row?.kind === "tool" ? evidenceRow(ref, sessionKey(), [row]) : null;
  };
  const canOpenResult = () => !workbench.pinned() && !workbench.pendingLeave() && !workbench.picking() &&
    (!workbench.loaded()?.sheet || workbench.loaded()?.sheet?.status() === "saved");
  function answerOwner() {
    const owner = sheetOwner();
    return owner && JSON.stringify([owner, conversationEpoch, binding(), sdk.workspaceGeneration()]);
  }
  const answerSheets: AnswerSheets = {
    identity: answerOwner,
    sdk, session: sessionKey, navigation: workbench.navigation, project: () => workbench.scope()?.project,
    owner() {
      const owner = answerOwner(), session = sessionKey();
      if (!owner || !session || !sdk.chatForeground() || !sessionReady() || historyFailed() || recovering() || loading() ||
          composing() || team() || !workbench.available("sheet") || !sheetAvailable(sdk, session)) return null;
      return owner;
    },
    current: row => rows.get(row.key)?.() === row && keys().includes(row.key),
    canOpen: canOpenResult,
    setTitle: workbench.editorTitle.set,
    open: workbench.openResult,
    back(instance, source) {
      const matches = keys().filter(key => {
        const row = rows.get(key)?.();
        return row?.kind === "answer" && matchesAnswer(row, instance, source);
      });
      if (matches.length !== 1 || !visibleKeys().includes(matches[0]) ||
          workbench.loaded()?.sheet?.instance() !== instance || workbench.pendingLeave()) return false;
      cleared.set(new Set());
      workbench.close();
      jumpUser.set({ key: matches[0] });
      return true;
    },
  };
  const reviewTurns = computed(() => {
    const turns = new Map<string, TextRow[]>();
    for (const id of keys()) {
      const item = rows.get(id)?.();
      if (item?.kind !== "text" || item.role !== "assistant" || !item.assistant_run_id || !item.evidence?.length) continue;
      const group = turns.get(item.assistant_run_id);
      if (group) group.push(item);
      else turns.set(item.assistant_run_id, [item]);
    }
    return turns;
  });
  const creatingReviews = new Set<string>();
  const reviewFailure = signal<string | null>(null);
  function reviewEntry(key: string) {
    const row = rows.get(key)?.(), session = sessionKey(), history = reviewHistory(), owner = resultOwner();
    if (row?.kind !== "text" || row.role !== "assistant" || !row.evidence?.length || !session || !history || !owner) return null;
    const epoch = conversationEpoch;
    const allowed = () => sdk.active() && epoch === conversationEpoch && owner === resultOwner() && history === reviewHistory() &&
      history.grant === reviewGrant(session) && sdk.chatForeground() && sessionReady() && !historyFailed() && !recovering() &&
      !loading() && !composing() && !team() && workbench.available("catalog") && canOpenResult();
    if (!allowed()) return null;
    const run = row.assistant_run_id;
    if (!run) return null;
    const group = reviewTurns().get(run);
    if (!group || group.at(-1) !== row) return null;
    const refs = group.flatMap(item => item.evidence!);
    if (refs.some(r => r.owner.session !== session || r.owner.run !== run) ||
      refs.reduce((n, r) => n + r.roles.length, 0) > 255) return null;
    const id = JSON.stringify([owner, epoch, history.instance, run]);
    const project = workbench.scope()!.project;
    const review = reviewSlot(sdk, session, history.instance, project, run);
    if (!review) return null;
    const confirmation = review.changed();
    return { failed: reviewFailure() === id, changed: confirmation !== null, async open() {
      const revision = draftRevision, files = attachments.files();
      const current = () => {
        const latest = reviewTurns().get(run);
        return allowed() && revision === draftRevision && files === attachments.files() &&
          latest?.length === group.length && group.every((item, index) => latest[index] === item);
      };
      if (!current() || creatingReviews.has(id) || workbench.scope()?.project !== project ||
        reviewSlot(sdk, session, history.instance, project, run) !== review) return;
      creatingReviews.add(id);
      const navigation = workbench.navigation(true);
      reviewFailure.set(null);
      try {
        const target = await reviewKey(sdk, session, history.instance, review, refs, props.t("workbench.panel.review_notes"), confirmation,
          () => current() && navigation === workbench.navigation());
        if (!target || !current() || navigation !== workbench.navigation()) return;
        if (target === "changed") {
          reviewFailure.set(id);
          return;
        }
        const slot = catalogMemory(sdk, session, project, target.id);
        if (!slot) return;
        slot.view = "catalog";
        slot.evidenceInstance = history.instance;
        workbench.openResult({ ref: { type: "object", key: target }, instance: history.instance, current,
          unavailable: () => reviewFailure.set(id) });
      } catch { if (current() && navigation === workbench.navigation()) reviewFailure.set(id); }
      finally { creatingReviews.delete(id); }
    } };
  }
  const results: ResultActions = {
    review: reviewEntry,
    answerSheets,
    history: run => historyResults.calls(run).filter(call => !results.links(run, call).length),
    restore: historyResults.restore,
    links(run, call) {
      const owner = resultOwner();
      const links = resultLinks().filter(item => item.owner === owner && item.run === run && (call === undefined || item.call === call) &&
        (!item.link.current || item.link.current()));
      return links.flatMap(({ link }, index) => {
        const kind = link.ref.key.kind;
        const view = kind === "simulation" ? "trade" : kind === "surface" || kind === "application" ? "catalog" : kind === "webpage" ? "browser" : kind;
        return workbench.available(view) && links.findIndex(item => sameResource(item.link.ref.key, link.ref.key) &&
          (link.ref.type !== "application" || item.link.ref.revision === link.ref.revision)) === index ? [link] : [];
      });
    },
    open(link) {
      if (resultLinks().some(item => item.link === link && item.owner === resultOwner())) workbench.openResult(link);
    },
    available: () => workbench.available("activity"),
    evidence(row) {
      const session = sessionKey();
      const ref: EvidenceRef | null = session && results.available()
        ? { type: "evidence", session, run: row.run_id, message: row.key, call: row.tool_call_id }
        : null;
      if (!resolveEvidence(ref)) { evidence.set(null); return; }
      evidence.set(ref);
      workbench.directory("activity");
    },
  };
  const recentTools = () => keys().slice(-100).reverse().flatMap((key) => {
    const row = rows.get(key)?.();
    return row?.kind === "tool" ? [row] : [];
  }).slice(0, 20);
  const toolStatus = (status: ToolRow["status"]) => ({ pending: props.t("chat.panel.pending"), running: props.t("chat.panel.running"), ok: props.t("chat.panel.completed"), error: props.t("chat.panel.failed") })[status];
  const restorableDrafts = computed(() => fullscreen() ? [] : sdk.chatDrafts());
  return (
    <View class={desktop() ? "flex-1 min-w-0 flex-row" : "flex-1 min-w-0 flex-row bg-background"}>
      <If when={!props.projectRoom && !desktop() && horizontalSizeClass() !== "compact" && !fullscreen() && !team()}>
        <PaneFrame role="navigation" class="w-60">{sessionWorkspace()}</PaneFrame>
      </If>
      <If when={team()}>{(selected) => <TeamConversationView sdk={sdk} team={selected} t={props.t} initialTask={requestedTask()} windowTop={windowTop()} preferredWorkspaceWidth={props.workspaceWidth()} onWorkspaceWidth={props.changeWorkspaceWidth}
        unreadRevision={id => unreadTeams().get(id) ?? 0} onHistoryRead={clearTeamUnread}
        close={() => team.set(null)} />}</If>
      <If when={thoughtTarget()}>
        {(target) => <ThoughtReader sdk={sdk} target={target()} t={props.t} close={() => thoughtTarget.set(null)} />}
      </If>
      <Workbench sdk={sdk} controller={workbench} hidden={team() !== null || thoughtTarget() !== null}
        windowTop={windowTop()}
        band={fullscreen() ? null : { unread: unreadFiles, toggle: toggleWorkspace, composing: composingForWorkspace, buttonRef: workspaceButtonRef,
          floatingChat: fullTranscript, mainHandlesWindowDrag: transcriptAtWindowTop, onMainInsets }}
        preferredWidth={props.workspaceWidth()} onCommitWidth={props.changeWorkspaceWidth} t={props.t} main={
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
                  <Text>{props.t("chat.panel.back_to_project")}</Text>
                </PanelAction>
              }</If>
              <If when={horizontalSizeClass() === "compact" && !roomProjectId() && !taskId}>
                <PanelAction tone="quiet" accessibilityLabel={props.t("chat.panel.back_to_sessions")} label={props.t("chat.panel.sessions")} disabled={!canChangeConversation()}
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
                <WorkspaceToggle open={workspaceOpen()} t={props.t} icon={enlargedCompact()}
                  buttonRef={workspaceButtonRef} composing={composingForWorkspace()} onPress={toggleWorkspace} unread={unreadFiles()} />
              </If>
            </View>
            <View class={showConversationTools() ? "flex-row flex-wrap items-center gap-2" : "hidden"}>
              <If when={resyncingConversation()}><Text class="text-xs text-muted-foreground">{props.t("chat.panel.resyncing_conversation")}</Text></If>
              <If when={trayAvailable()}>
                <PanelAction ref={rememberOpener("tray")} onPress={() => openWorkspaceFrom("tray")}
                  accessibilityLabel={props.t("chat.panel.open_file_tray")} expanded={visibleWorkspace() === "tray"}
                  label={props.t("chat.panel.tray")} />
              </If>
              <If when={awaitingApproval() && workbench.available("approvals")}>
                <PanelAction ref={rememberOpener("approvals")} onPress={() => openWorkspaceFrom("approvals")}>
                  <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{props.t("chat.panel.waiting_for_approval")}</Text>
                </PanelAction>
              </If>
              <If when={replying()}>
                <ReplyStatus foreground={sdk.chatForeground} label={replyLabel()} />
              </If>
              <If when={sessionKey()}>
                <If when={showNewConversation()}>
                  <PanelAction tone="quiet" accessibilityLabel={props.t("chat.panel.start_new_conversation")} disabled={!canChangeConversation()}
                    onPress={startConversation} label={props.t("chat.panel.new_conversation")} />
                </If>
                <If when={showHistoryTools()}>
                  {contextButton()}
                  <If when={filesAvailable()}>
                    <PanelAction tone="quiet" ref={rememberOpener("files")}
                      onPress={() => openWorkspaceFrom("files")} accessibilityLabel={props.t("chat.panel.open_files")}
                      expanded={visibleWorkspace() === "files"} label={props.t("chat.panel.files")} />
                  </If>
                  <If when={workbench.available("activity")}>
                    <PanelAction ref={rememberOpener("activity")}
                      onPress={() => openWorkspaceFrom("activity")} expanded={visibleWorkspace() === "activity"}
                      label={props.t("chat.panel.activity")} />
                  </If>
                </If>
              </If>
              <If when={showDesignOpener()}>
                <PanelAction ref={rememberOpener("design")} class="self-start" onPress={() => openWorkspaceFrom("design")}
                  label={props.t("chat.panel.prototype_preview")} />
              </If>
              <If when={browserAvailable()}>
                <PanelAction ref={rememberOpener("browser")} onPress={() => openWorkspaceFrom("browser")}
                  label={props.t("chat.panel.browser")} />
              </If>
            </View>
          </View>
        </If>
        <If when={showContext()}>{contextPanel(closeContext)}</If>
        <If when={loading()}>
          <Text class="text-muted-foreground" style={{ marginTop: topInset(), marginLeft: columnInset() }}>{props.t("chat.panel.loading_conversation")}</Text>
        </If>
        <If when={!loading() && historyReady()}>
          <If when={(desktop() || props.welcome?.()) && !sessionKey() && keys().length === 0 && !sending() && !fullscreen()}
            else={<TranscriptList rendered={rendered} topInset={topInset()} columnInset={columnInset()} titleInsets={titleInsets()}
            bottomFade={panelGround() === "altitude" ? 0 : bottomFade()}
            dockHeight={dockInset()} keys={() => visibleKeys().filter(k => !cleared().has(k) && (toolMode() !== "off" || rows.get(k)?.()?.kind !== "tool"))}
            jumpUser={jumpUser} verbose={verbose} showProgress={() => toolMode() !== "new"} expandedTools={expandedTools} callKeys={keys} group={group} groupAnchor={groupAnchor} row={(key) => rows.get(key)} sdk={sdk} session={sessionKey} revealPhase={revealPhase} typingSpeed={props.typingSpeed}
            onRevealPending={onRevealPending} fullscreen={fullscreen} inspectRequest={inspectTool} dismissInspectRequest={() => inspectTool.set(null)} setFullscreen={setFullscreen}
            liveArrivals={liveArrivals} followRequest={followRequest} recovering={recovering}
            liveTimeline={() => !!activeRun() || !!settling() || sending()}
            outcome={outcome} canViewOutcome={canViewOutcome} onOutcomeVisible={onOutcomeVisible} t={props.t}
            canJump={() => !fullscreen() && !thoughtTarget() && !showContext()}
            results={results} onThoughts={(run) => {
              const session = sessionKey();
              if (session && sdk.active()) hideWorkspace(() => thoughtTarget.set({ session, run }));
            }}
            retryLastPrompt={retryLastPrompt}
            scrollback={scrolling} loadingOlder={loadingOlder} olderFailed={olderFailed}
            loadOlder={() => void loadOlder()} reloadLatest={() => void load()}
            canLoadOlder={() => !waitingForAdmission()}
            diagram={(source) => model.mermaidView(source) as Diagram}
            diff={diff} />}>
            <If when={props.welcome?.() && !draft()} else={<ChatHero topInset={topInset()} dockHeight={dockInset()} t={props.t} seed={(prompt) => { draft.set(prompt); focusComposer(); }} />}>
              <View class="flex-1 items-center justify-center gap-3 px-4">
                <Text role="header" class="text-xl font-semibold text-foreground">{props.t("chat.panel.ai_connected")}</Text>
                <Text class="text-muted-foreground">{props.t("chat.panel.welcome_choice")}</Text>
                <If when={props.welcome?.() === "tools"}>
                  <PanelAction label={props.t("chat.panel.help_me_set_up_aleph")} onPress={() => {
                    props.dismissWelcome?.();
                    void sendMessage(props.t("chat.panel.setup_prompt"));
                  }} />
                </If>
                <PanelAction tone="quiet" label={props.t("chat.panel.help_prompt")} onPress={() => {
                  props.dismissWelcome?.();
                  void sendMessage(props.t("chat.panel.help_prompt"));
                }} />
              </View>
            </If>
          </If>
        </If>
        <If when={panelGround() === "altitude" && bottomFade() > 0}>
          <EdgeFade edge="bottom" height={bottomFade()} color={edgeColor()} />
        </If>
        <If when={transcriptAtWindowTop()}>
          <PanelTitleDragMargins width={columnInset()} />
        </If>
        <GrowingComposer floating={fullTranscript()} stackActions={stackedComposer()} width={paneWidth()} viewport={paneHeight()}
          fontFactor={props.fontFactor()} onDockHeight={dockHeight.set}
          inlineClass={fullscreen() ? "hidden" : wideComposer()
            ? `${panelCard()} gap-1.5 px-3 py-2` : stackedComposer() ? "gap-1" : "flex-row items-end gap-2"}
          tools={<>{composerTools()}{conversationActions()}</>}
          leading={<If when={!wideComposer() && !stackedComposer()}>{attach}</If>}
          input={(style, measure) => (
            <PanelInput
              style={style()} onContentSizeChange={({ size }) => measure(size.height)}
              testID="chat-message-input" ref={(node) => { composer = node; }}
              value={draft()}
              onPaste={({ text }) => mention.paste(text)} onSelectionChange={mention.selection.set}
              onChange={({ value }) => editComposer(value)}
              onFocus={() => thinking.focused.set(true)} onBlur={() => thinking.focused.set(false)}
              onCompositionChange={({ composing: active }) => {
                if (active) desktopControls?.cancelSidebarAutoFocus?.();
                composing.set(active);
                if (!active) {
                  workspaceBlocked.set(false);
                  finishDirectMention();
                }
              }}
              onKeyPress={({ key }) => {
                if (key !== "Escape" || composing() || thinking.open()) return;
                if (mention.match()) mention.dismiss();
                else if (showCommands()) dismissedCommandDraft.set(draft());
                else if (canForceInsert()) void forceInsert();
                else if (!activeRun()) showAndFocusSessions(false);
              }}
              onSubmit={() => submitComposer(platform.os, composing, finishDirectMention, send)}
              multiline
              submitBehavior="submit"
              onLayout={({ bounds }) => inputWidth.set(bounds.size.width)}
              placeholder={messagePlaceholder()}
              accessibilityLabel={props.t("chat.panel.message")}
              autoFocus
              appearance={wideComposer() ? "plain" : undefined}
              class={fullTranscript() ? "placeholder:text-foreground/75" : wideComposer() ? "min-h-9 px-1 py-1.5" : stackedComposer() ? "min-h-10" : "flex-1"}
            />
          )}
          actions={<If when={fullTranscript()} else={
            <View class={wideComposer() ? "flex-row items-end gap-2" : "flex-row flex-wrap items-center gap-1"}>
              <If when={wideComposer()} else={<If when={stackedComposer()}>{attach}</If>}>
                <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">{composerTools()}</View>
              </If>
              {conversationActions()}{composerActions()}
            </View>
          }>{composerActions}</If>}>
        <If when={fullTranscript() && (resyncingConversation() || awaitingApproval() || replying() || showContextFallback() || currentProgress() || hasOmissions())}>
          <View class="flex-row flex-wrap items-center gap-2">
            <If when={resyncingConversation()}><Text class="text-xs text-muted-foreground">{props.t("chat.panel.resyncing_conversation")}</Text></If>
            <If when={awaitingApproval()}>
              <PanelAction ref={rememberOpener("approvals")} onPress={() => openWorkspaceFrom("approvals")}>
                <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{props.t("chat.panel.waiting_for_approval")}</Text>
              </PanelAction>
            </If>
            <If when={replying()}><ReplyStatus foreground={sdk.chatForeground} label={replyLabel()} /></If>
            <If when={showContextFallback()} else={
              <If when={currentProgress() || hasOmissions()}>
                <ContextVial level={contextLevel} progress={currentProgress} omitted={hasOmissions} t={props.t} />
              </If>
            }>{contextButton}</If>
          </View>
        </If>
        <If when={!fullscreen() && activeRun()}>
          <If when={canResume()}>
            <PanelStatus message={props.t("chat.panel.run_unknown")} />
          </If>
          <If when={canResume()} else={
            <If when={missingPrefix()}>
              <PanelAction tone="quiet" class="self-start" onPress={() => void load()} label={props.t("chat.panel.check_live_status")} />
            </If>
          }>
            <PanelAction tone="quiet" class="self-start" onPress={() => apply(model.resumeComposing() as Patch)}
              label={props.t("chat.panel.resume_composing")} />
          </If>
        </If>
        <If when={missingPrefix()}><PanelStatus message={props.t("chat.panel.missing_live")} /></If>
        <If when={unconfirmed()}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="min-w-0 text-sm text-muted-foreground">{props.t("chat.panel.unconfirmed_turns")}</Text>
            <PanelAction class="shrink-0" onPress={() => void load()} label={props.t("chat.panel.refresh_history")} />
          </View>
        </If>
        <If when={!fullscreen() && historyReady() && !historyFailed() ? recovery.view() : null}>{view =>
          <Recovery view={view()} sessionKey={sessionKey()!} translate={props.t} generating={!!activeRun()}
            busy={recovery.busy()} message={recovery.message()} evidence={recovery.evidence()} onAction={recovery.act} />}
        </If>
        <If when={droppedUnconfirmed()}><PanelStatus message={props.t("chat.panel.turn_preview_limit")} /></If>
        <If when={limited()}><PanelStatus message={props.t("chat.panel.details_missing")} /></If>
        <If when={resolution()?.run === latestRun() ? resolution() : null}>{row => <ModelResolution model={row().model} chinese={props.t.locale() === "zh-Hans"} />}</If>
        <If when={haltToken()}>{(token) => <PanelStatus message={props.t("errors.run_stopped", { reason: terminationReason(props.t, token()) })} />}</If>
        <If when={!fullscreen() && !projectConversation()}>
          <DirectoryStatus state={directory} t={props.t} draftPath={sessionKey() ? null : initialDirectory()}
            defaultInMenu={!!defaultDirectoryPath()} disabled={workingDirectoryDisabled()} />
        </If>
        <If when={providers()}>{current => <View class="gap-1">
          <Scroll class="max-h-40"><Each of={current().ids}>{id => <PanelAction onPress={() => providers.set({ ...current(), selected: id() })} disabled={current().busy}>
            <Text class={id() === current().selected ? "font-bold" : ""}>{id()}</Text>
          </PanelAction>}</Each></Scroll>
          <View class="flex-row gap-2">
            <PanelAction disabled={current().busy} onPress={() => { void refreshProvider(); }}><Text>{props.t("chat.panel.refresh_provider")}</Text></PanelAction>
            <PanelAction onPress={() => providers.set(null)}><Text>{props.t("chat.panel.close")}</Text></PanelAction>
          </View>
        </View>}</If>
        <If when={workspaceBlocked() && composingForWorkspace()}>
          <Text class="self-center max-w-full shrink-0 rounded-md bg-background px-2 py-1 text-sm text-foreground pointer-events-none"
            accessibilityLiveRegion="polite">{props.t("workbench.panel.finish_composition")}</Text>
        </If>
        <If when={noticeText()}>{(text) => <>
          <PanelStatus error={noticeError()} message={text()} />
          <If when={props.openProviderSettings && /provider|model[_ ]not[_ ]found|api[_ ]key|quota|authentication|模型|密钥|余额/i.test(text())}>
            <PanelAction tone="quiet" label={props.t("chat.panel.check_ai_connection")} onPress={() => props.openProviderSettings?.()} />
          </If>
        </>}</If>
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
            <PanelAction tone="quiet" label={props.t("chat.panel.dismiss_choices")} onPress={() => appearanceMenu.set("")} />
          </View>
        </If>
        <If when={fullscreen() ? null : turnRoute()}>{(route) =>
          <PanelStatus message={modeRouteLabel(route(), !!activeRun(), props.t)} />
        }</If>
        <If when={modeHelpText()}>{(text) => <PanelStatus message={text()} />}</If>
        <If when={historyError()}>{text => <PanelStatus error message={text()} />}</If>
        <If when={!fullscreen() && historyFailed()}>
          <PanelAction tone="quiet" class="self-start" onPress={() => { void load(); }} label={props.t("chat.panel.retry_history")} />
        </If>
        <If when={restorableDrafts().length > 0}>
          <Scroll class="max-h-24 shrink-0" scrollbar>
            <Each of={restorableDrafts()} key={item => item.draft}>{(item, index) => {
              const label = () => {
                const choice = item();
                if (choice.status === "unknown") return props.t("chat.panel.restore_unconfirmed");
                if (choice.status === "failed") return props.t("chat.panel.restore_failed_draft");
                const saved = props.t("chat.panel.return_to_saved_draft");
                return choice.summary === undefined ? saved : `${saved} ${index() + 1} · ${choice.summary}`;
              };
              return <PanelAction tone="quiet" class="self-start max-w-full" accessibilityLabel={label()} disabled={!canChangeConversation()}
                onPress={() => switchConversation(null, false, { restoreDraft: item().draft })}>
                <Text class="truncate text-sm text-foreground">{label()}</Text>
              </PanelAction>;
            }}</Each>
          </Scroll>
        </If>
        <If when={!fullscreen() && failedFeedback()}>
          <PanelAction tone="quiet" label={props.t("chat.panel.restore_failed_draft")} disabled={!canRestoreFeedback()} onPress={restoreFeedback} />
        </If>
        <If when={!fullscreen() && sdk.chatSendUnknown(sessionKey())}>
          <View class="flex-row items-center gap-2">
            <PanelStatus message={props.t("chat.panel.send_unknown")} />
            <If when={feedbackLookup()}>
              <PanelAction label={props.t("chat.panel.team_check_receipt")} disabled={sending()} onPress={checkFeedbackReceipt} />
            </If>
            <PanelAction tone="quiet" accessibilityLabel={props.t("chat.panel.dismiss_send_notice")} disabled={sending() && !!feedbackLookup()} onPress={() => sdk.dismissChatSendUnknown(sessionKey())} label={props.t("chat.panel.dismiss")} />
          </View>
        </If>
        <If when={!fullscreen()}>
          <Scroll class={wideComposer() ? "shrink-0" : plan() || directory.correction() ? "max-h-16 shrink-0" : "max-h-48 shrink-0"} scrollbar>
            <View class="gap-2">
              <Questionnaire t={props.t} state={clarification} fontFactor={props.fontFactor} />
              <If when={visibleWorkspace() !== "approvals" && historyReady() && !waitingForAdmission() && sessionKey()}>
                <ExecutionApprovalList t={props.t} state={approvals} returnFocus={focusComposer} />
              </If>
              <If when={!wideComposer()}>
                <If when={taskId} else={<>{pickModel}{pickMode}{pickTier}{pickReasoning}{pickWorkingDirectory}</>}>
                  <View class="flex-row flex-wrap items-center gap-1">{pickModel}{pickMode}{pickTier}{pickReasoning}</View>
                </If>
              </If>
            </View>
          </Scroll>
          <If when={attachments.files().length > 0}>
            <Scroll class={paneHeight() < 640 ? "max-h-24 shrink-0" : "max-h-36 shrink-0"} contentClass="gap-1" scrollbar>
              <Text class="text-xs text-muted-foreground">{props.t("chat.panel.attachment_limit")}</Text>
              <Each of={attachments.files()} key={(entry) => entry.id}>
                {(entry) => (
                  <View class="flex-row items-center gap-2">
                    <If when={draftAttachmentImage(entry())}>{(src) => (
                      <Image src={src()} class="h-12 w-16 rounded" style={{ objectFit: "contain" }}
                        accessibilityLabel={props.t("chat.panel.element_screenshot")} />
                    )}</If>
                    <Text class="flex-1 text-sm text-foreground">{attachmentDisplayName(entry())}</Text>
                    <If when={trayAvailable() && !("expiredResearch" in entry()) && !("selection" in entry()) && (!("capture" in entry()) || !!draftAttachmentImage(entry()))}>
                      <PanelAction disabled={pinningDraft()}
                        accessibilityLabel={`${props.t("chat.panel.pin")} ${draftAttachmentName(entry())}`} onPress={() => void pinDraft(entry())}
                        label={props.t("chat.panel.pin")} />
                    </If>
                    <PanelAction tone="quiet" disabled={attachments.picking()} accessibilityLabel={props.t("chat.panel.remove_name", { name: String(attachmentDisplayName(entry())) })}
                      onPress={() => attachments.remove(entry().id)} label={props.t("chat.panel.remove")} />
                  </View>
                )}
              </Each>
            </Scroll>
          </If>
          <If when={attachments.error()}>{(error) => <PanelStatus error
            message={error() === ATTACHMENT_LIMIT_ERROR ? props.t(attachmentLimit) : error()} />}</If>
        </If>
        <If when={!fullscreen() && !team() && !thoughtTarget() && historyReady() && !reservedTask() ? sessionKey() : null}>
          {(key) => <RunActivity sdk={sdk} session={key()} t={props.t} recovery={recovery.view()} revision={workflowRevision()} projectId={roomProjectId()}
            agentRevision={() => projectConversation() ? undefined : binding()?.revision} onAnswered={() => void load()} onOpenTask={(runId, id, target) => {
            if (!target) return;
            openTeam(target, { runId, id });
          }} />}
        </If>
        <If when={!fullscreen() && visibleWorkspace() !== "activity" && historyReady() && !waitingForAdmission() ? sessionKey() : null}>
          <Activity plan={visiblePlan} nodes={children} canOpen={canChangeConversation} fontFactor={props.fontFactor} openChild={openChild}
            t={props.t} planExpanded={planExpanded} togglePlan={() => planExpanded.update((open) => !open)} retryPlan={retryPlan} />
        </If>
        <If when={!fullscreen() && (queuedFollowUps().length > 0 || recoverableDrafts().length > 0)}>
          <PanelFloat inset class="px-3 py-1.5"><Scroll class="max-h-36">
            <If when={queuedFollowUps().length > 0}>
              <Text class="text-xs text-muted-foreground" accessibilityLiveRegion="polite">
                {() => props.t("chat.panel.queue_size", { count: String(queuedFollowUps().length) })}
              </Text>
            </If>
            <Each of={queuedFollowUps().filter(entry => entry.message || entry.owned)} key={entry => entry.run_id}>
              {entry => <View class="flex-row flex-wrap items-center gap-1">
                <Text class="min-w-0 flex-1 text-sm text-foreground" style={{ numberOfLines: 1 }}>
                  {entry().message || (props.t("chat.panel.attachments_only"))}
                </Text>
                <If when={entry().directory}>{(origin) =>
                  <Text class="max-w-48 truncate text-xs text-muted-foreground" accessibilityLabel={origin().cwd}>
                    {props.t("chat.panel.queued_in_directory", { directory: String(origin().cwd ?? props.t("chat.panel.agent_default_folder")) })}
                  </Text>
                }</If>
                <If when={entry().owned && queueControls()}>
                  <PanelAction tone="quiet" testID={`queued-edit-${entry().run_id}`} disabled={draftQueueBusy()} onPress={() => void changeQueuedDraft(entry(), "edit")}>
                    <Text>{props.t("chat.panel.edit_draft")}</Text>
                  </PanelAction>
                  <PanelAction tone="quiet" testID={`queued-remove-${entry().run_id}`} disabled={draftQueueBusy()} onPress={() => void changeQueuedDraft(entry(), "remove")}>
                    <Text>{props.t("chat.panel.remove")}</Text>
                  </PanelAction>
                </If>
              </View>}
            </Each>
            <Each of={recoverableDrafts()} key={item => item.recovery_id}>{item => {
              const confirm = () => pendingAcknowledgements().has(item().recovery_id);
              return <PanelAction tone="quiet" disabled={draftQueueBusy() || (!confirm() && !canRecoverDraft())}
                onPress={() => void claimRecoveredDraft(item())}>
                <Text>{confirm() ? (props.t("chat.panel.confirm_recovery")) : (props.t("chat.panel.recover_draft"))}</Text>
              </PanelAction>;
            }}</Each>
          </Scroll></PanelFloat>
        </If>
        <If when={desktopHost && !projectConversation() && currentAgent() && currentAgent() !== "main"}>
          <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{`@${currentAgent()}`}</Text>
        </If>
        <If when={unavailableAgent()}>{id => <PanelStatus error message={props.t("chat_shell.agent_unavailable", { id: id() })} />}</If>
        <If when={agentChange()?.state === "switching"}>
          <PanelStatus message={props.t("chat_shell.switching_agents")} />
        </If>
        <If when={switchReason()}>{reason => <View class="flex-row flex-wrap items-center gap-1">
          <PanelStatus error message={switchMessage(reason(), props.t)} />
          <If when={sessionKey()}>
            <PanelAction tone="quiet" label={props.t("chat_shell.refresh_agent")}
              onPress={() => { mention.retry(); void load(); }} />
          </If>
          <If when={!roomProjectId()}>
            <PanelAction tone="quiet" label={props.t("chat_shell.independent_chat")} onPress={startConversation} />
          </If>
          <If when={!agentChange() || agentChange()?.state === "failed"}>
            <PanelAction tone="quiet" label={draftTarget() && binding()
              ? props.t("chat_shell.confirm_agent", { id: String(currentAgent()) })
              : props.t("chat_shell.resume_editing")}
              onPress={() => { mention.dismiss(); draftTarget.set(null); agentChange.set(null); focusComposer(); }} />
          </If>
        </View>}</If>
        <If when={mention.match() && !agentChange() && !switchBlock()}>
          <If when={mention.failed()} else={
            <AgentSuggestions kind="direct" agents={mention.agents} query={() => mention.match()?.query ?? ""}
              focused={thinking.focused} t={props.t} dismiss={mention.dismiss} select={agent => void selectDirectAgent(agent.id)} />
          }>
            <PanelAction tone="quiet" label={props.t("chat_shell.reload_agents")} onPress={mention.retry} />
          </If>
        </If>
        <If when={showCommands()}>
          <ChatCommands sdk={sdk} draft={draft} load={commands} thinking={thinking.levels}
            t={props.t} modeIds={() => modeCatalog()?.ids ?? []}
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
        context: () => contextPanel(),
        catalog: () => <CatalogPanel applicationSession={() => visibleWorkspace() === "catalog" && workbench.available("catalog") ? applicationSession() : null}
          navigationRevision={workbench.revision} initialApplication={workbench.loaded()?.application} applicationLoaded={workbench.applicationLoaded} timeFeedback={instance => sourceFeedback("trade", instance)} feedback={returnSelection} reviewInstance={reviewInstance} splitAt={diff.splitAt} openResult={workbench.openResult} setTitle={workbench.editorTitle.set} interact={workbench.interact} t={props.t} sdk={sdk} session={sessionKey()!} id={workbench.resource()?.key.kind === "surface" ? workbench.resource()?.key.id : undefined}
          catalog={workbench.catalog()} project={workbench.scope()?.project}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("catalog")}
          modelOverride={selectedModelOverride} agentBinding={() => projectConversation() ? null : binding()}
          send={(request, recovery) => {
            if (request.session_key !== sessionKey() || visibleWorkspace() !== "catalog" || team() ||
              (roomProjectId() && request.project_id !== roomProjectId())) return Promise.resolve("refused");
            return recovery ? recoverCatalogSend(request)
              : sendMessageInternal(request.message, undefined, undefined, { catalogRequest: request });
          }} />,
        trade: () => <TradePanel t={props.t} sdk={sdk} key={sessionKey()!} recordId={workbench.resource()?.key.id} recordInstance={workbench.loaded()?.recordInstance}
          onSelectRecord={workbench.selectRecord} onRecord={workbench.recordLoaded}
          onDirectory={() => workbench.directory("trade")} readOnly={!sdk.workspaceViews().some(v => v.id === "trade" && v.permissions.includes("workbench.trade"))} />,
        document: () => <SheetPane paragraphFeedback={sourceFeedback("document", workbench.loaded()?.sheet?.instance())} interact={workbench.interact} kind="document" sdk={sdk} session={sessionKey()!} t={props.t} draft={workbench.loaded()?.sheet}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("document")} />,
        sheet: () => <SheetPane answerSheets={answerSheets} interact={workbench.interact} sdk={sdk} session={sessionKey()!} t={props.t} draft={workbench.loaded()?.sheet}
          open={key => workbench.openResource(key)} directory={() => workbench.directory("sheet")}
          beginFeedback={beginSheetFeedback} />,
        files: () => <ConversationFiles t={props.t} openOffice={(key, source) => source
          ? workbench.openResult({ ref: { type: "object", key, revision: source.revision }, instance: source.instance })
          : workbench.openResource(key)} sheets={workbench.available("sheet") ? () => workbench.directory("sheet") : undefined} sessionKey={sessionKey()!} projectId={activeProjectId()} sdk={sdk}
          files={conversationFiles} pin={trayAvailable() ? (id) => pinFile(sessionKey()!, id) : undefined} />,
        research: () => <ResearchPane sdk={sdk} sessionKey={sessionKey()!} t={props.t} run={researchRun}
          owner={() => sourceOwner("research", chatInstance()?.instance)} feedback={() => sourceFeedback("research", chatInstance()?.instance)}
          setTitle={workbench.editorTitle.set} selected={workbench.loaded()?.research ?? null} viewport={workbench.viewport()} interact={workbench.interact} capture={workbench.capture}
          historyOnly={researchHistory} openHistory={explicit => {
            researchHistory = explicit;
            workbench.directory("research");
          }} openStudy={item => {
            researchHistory = false;
            workbench.openResource({ kind: "research", session: item.session_key, id: item.study_id });
          }} />,
        tray: () => <WorkspaceTray sdk={sdk} t={props.t} capacity={attachments.capacity}
          attachmentTarget={() => attachments.picking() ? null : String(conversationEpoch)}
          attach={attachments.addEncoded} attached={workbench.close} />,
        design_draft: () => <CanvasLibrary returnDesign={returnDesign} t={props.t} sdk={sdk} designSession={sessionKey()!} designInstance={workbench.loaded()?.designInstance}
          requestedCanvas={workbench.resource()?.key.id}
          canSend={canSend} send={sendMessage} draft={() => designTitle} setDraft={value => { designTitle = value; }}
          setTitle={workbench.editorTitle.set} initial={workbench.loaded()?.canvas} viewport={workbench.viewport()} interact={workbench.interact} capture={workbench.capture}
          onSelect={id => id ? workbench.openResource({ kind: "design_draft", session: sessionKey()!, id }) : workbench.directory("design_draft")} />,
        canvas: () => <CanvasLibrary feedbackSession={sessionKey() ?? undefined} feedback={returnSelection} t={props.t} sdk={sdk} requestedCanvas={workbench.resource()?.key.id} canSend={canSend} send={sendMessage}
          draft={() => canvasTitle} setDraft={value => { canvasTitle = value; }}
          setTitle={workbench.editorTitle.set} initial={workbench.loaded()?.canvas} viewport={workbench.viewport()} interact={workbench.interact} capture={workbench.capture}
          onSelect={id => id ? workbench.openResource({ kind: "canvas", session: sessionKey() ?? "", id }) : workbench.directory("canvas")} />,
        browser: () => <BrowserWorkspace t={props.t} sdk={sdk} beginFeedback={designAvailable() ? () => beginDesignCapture("browser") : undefined}
          selectedTab={workbench.loaded()?.selectedTab ?? browserTab()}
          initialTabs={workbench.loaded()?.tabs}
          onSelectTab={id => { browserTab.set(id); workbench.rememberBrowser(id); }} onBinding={(available) => { if (!available) browserTab.set(null); }} />,
        activity: () =>
          <Scroll class="flex-1 min-h-0" scrollbar>
            <View class="gap-2 p-3">
              <If when={resolveEvidence(evidence())}>{row => <View class="gap-2">
                <Text>{`${row().display_name} · ${toolStatus(row().status)}`}</Text>
                <If when={row().has_diff}><Diff t={props.t} source={diff} callKey={() => row().key} /></If>
                <PanelAction label={props.t("transcript.panel.expand_title", { title: row().display_name })}
                  onPress={() => inspectTool.set({ key: row().key })} />
              </View>}</If>
              <Activity plan={visiblePlan} nodes={children} canOpen={canChangeConversation}
                fontFactor={props.fontFactor} expanded openChild={openChild} t={props.t} retryPlan={retryPlan} />
              <If when={recentTools().length > 0} else={
                <PanelEmpty text={props.t("chat.panel.no_recent_tool_calls")} />
              }>
                <Text class="text-sm font-semibold text-foreground">{props.t("chat.panel.recent_tool_calls")}</Text>
                <Each of={recentTools()} key={(row) => row.key}>
                  {(row) => <PanelAction onPress={() => inspectTool.set({ key: row().key })}
                    label={`${row().display_name} · ${toolStatus(row().status)}`} />}
                </Each>
              </If>
            </View>
          </Scroll>,
        approvals: () => <Scroll class="flex-1 min-h-0" scrollbar>
          <View class="gap-2 p-3"><ExecutionApprovalList t={props.t} state={approvals} showEmpty /></View>
        </Scroll>,
        design: () => <DesignPreview sdk={sdk} sessionKey={sessionKey()!} t={props.t} beginCapture={beginDesignCapture} />,
      }} />
    </View>
  );
}
