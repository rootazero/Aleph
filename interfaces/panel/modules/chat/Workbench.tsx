import { type Translator, messageSignal } from "../../i18n";
import { catalogMemory, readCatalog, type CatalogRead } from "./CatalogView";
import { covers, isRevision } from "./workspaceReads";
import { createDraft, type Draft, type SheetMemory } from "./workbenchDraft";
import { batch, cleanup, effect, ErrorBoundary, signal, untracked, Text, View, type JSX, type ViewRef } from "nsh";
import { WorkbenchModel } from "aleph/panel";
import { PanelAction, PanelStatus, PanelTabs, type BandWorkspace } from "../../ui";
import { WorkspacePane } from "../../shell/WorkspacePane";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import type { ViewId, WorkspaceViewSpec } from "../../shell/view";
import { listResearch, type ResearchIdentity } from "./research";
import type { BrowserWorkspaceTab } from "./BrowserWorkspace";

export const labels = {
  files: [(t: Translator) => t("workbench.panel.files"), (t: Translator) => t("workbench.panel.conversation_files"), (t: Translator) => t("workbench.panel.close_conversation_files")],
  canvas: [(t: Translator) => t("workbench.panel.canvas"), (t: Translator) => t("workbench.panel.canvas_library"), (t: Translator) => t("workbench.panel.close_canvas_library")],
  research: [(t: Translator) => t("workbench.panel.research"), (t: Translator) => t("workbench.panel.research"), (t: Translator) => t("workbench.panel.close_research")],
  browser: [(t: Translator) => t("workbench.panel.browser"), (t: Translator) => t("workbench.panel.browser_workspace"), (t: Translator) => t("workbench.panel.back_to_chat")],
  design: [(t: Translator) => t("workbench.panel.design_preview"), (t: Translator) => t("workbench.panel.prototype_preview"), (t: Translator) => t("workbench.panel.close_preview")],
  tray: [(t: Translator) => t("workbench.panel.tray"), (t: Translator) => t("workbench.panel.file_tray")],
  activity: [(t: Translator) => t("workbench.panel.activity"), (t: Translator) => t("workbench.panel.conversation_activity")],
  approvals: [(t: Translator) => t("workbench.panel.approvals"), (t: Translator) => t("workbench.panel.execution_approvals")],
  design_draft: [(t: Translator) => t("workbench.panel.design_drafts"), (t: Translator) => t("workbench.panel.design_drafts"), (t: Translator) => t("workbench.panel.close_design_draft")],
  sheet: [(t: Translator) => t("workbench.panel.sheets"), (t: Translator) => t("workbench.panel.sheets"), (t: Translator) => t("workbench.panel.close_sheet")],
  document: [(t: Translator) => t("workbench.panel.documents"), (t: Translator) => t("workbench.panel.documents"), (t: Translator) => t("workbench.panel.close_document")],
  trade: [(t: Translator) => t("workbench.panel.simulated_trading"), (t: Translator) => t("workbench.panel.simulated_trading"), (t: Translator) => t("workbench.panel.close_simulation")],
  catalog: [(t: Translator) => t("workbench.panel.forms"), (t: Translator) => t("workbench.panel.forms_and_dashboards"), (t: Translator) => t("workbench.panel.close_forms")],
} satisfies Record<ViewId, ((t: Translator) => string)[]>;

export function visibleViewer(id: ViewId | null, views: readonly WorkspaceViewSpec[], visible: boolean) {
  return visible && views.some(row => row.id === id && row.status === "enabled") ? id : null;
}

export function restoreOpener(visible: boolean, focus: (() => void) | undefined, composer: () => void) {
  if (visible && focus) focus();
  else composer();
}

export type ResourceKey = { session: string; kind: "canvas" | "research" | "webpage" | "sheet" | "design_draft" | "document" | "surface"; id: string };
export type Resource = { key: ResourceKey; view: ViewId; revision: number | string };
export type Viewport = { scroll: number; zoom: number; draft?: string; selection?: string; base_revision?: number | string };
type Result = { effect: "show"; resource: Resource; viewport: Viewport | null }
  | { effect: "show_directory"; view: ViewId }
  | { effect: "hint"; resource: Resource } | { effect: "keep"; request?: number }
  | { effect: "close" } | { effect: "explain"; reason: string };
type Scope = { endpoint: string; subject: string; connection: string; project: string; project_generation: number;
  session: string; run: string | null; generation: number };
type ViewData = { catalog?: CatalogRead; designInstance?: string; sheet?: Draft; canvas?: unknown; research?: ResearchIdentity; tabs?: BrowserWorkspaceTab[]; selectedTab?: string };
type Read = ViewData & { revision: number | string };
// Context is a local tab of the Files directory, never a Core view ID.
type WorkspaceTab = ViewId | "context";
type Context = {
  sdk: PanelSdk;
  fullTranscript(): boolean;
  session(): string | null;
  project(): string | null;
  ready(): boolean;
  run(): string | null;
  fullscreen(): boolean;
  team(): boolean;
  hidden(): boolean;
  compact(): boolean;
  editing(): boolean;
  composing(): boolean;
  dirty(): boolean;
  t: Translator;
  focusComposer(): void;
  openerVisible(view: ViewId): boolean;
  onShow(): void;
  onReset(): void;
};

async function read(sdk: PanelSdk, key: ResourceKey, project: string, run?: string, passive = false): Promise<Read | null> {
  switch (key.kind) {
    case "surface": {
      const catalog = await readCatalog(sdk, { ...key, kind: "surface" });
      return { catalog, revision: catalog.document.revision };
    }
    case "document":
    case "sheet": {
      const sheet = createDraft(sdk, { ...key, kind: key.kind }, project);
      await sheet.recover(false, passive);
      const doc = sheet.document();
      if (!doc && sheet.status() === "unknown") throw new Error("Cannot read sheet");
      return doc ? { revision: doc.revision, sheet } : null;
    }
    case "design_draft":
    case "canvas": {
      let designInstance: string | undefined;
      if (key.kind === "design_draft") {
        const directory = await sdk.invoke("workbench.list", { session: key.session, presentation: key.kind }) as { keys: ResourceKey[]; session_instance: string };
        if (!directory.session_instance) return null;
        designInstance = directory.session_instance;
        if (!directory.keys.some(item => item.session === key.session && item.kind === key.kind && item.id === key.id)) return null;
      }
      const reply = await sdk.invoke("canvas.get", { canvas_id: key.id }) as { canvas?: { id: string; revision: number } };
      return reply?.canvas?.id === key.id ? { revision: reply.canvas.revision, canvas: reply, designInstance } : null;
    }
    case "research": {
      const research = (await listResearch(sdk, key.session)).find(item => item.study_id === key.id && (!run || item.run_id === run));
      return research ? { revision: research.revision, research } : null;
    }
    case "webpage": {
      const reply = await sdk.invokeOnConnection("browser.workspace", { action: "list" }) as { type: string; tabs?: BrowserWorkspaceTab[] };
      const tab = reply?.type === "tabs" && reply.tabs?.find(row => row.id === key.id);
      return tab ? { revision: tab.generation, tabs: reply.tabs } : null;
    }
  }
}

export function createWorkbench(ctx: Context) {
  const { sdk } = ctx;
  const model = new WorkbenchModel();
  const current = signal<ViewId | null>(null);
  const focusOnOpen = signal(true);
  const contextSelected = signal(false);
  const instance = signal(0);
  const proposals = signal<readonly Resource[]>([]);
  const hint = () => proposals().at(-1);
  const pinned = signal(false);
  let continuity: SheetMemory | undefined;
  let restoring: SheetMemory["workspace"];
  const error = messageSignal(ctx.t);
  const retry = signal<(() => void) | null>(null);
  const loaded = signal<ViewData | null>(null);
  const resource = signal<Resource | null>(null);
  const openers = new Map<ViewId, ViewRef>();
  let opener: ViewId | null = null;
  let toggleButton: ViewRef | undefined;
  let last: ViewId | null = null;
  let scope: Scope | null = null;
  const activation = signal<Scope | null>(null);
  let generation = 0;
  let revision = 0;
  let frame = 0;
  let viewport: Viewport | null = null;
  let capture: (() => Viewport) | undefined;
  let design: SheetMemory["design"];
  function dispatch(event: object) {
    const result = model.dispatch(event) as Result & { pinned: boolean; proposals: Resource[] };
    pinned.set(result.pinned);
    proposals.set(result.proposals);
    return result;
  }
  let interaction = 0;
  function interact() {
    ++interaction;
    if (scope) dispatch({ type: "interact", scope });
  }
  function pin(value: boolean) {
    if (!scope) return;
    dispatch({ type: "pin", scope, value });
    if (continuity?.workspace) continuity.workspace.pinned = pinned();
  }
  function follow() {
    if (!scope) return;
    dispatch({ type: "follow", scope });
    if (continuity?.workspace) continuity.workspace.pinned = pinned();
  }
  const views = () => sdk.workspaceViews().filter(row => row.status === "enabled" &&
    (row.availability !== "session" || row.id === "canvas" || ctx.ready()) &&
    (row.id !== "design" || ctx.ready()));
  const available = (view: ViewId) => visibleViewer(view, views(), true) !== null;
  const contextAvailable = () => ctx.fullTranscript() && available("files");
  const selectedTab = (view: ViewId): WorkspaceTab =>
    view === "files" && contextSelected() && ctx.fullTranscript() ? "context" : view;
  // A background editor with a failed capture stays mounted behind the hidden pane.
  const mountedView = () => {
    const view = current();
    return view && selectedTab(view);
  };
  const visible = () => {
    const view = visibleViewer(current(), views(), !ctx.hidden() && !ctx.fullscreen() && !ctx.team() && sdk.chatForeground());
    return view && selectedTab(view);
  };
  type ResumeLeave = (discard: boolean) => void;
  type Leave = { resume: ResumeLeave; cancel?: () => void };
  const pendingLeave = signal<Leave | null>(null);
  function replaceLeave(next: Leave | null) {
    pendingLeave()?.cancel?.();
    pendingLeave.set(next);
  }
  function save(resume?: ResumeLeave, discard = false, cancel?: () => void): boolean {
    const item = resource();
    if (!scope || !item || !capture) return true;
    try {
      const next = discard ? { scroll: 0, zoom: 1 } : capture();
      if (next && dispatch({ type: "save", scope, key: item.key, revision: item.revision, viewport: next }).effect === "keep") {
        viewport = next;
        if (design) design.viewport = next;
        return true;
      }
    } catch {
      // A failed capture must leave the mounted editor available for retry.
    }
    if (resume) {
      interact();
      replaceLeave({ resume, cancel });
    }
    return false;
  }
  function finishLeave(choice: "save" | "discard" | "cancel") {
    const action = pendingLeave();
    pendingLeave.set(null);
    if (choice === "cancel") action?.cancel?.();
    else action?.resume(choice === "discard");
  }
  let newSession: { topic: string; key?: string } | undefined;
  async function beforeNew(topic: string, create: () => Promise<string | undefined>) {
    // A cancelled second leave keeps the already-created destination for the same command.
    const intent = newSession?.topic === topic ? newSession : (newSession = { topic });
    const active = () => sdk.active() && newSession === intent;
    const confirm = () => new Promise<(() => boolean) | null>(resolve => {
      const cancel = () => resolve(null);
      const attempt = (discard: boolean) => {
        if (!active()) return cancel();
        if (!save(attempt, discard, cancel)) return;
        const editor = revision, savedAt = interaction;
        resolve(() => active() && revision === editor && interaction === savedAt);
      };
      attempt(false);
    });
    let current = await confirm();
    if (!current?.()) return null;
    if (!intent.key) {
      const key = await create();
      if (!key || !active()) return null;
      intent.key = key;
      if (!current()) current = await confirm();
    }
    return current?.() ? { key: intent.key, current } : null;
  }
  function clear() {
    ++revision;
    cancelAnimationFrame(frame);
    replaceLeave(null);
    current.set(null);
    retry.set(null);
    error.set("");
    loaded.set(null);
    resource.set(null);
    viewport = null;
    design = undefined;
    capture = undefined;
  }
  function forget() {
    if (continuity) continuity.workspace = undefined;
    restoring = undefined;
  }
  function closeUnavailable() {
    newSession = undefined;
    const wasOpen = current() !== null;
    clear();
    contextSelected.set(false);
    if (wasOpen && sdk.active() && sdk.chatForeground() && !ctx.hidden() && !ctx.team() && !ctx.fullscreen()) ctx.focusComposer();
  }
  function release(dismiss = false) {
    if (scope) dispatch({ type: dismiss ? "dismiss" : "directory", scope });
    clear();
  }
  function hide(after?: () => void, discard = false) {
    if (!save(next => hide(after, next), discard)) return;
    release();
    after?.();
  }
  function reset(after?: () => void, discard = false) {
    if (!save(next => reset(after, next), discard)) return;
    clearContext();
    after?.();
  }
  function clearContext() {
    newSession = undefined;
    release();
    contextSelected.set(false);
    remembered.clear();
    last = opener = null;
    ctx.onReset();
  }
  function close(discard = false) {
    if (!save(close, discard)) return;
    if (continuity?.workspace) continuity.workspace.open = false;
    restoring = undefined;
    const origin = opener;
    release(true);
    const version = revision;
    frame = requestAnimationFrame(() => {
      if (!sdk.active() || !sdk.chatForeground() || version !== revision || ctx.fullscreen() || ctx.team() || ctx.hidden()) return;
      const button = origin ? openers.get(origin) : toggleButton;
      restoreOpener(!origin || (available(origin) && ctx.openerVisible(origin)), button && (() => button.focus()), ctx.focusComposer);
    });
  }
  function show(view: ViewId, context = false) {
    ++revision;
    if (opener !== view || context) opener = null;
    contextSelected.set(context);
    last = view;
    instance.set(revision);
    current.set(view);
    retry.set(null);
    error.set("");
    ctx.onShow();
  }
  const remembered = new Map<ViewId, ResourceKey>();
  function directory(tab: WorkspaceTab, browser?: { tabs: BrowserWorkspaceTab[]; selectedTab: string }, discard = false) {
    const view = tab === "context" ? "files" : tab;
    if (!scope || !available(view) || (tab === "context" && !ctx.fullTranscript())) return;
    if (!save(next => directory(tab, browser, next), discard)) return;
    const result = dispatch({ type: "directory", scope, view });
    if (result.effect !== "show_directory") return;
    forget();
    batch(() => {
      clear();
      remembered.delete(result.view);
      if (browser) loaded.set(browser);
      focusOnOpen.set(true);
      show(result.view, tab === "context" && result.view === "files");
    });
    return true;
  }
  function invalidateOffers() {
    if (scope) dispatch({ type: "invalidate_offers", scope });
  }
  type Opening = { scope: Scope; minimum?: string; changed?: boolean; unversioned?: boolean };
  const opening = new Map<string, Opening>();
  const openingId = (key: ResourceKey) => JSON.stringify([key.kind, key.id]);
  async function resolve(key: ResourceKey, preferred?: ViewId, run?: string, listed?: Read,
    restore?: SheetMemory["workspace"], seq?: number, discard = false, minimum?: string) {
    const origin = scope;
    if (!origin || !sdk.active() || origin.session !== key.session || (run !== undefined && run !== origin.run)) return;
    const view = key.kind === "webpage" ? "browser" : key.kind === "surface" ? "catalog" : key.kind;
    if (!available(view)) return;
    const manual = run === undefined && !restore;
    const resume: ResumeLeave = next => void resolve(key, preferred, run, listed, restore, seq, next, minimum);
    if (manual && !save(resume, discard)) return;
    const leavingAt = interaction;
    const begin = dispatch(run === undefined ? { type: "open", scope: origin, key, preferred } : { type: "offer", scope: origin, key, seq });
    if (begin.effect !== "keep" || !begin.request) return;
    if (manual) {
      replaceLeave(null);
      restoring = undefined;
    }
    const slot: Opening = { scope: origin, minimum };
    const id = openingId(key);
    if (key.kind === "surface" || key.kind === "sheet" || key.kind === "document") opening.set(id, slot);
    let data: Read | null = null;
    let status = "denied";
    try {
      data = listed ?? await read(sdk, key, origin.project, run, !!restore || run !== undefined);
      // Coalesce notifications into the existing owner. Never mount the stale first read.
      while (slot.changed && data?.sheet && data.sheet.current() && scope === origin && opening.get(id) === slot) {
        const expected = slot.minimum;
        if (!slot.unversioned && covers(data.sheet.document()?.revision, expected)) break;
        slot.changed = slot.unversioned = false;
        const actual = await data.sheet.recover(false, true);
        if (data.sheet.status() === "denied") { data = null; break; }
        // A failed refresh may leave a readable but obsolete document in the draft.
        if (!actual || (expected && !covers(actual, expected))) throw new Error("Sheet revision not confirmed");
        data = { sheet: data.sheet, revision: actual };
      }
      if (slot.minimum && data?.sheet && !covers(data.sheet.document()?.revision, slot.minimum)) throw new Error("Sheet revision not confirmed");
      if (data && (typeof data.revision === "string" ? key.kind === "research" || key.kind === "sheet" || key.kind === "document" || key.kind === "surface" : Number.isSafeInteger(data.revision) && data.revision >= 0)) status = "granted";
    } catch (cause) {
      status = cause instanceof RpcError && [-32008, -32009].includes(cause.code) ? "denied" : "failed";
    }
    if (opening.get(id) === slot) opening.delete(id);
    if (!sdk.active() || scope !== origin || !available(view)) return;
    if (restore && restoring !== restore) return;
    const identity = data?.catalog?.session_instance ?? data?.sheet?.instance() ?? data?.designInstance;
    if (restore && status === "granted" && identity !== restore.instance) status = "denied";
    // Discard belongs to this navigation only. A later edit must pass capture again.
    const saved = (discard && leavingAt === interaction) || save();
    // Settle only the matching request, without switching away from an unsaved editor.
    const blocked = manual && status === "granted" && !saved;
    const cache = key.kind === "design_draft" ? sdk.sheetMemory?.(key.session, JSON.stringify([origin.project, key.kind, key.id])) : null;
    if (key.kind === "surface" && status === "denied") {
      const memory = catalogMemory(sdk, key.session, origin.project, key.id);
      if (memory) memory.catalog = undefined;
    }
    const writable = views().some(row => row.id === "design_draft" && row.permissions?.includes("workbench.create"));
    if (cache && (status === "denied" || !writable || (data && cache.instance !== data.designInstance))) {
      if (cache.design === design) design = undefined;
      cache.design = {};
    }
    const result = dispatch({ type: "resolve", scope: origin, key, request: begin.request,
      result: blocked ? { status: "failed" } : status === "granted" ? { status, revision: data?.revision } : { status },
      activity: { compact: ctx.compact(), instance: identity ?? JSON.stringify([origin.connection, origin.project_generation]),
        editing: ctx.editing(), composing: ctx.composing(), dirty: !saved || !!pendingLeave() || ctx.dirty() || (!!loaded()?.sheet && loaded()?.sheet?.status() !== "saved"), opening: false,
        fullscreen: ctx.fullscreen(), team: ctx.team(), background: ctx.hidden() || !sdk.chatForeground() } });
    if (blocked && result.effect === "explain") {
      interact();
      replaceLeave({ resume });
      return;
    }
    if (restore) restoring = undefined;
    if (result.effect === "close" || result.effect === "explain") {
      if (result.effect === "close") closeUnavailable();
      if (status === "denied") {
        if (remembered.get(view)?.id === key.id) remembered.delete(view);
        if (continuity?.workspace?.view === view && continuity.workspace.key.id === key.id) forget();
      }
      if (!run) {
        error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined });
        retry.set(status === "failed" ? () => {
          if (scope !== origin) return;
          if (restore) restoring = restore;
          void resolve(key, preferred, undefined, undefined, restore, undefined, false, slot.minimum);
        } : null);
      }
    }
    if (result.effect !== "show" || !data) return;
    const sheet = data.sheet;
    sheet?.onInvalidated(() => {
      if (!scope || loaded()?.sheet !== sheet) return;
      if (dispatch({ type: "revoke_resource", scope, key }).effect !== "close") return;
      remembered.delete(view);
      forget();
      closeUnavailable();
      error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined });
    });
    if (restore?.pinned) pin(true);
    if (continuity) continuity.workspace = identity ? { key, view: result.resource.view, instance: identity, pinned: pinned(), open: true } : undefined;
    if (run !== undefined && resource()?.key.kind === key.kind && resource()?.key.id === key.id) {
      resource.set(result.resource);
      return true;
    }
    batch(() => {
      capture = undefined;
      design = writable && cache ? (cache.design ??= {}) : undefined;
      if (cache) { cache.view = "design_draft"; cache.instance = data.designInstance; }
      viewport = cache ? design?.viewport ?? null : result.viewport;
      remembered.set(result.resource.view, result.resource.key);
      loaded.set(data);
      resource.set(result.resource);
      focusOnOpen.set(run === undefined && !restore);
      show(result.resource.view);
    });
    return true;
  }
  function rememberBrowser(id: string | null) {
    if (!scope?.session || current() !== "browser") return;
    if (id) remembered.set("browser", { kind: "webpage", session: scope.session, id });
    else remembered.delete("browser");
  }
  function openBrowser(origin: Scope | null, id: string, tabs: BrowserWorkspaceTab[]) {
    if (!origin || origin !== scope) return;
    const tab = tabs.find(row => row.id === id);
    if (!tab || !Number.isSafeInteger(tab.generation) || tab.generation < 0) return;
    if (!origin.session) return directory("browser", { tabs, selectedTab: id });
    return resolve({ session: origin.session, kind: "webpage", id }, "browser", undefined, { revision: tab.generation, tabs, selectedTab: id });
  }
  function openResource(key: ResourceKey, preferred?: ViewId): void { void resolve(key, preferred); }
  function offerResource(key: ResourceKey, runId: string, seq?: number): void { void resolve(key, undefined, runId, undefined, undefined, seq); }
  function select(view: WorkspaceTab) {
    if (view === "context") return directory(view);
    const key = remembered.get(view);
    if (key) openResource(key, view);
    else directory(view);
  }
  function toggle() {
    if (current()) return close();
    opener = null;
    const id = last && available(last) ? last : views()[0]?.id;
    if (id) select(selectedTab(id));
  }
  function activate() {
    let prior = "";
    let suspended: ViewId | null = null;
    effect(() => {
      const state = sdk.connection();
      const workspace = views();
      const room = workspace[0]?.room;
      const session = ctx.session() ?? "";
      const next = { endpoint: state.endpoint, subject: state.subject ?? "", connection: `${room ? "room" : "global"}:${sdk.generation}`,
        project: room?.projectId ?? ctx.project() ?? "", project_generation: sdk.workspaceGeneration(), session,
        run: session ? ctx.run() : null };
      const foreground = sdk.chatForeground() && !ctx.hidden() && !ctx.fullscreen() && !ctx.team();
      const connected = state.state === "connected" && !!next.subject && !!next.endpoint;
      const ready = ctx.ready();
      const signature = JSON.stringify([next, workspace, foreground, connected, ready]);
      if (signature === prior) return;
      prior = signature;
      untracked(() => {
        const saved = save();
        if (!connected || !workspace.length || (room && room.sessionKey !== session)) {
          if (scope) dispatch({ type: connected ? "revoke" : "invalidate", scope });
          if (connected) forget();
          continuity = undefined;
          restoring = undefined;
          closeUnavailable();
          remembered.clear();
          suspended = null;
          if (connected) { scope = null; ctx.onReset(); }
          activation.set(null);
          return;
        }
        if (scope && (scope.session !== session || scope.project !== next.project || scope.project_generation !== next.project_generation ||
            scope.connection !== next.connection || scope.subject !== next.subject || scope.endpoint !== next.endpoint)) {
          continuity = undefined;
          restoring = undefined;
          clearContext();
          suspended = null;
        }
        scope = { ...next, generation: ++generation };
        const change = dispatch({ type: session ? "switch" : "switch_library", scope, workspace });
        activation.set(scope);
        retry.set(null);
        for (const view of remembered.keys()) if (!available(view)) remembered.delete(view);
        if (change.effect === "close" || (current() && !available(current()!))) closeUnavailable();
        if (ready && session && foreground && !continuity) {
          continuity = sdk.sheetMemory?.(session, JSON.stringify(["workspace", next.endpoint, next.subject, next.project])) ?? undefined;
          const recent = continuity?.workspace;
          if (recent && available(recent.view)) {
            remembered.set(recent.view, recent.key);
            last = recent.view;
            if (recent.open && !current() && !suspended) restoring = recent;
          } else if (recent) forget();
        }
        if (foreground && restoring) {
          void resolve(restoring.key, restoring.view, undefined, undefined, restoring);
        } else if (!foreground && current() && saved) { suspended = current(); release(); }
        else if (foreground && suspended) { const id = suspended; suspended = null; select(selectedTab(id)); }
      });
    });
    cleanup(() => { newSession = undefined; replaceLeave(null); save(); cancelAnimationFrame(frame); scope = null; model.dispose(); });
  }
  function handleChange(key: ResourceKey, run: string, revision?: string) {
    const slot = opening.get(openingId(key));
    if (slot && slot.scope === scope && slot.scope.session === key.session) {
      if (key.kind !== "surface") {
        // Keep the highest known revision even if the in-flight read fails before draining changes.
        slot.changed = true;
        if (!isRevision(revision)) slot.unversioned = true;
        else if (!covers(slot.minimum, revision)) slot.minimum = revision;
      }
      return;
    }
    const active = resource()?.key;
    if (active?.session === key.session && active.kind === key.kind && active.id === key.id) return;
    offerResource(key, run);
  }
  function catalog() {
    const data = loaded()?.catalog, active = resource();
    return data && active?.key.kind === "surface" && active.revision === data.document.revision &&
      active.key.session === data.document.key.session && active.key.id === data.document.key.id ? data : undefined;
  }
  return { focusOnOpen, catalog, handleChange, activate, instance, rememberBrowser, openBrowser, openResource, offerResource, invalidateOffers, visible, available, views, select, directory, toggle, close: () => close(), reset, hide,
    clearContext, saveBeforeSwitch: save, beforeNew, mountedView,
    pendingLeave, finishLeave, interact, pin, follow, pinned, proposals, hint, error, retry, loaded, resource, viewport: () => viewport, capture: (fn: () => Viewport) => { capture = fn; },
    contextAvailable, open: () => current() !== null, revision: () => revision, scope: activation,
    from: (view: ViewId) => { opener = view; select(view); },
    remember: (view: ViewId) => (node: ViewRef) => { openers.set(view, node); },
    button: (node: ViewRef) => { toggleButton = node; } };
}

type WorkbenchProps = {
  sdk: PanelSdk;
  controller: ReturnType<typeof createWorkbench>;
  hidden: boolean;
  t: Translator;
  preferredWidth: number | null;
  onCommitWidth(width: number | null): void;
  /** Lets the pane reach the window top edge and follow the native window buttons. */
  windowTop?: boolean;
  /** Workspace band state (unread badge, toggle button) claimed by the pane itself. */
  band: Omit<BandWorkspace, "open" | "edge"> | null;
  main: JSX.Element;
  render: Record<WorkspaceTab, () => JSX.Element>;
};

export function Workbench(props: WorkbenchProps): JSX.Element {
  const controller = props.controller;
  const text = (offset: number) => {
    const id = controller.visible();
    if (id === "context" && offset === 2) return props.t("chat.panel.context");
    return (id && id !== "context" && labels[id][offset / 2]?.(props.t)) || (props.t("workbench.panel.close_workspace"));
  };
  const tabs = () => [
    ...controller.views().map(({ id }) => ({ key: id, label: labels[id][0](props.t) })),
    ...(controller.contextAvailable() ? [{ key: "context" as const, label: props.t("chat.panel.context") }] : []),
  ];
  const mounted = () => {
    const view = controller.mountedView();
    return view ? [{ view, instance: controller.instance() }] : [];
  };
  const notices = () => <View class="shrink-0">
    <If when={controller.pendingLeave()}>
      <Text>{props.t("workbench.panel.save_failed")}</Text>
      <View class="flex-row gap-2">
        <PanelAction class="flex-1" label={props.t("workbench.panel.save")} onPress={() => controller.finishLeave("save")} />
        <PanelAction class="flex-1" label={props.t("chat.panel.sheet_editor_discard")} onPress={() => controller.finishLeave("discard")} />
        <PanelAction class="flex-1" label={props.t("common.cancel")} onPress={() => controller.finishLeave("cancel")} />
      </View>
    </If>
    <If when={controller.error()}>{(message) => <PanelStatus message={message()} />}</If>
    <If when={controller.retry()}>{again => <PanelAction label={props.t("workbench.panel.retry")}
      onPress={() => again()()} />}</If>
    <If when={controller.resource()}>
      <View class="flex-row gap-2">
        <PanelAction class="flex-1" label={controller.pinned() ? props.t("workbench.panel.unpin") : props.t("workbench.panel.pin")} onPress={() => controller.pin(!controller.pinned())} />
        <PanelAction class="flex-1" label={props.t("workbench.panel.follow")} onPress={controller.follow} />
      </View>
    </If>
    <If when={controller.hint()}>{(offer) => <PanelAction
      label={props.t("workbench.panel.open_view_id", { view: String(labels[offer().view][0](props.t)), id: String(offer().key.id) }) +
        (controller.proposals().length > 1 ? ` +${controller.proposals().length - 1}` : "")}
      onPress={() => controller.openResource(offer().key, offer().view)} />}</If>
  </View>;
  return <View class={props.hidden ? "hidden" : "flex-1 min-w-0"}>
    <WorkspacePane focusOnOpen={controller.focusOnOpen()} open={controller.visible() !== null} hidden={props.hidden}
      windowTop={props.windowTop} band={props.band}
      preferredWidth={props.preferredWidth} onCommitWidth={props.onCommitWidth}
      title={text(2)} closeLabel={text(4)} t={props.t} close={controller.close}
      closeText={controller.visible() === "design" || controller.visible() === "browser" ? text(4) : undefined}
      main={<View class="flex-1 min-h-0 min-w-0">
        {props.main}
        <If when={controller.visible() === null}>{notices()}</If>
      </View>}>
      <If when={controller.visible() !== null}>
        {notices()}
        <View class="shrink-0 border-b border-border px-2">
          <PanelTabs label={props.t("workbench.panel.workspace_views")} items={tabs()}
            selected={controller.visible() ?? "canvas"} select={controller.select} />
        </View>
      </If>
      <Each of={mounted()} key={item => `${item.view}:${item.instance}`}>{(item) => <ErrorBoundary fallback={() =>
        <PanelAction label={props.t("workbench.panel.retry")} onPress={() => {
          if (!props.sdk.active()) return;
          controller.select(item().view);
        }} />}>{props.render[item().view]()}</ErrorBoundary>}</Each>
    </WorkspacePane>
  </View>;
}
