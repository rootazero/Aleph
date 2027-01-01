import { type Translator, messageSignal } from "../../i18n";
import { validApplicationRevision, validApplicationInstance, type ApplicationSelection } from "./ApplicationView";
import { applicationGrant, readApplication, type ApplicationSession, type ApplicationRead, catalogMemory, readCatalog, type CatalogRead, type CompositionOrigin } from "./CatalogView";
import { referenceState, sameResource, type ResultLink } from "./workspaceReferences";
import { covers, isRevision } from "./workspaceReads";
import { createDraft, type Draft, type SheetMemory } from "./workbenchDraft";
import { batch, cleanup, effect, ErrorBoundary, signal, untracked, Text, View, type JSX, type ViewRef } from "nsh";
import { WorkbenchModel } from "aleph/panel";
import { PanelAction, PanelStatus, type BandWorkspace } from "../../ui";
import { WorkspacePicker, type PickerItem, type WorkspaceTab } from "./WorkspacePicker";
import { WorkspacePane } from "../../shell/WorkspacePane";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import type { ViewId, WorkspaceViewSpec } from "../../shell/view";
import { listResearch, type ResearchIdentity } from "./research";
import type { BrowserWorkspaceTab } from "./BrowserWorkspace";

export type { WorkspaceTab } from "./WorkspacePicker";

export const labels = {
  files: [(t: Translator) => t("workbench.panel.files"), (t: Translator) => t("workbench.panel.conversation_files")],
  canvas: [(t: Translator) => t("workbench.panel.canvas"), (t: Translator) => t("workbench.panel.canvas_library")],
  research: [(t: Translator) => t("workbench.panel.research"), (t: Translator) => t("workbench.panel.research")],
  browser: [(t: Translator) => t("workbench.panel.browser"), (t: Translator) => t("workbench.panel.browser_workspace")],
  design: [(t: Translator) => t("workbench.panel.design_preview"), (t: Translator) => t("workbench.panel.prototype_preview")],
  tray: [(t: Translator) => t("workbench.panel.tray"), (t: Translator) => t("workbench.panel.file_tray")],
  activity: [(t: Translator) => t("workbench.panel.activity"), (t: Translator) => t("workbench.panel.conversation_activity")],
  approvals: [(t: Translator) => t("workbench.panel.approvals"), (t: Translator) => t("workbench.panel.execution_approvals")],
  design_draft: [(t: Translator) => t("workbench.panel.design_drafts"), (t: Translator) => t("workbench.panel.design_drafts")],
  sheet: [(t: Translator) => t("workbench.panel.sheets"), (t: Translator) => t("workbench.panel.sheets")],
  document: [(t: Translator) => t("workbench.panel.documents"), (t: Translator) => t("workbench.panel.documents")],
  trade: [(t: Translator) => t("workbench.panel.simulated_trading"), (t: Translator) => t("workbench.panel.simulated_trading")],
  catalog: [(t: Translator) => t("workbench.panel.forms"), (t: Translator) => t("workbench.panel.forms_and_dashboards")],
} satisfies Record<ViewId, ((t: Translator) => string)[]>;

export function visibleViewer(id: ViewId | null, views: readonly WorkspaceViewSpec[], visible: boolean) {
  return visible && views.some(row => row.id === id && row.status === "enabled") ? id : null;
}

export function restoreOpener(visible: boolean, focus: (() => void) | undefined, composer: () => void) {
  if (visible && focus) focus();
  else composer();
}

export type ResourceKey = { session: string; kind: "canvas" | "research" | "webpage" | "sheet" | "design_draft" | "document" | "surface" | "simulation" | "application"; id: string };
export type Resource = { instance?: string; key: ResourceKey; view: ViewId; revision: number | string };
export type Viewport = { scroll: number; zoom: number; draft?: string; selection?: string; base_revision?: number | string };
type Result = { effect: "show"; resource: Resource; viewport: Viewport | null }
  | { effect: "show_directory"; view: ViewId }
  | { effect: "hint"; resource: Resource } | { effect: "keep"; request?: number }
  | { effect: "retain_instance"; instance: string }
  | { effect: "close" } | { effect: "explain"; reason: string };
type Scope = { endpoint: string; subject: string; connection: string; project: string; project_generation: number;
  session: string; run: string | null; generation: number };
function sameWorkspace(a: Scope, b: Omit<Scope, "generation">) {
  return a.session === b.session && a.project === b.project && a.project_generation === b.project_generation &&
    a.connection === b.connection && a.subject === b.subject && a.endpoint === b.endpoint;
}
type NavigationLink = ResultLink & { composition?: CompositionOrigin; unavailable?(): void };
type ViewData = { application?: ApplicationRead; composition?: ResultLink; recordInstance?: string; originalRevision?: string; catalog?: CatalogRead; designInstance?: string; sheet?: Draft; canvas?: unknown; research?: ResearchIdentity; tabs?: BrowserWorkspaceTab[]; selectedTab?: string };
type Read = ViewData & { revision: number | string };
type Context = {
  sdk: PanelSdk;
  fullTranscript(): boolean;
  session(): string | null;
  project(): string | null;
  ready(): boolean;
  applicationSession?(): ApplicationSession | null;
  reviewInstance?(): string | undefined;
  onRetainInstance?(instance: string): void;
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
    case "application": return null;
    case "simulation": {
      const directory = await sdk.invokeOnConnection("workbench.list", { session: key.session, presentation: "editor" }) as { keys: ResourceKey[]; session_instance: string };
      if (!directory.session_instance || !directory.keys.some(item => sameResource(item, key))) return null;
      const result = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor" }) as {
        session_instance: string; document: { key: ResourceKey; revision: string } };
      if (result.session_instance !== directory.session_instance || !sameResource(result.document?.key, key) || !isRevision(result.document.revision)) return null;
      return { recordInstance: result.session_instance, revision: result.document.revision };
    }
    case "surface": {
      const catalog = await readCatalog(sdk, { ...key, kind: "surface" }, project);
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
  const editorTitle = signal<(() => string | undefined) | null>(null);
  const focusOnOpen = signal(true);
  const pickerScope = signal<Scope | null>(null);
  const inForeground = () => sdk.chatForeground() && !ctx.hidden() && !ctx.fullscreen() && !ctx.team();
  const picking = () => pickerScope() !== null && inForeground();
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
  let pinRevision = 0;
  function navigation(begin = false) {
    // A resource choice supersedes older reads even while its key is still being resolved.
    if (begin) ++revision;
    return JSON.stringify([pinRevision, revision, interaction, pinned()]);
  }
  function interact() {
    ++interaction;
    if (scope) dispatch({ type: "interact", scope });
  }
  function pin(value: boolean) {
    if (!scope) return;
    ++pinRevision;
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
    const view = visibleViewer(current(), views(), inForeground());
    return view && selectedTab(view);
  };
  type ResumeLeave = (discard: boolean) => void;
  type Leave = { resume: ResumeLeave; cancel?: () => void; applicationInstance?: string };
  const pendingLeave = signal<Leave | null>(null);
  function replaceLeave(next: Leave | null) {
    pendingLeave()?.cancel?.();
    pendingLeave.set(next);
  }
  function save(resume?: ResumeLeave, discard = false, options?: Omit<Leave, "resume">): boolean {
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
      replaceLeave({ resume, ...options });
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
        if (!save(attempt, discard, { cancel })) return;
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
  function clear({ keepPicker = false, replaced = false } = {}) {
    // Retiring the visible instance leaves pending navigation to the Rust model.
    if (!replaced) ++revision;
    cancelAnimationFrame(frame);
    replaceLeave(null);
    if (!keepPicker) pickerScope.set(null);
    editorTitle.set(null);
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
  function closeUnavailable(options: { keepPicker?: boolean; replaced?: boolean } = {}) {
    newSession = undefined;
    const wasOpen = current() !== null && !options.keepPicker;
    clear(options);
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
    remembered = [];
    opener = null;
    ctx.onReset();
  }
  function close(discard = false, returnToComposer = false) {
    if (!save(close, discard)) return;
    if (continuity?.workspace) continuity.workspace.open = false;
    restoring = undefined;
    const origin = opener;
    const composing = ctx.composing();
    release(true);
    const version = revision;
    frame = requestAnimationFrame(() => {
      if (!sdk.active() || !sdk.chatForeground() || version !== revision || ctx.fullscreen() || ctx.team() || ctx.hidden()) return;
      if (composing || returnToComposer) return ctx.focusComposer();
      const button = origin ? openers.get(origin) : toggleButton;
      restoreOpener(!origin || (available(origin) && ctx.openerVisible(origin)), button && (() => button.focus()), ctx.focusComposer);
    });
  }
  function show(view: ViewId, context = false) {
    ++revision;
    if (opener !== view || context) opener = null;
    contextSelected.set(context);
    pickerScope.set(null);
    editorTitle.set(null);
    instance.set(revision);
    current.set(view);
    retry.set(null);
    error.set("");
    ctx.onShow();
  }
  // Resuming a view respects its directory, while reopening the workspace rechecks the last object.
  type ApplicationLocation = NonNullable<SheetMemory["workspace"]>["application"];
  type Location = { application?: ApplicationLocation; view: ViewId; key: ResourceKey; directory: boolean; instance?: string };
  let remembered: Location[] = [];
  let suspended: { view: ViewId; instance?: string } | null = null;
  const last = (view: ViewId) => remembered.find(item => item.view === view);
  function remember(view: ViewId, key: ResourceKey, instance?: string, application?: ApplicationLocation) {
    // Keep the old one-slot-per-view budget. Evict only older siblings of a view.
    remembered = remembered.filter(item => !sameResource(item.key, key) &&
      (item.view !== view || (view !== "trade" && view !== "browser")));
    remembered.unshift({ view, key, directory: false, instance, application });
    if (remembered.length > Object.keys(labels).length) {
      remembered.splice(remembered.findLastIndex(item => item !== last(item.view)), 1);
    }
  }
  function retainInstance(identity: string) {
    ctx.onRetainInstance?.(identity);
    if (suspended?.instance && suspended.instance !== identity) suspended = null;
    remembered = remembered.filter(item => !item.instance || item.instance === identity);
    if (continuity?.workspace && continuity.workspace.instance !== identity) forget();
  }
  function removeLocation(key: ResourceKey, exact?: { instance: string; revision: string; grant: string }) {
    const matches = (item: Pick<Location, "key" | "instance" | "application">) => sameResource(item.key, key) &&
      (!exact || (item.instance === exact.instance && item.application?.revision === exact.revision && item.application.grant === exact.grant));
    remembered = remembered.filter(item => !matches(item));
    if (continuity?.workspace && matches(continuity.workspace)) forget();
  }
  function directory(tab: WorkspaceTab, browser?: { tabs: BrowserWorkspaceTab[]; selectedTab: string }, discard = false) {
    const view = tab === "context" ? "files" : tab;
    if (!scope || !available(view) || (tab === "context" && !ctx.fullTranscript())) return;
    if (!save(next => directory(tab, browser, next), discard)) return;
    const result = dispatch({ type: "directory", scope, view });
    if (result.effect !== "show_directory") return;
    const previous = last(result.view);
    if (previous) previous.directory = true;
    forget();
    batch(() => {
      clear();
      if (browser) loaded.set(browser);
      focusOnOpen.set(!ctx.composing());
      show(result.view, tab === "context" && result.view === "files");
    });
    return true;
  }
  function currentGrant() {
    return scope && ctx.applicationSession && applicationGrant(sdk, scope.project, scope.session, ctx.applicationSession());
  }
  function applicationLoaded(instance: string, selection: ApplicationSelection | "unavailable" | null) {
    if (!scope || !inForeground() || current() !== "catalog" || resource()?.key.kind === "surface") return;
    const active = resource();
    if (!selection || selection === "unavailable") {
      if (active?.key.kind !== "application") return;
      if (selection === "unavailable") removeLocation(active.key);
      dispatch({ type: "directory", scope, view: "catalog" });
      const previous = last("catalog");
      if (previous && sameResource(previous.key, active.key)) previous.directory = true;
      forget();
      resource.set(null);
      loaded.set(null);
      ++revision;
      return;
    }
    if (active?.key.kind === "application" && active.key.id === selection.id && active.revision === selection.revision && active.instance === instance) return;
    const key = { session: scope.session, kind: "application" as const, id: selection.id };
    const ref = { type: "application" as const, key, revision: selection.revision };
    void resolve(key, "catalog", undefined, { recordInstance: instance, revision: selection.revision }, undefined, undefined, false, undefined, { ref, instance });
  }
  function invalidateOffers() {
    if (scope) dispatch({ type: "invalidate_offers", scope });
  }
  type Opening = { scope: Scope; applicationInstance?: string; minimum?: string; changed?: boolean; unversioned?: boolean };
  const opening = new Map<string, Opening>();
  const applicationChanges = signal(0);
  function applicationChanged(instance?: string) {
    if (!validApplicationInstance(instance)) return;
    const waiting = pendingLeave()?.applicationInstance;
    if (waiting && waiting !== instance) replaceLeave(null);
    for (const slot of opening.values()) {
      if (slot.scope === scope && slot.applicationInstance && slot.applicationInstance !== instance) slot.changed = true;
    }
    for (const item of remembered) {
      if (item.application && item.instance !== instance) removeLocation(item.key);
    }
    applicationChanges.update(value => value + 1);
  }
  const openingId = (key: ResourceKey) => JSON.stringify([key.kind, key.id]);
  async function resolve(key: ResourceKey, preferred?: ViewId, run?: string, listed?: Read,
    restore?: SheetMemory["workspace"], seq?: number, discard = false, minimum?: string, link?: NavigationLink) {
    const origin = scope;
    if (link?.current && !link.current()) return;
    if (!origin || !sdk.active() || origin.session !== key.session || (run !== undefined && run !== origin.run)) return;
    const view = key.kind === "simulation" ? "trade" : key.kind === "webpage" ? "browser" : key.kind === "surface" || key.kind === "application" ? "catalog" : key.kind;
    if (!available(view)) return;
    const expected = link?.instance ?? restore?.instance;
    const target = link?.ref.revision ?? restore?.application?.revision;
    const history = key.kind === "application" ? ctx.applicationSession?.()?.instance : undefined;
    const grant = key.kind === "application" ? currentGrant() : undefined;
    if (key.kind === "application" && (run !== undefined || !grant || !validApplicationInstance(expected) || !validApplicationRevision(target) ||
        (history !== undefined && history !== expected) || (restore && restore.application?.grant !== grant))) return;
    const manual = run === undefined && !restore;
    const applicationInstance = grant ? expected : undefined;
    const resume: ResumeLeave = next => {
      if (grant && grant !== currentGrant()) return;
      void resolve(key, preferred, run, listed, restore, seq, next, minimum, link);
    };
    if (manual) ++revision;
    if (manual && !save(resume, discard, { applicationInstance })) return;
    const leavingAt = interaction;
    const pinAtStart = pinRevision, version = revision;
    const superseded = () => pinAtStart !== pinRevision || version !== revision;
    const stillRequested = () => !superseded() && leavingAt === interaction && (!link?.current || link.current());
    const begin = dispatch(run === undefined ? { type: "open", scope: origin, key, preferred } : { type: "offer", scope: origin, key, seq });
    if (begin.effect !== "keep" || !begin.request) return;
    if (manual) {
      replaceLeave(null);
      restoring = undefined;
    }
    const slot: Opening = { scope: origin, minimum };
    const id = openingId(key);
    slot.applicationInstance = applicationInstance;
    if (slot.applicationInstance || key.kind === "surface" || key.kind === "sheet" || key.kind === "document") opening.set(id, slot);
    const evidenceInstance = key.kind === "surface" && catalogMemory(sdk, key.session, origin.project, key.id)?.evidenceInstance;
    const evidenceReplaced = () => evidenceInstance && evidenceInstance !== ctx.reviewInstance?.();
    let data: Read | null = null;
    let status = "denied";
    try {
      const active = loaded()?.sheet;
      const reopen = key.kind === "sheet" && active && sameResource(active.key, key) && active.ownsMemory(origin.project)
        ? () => active.reopen(() => stillRequested() && scope === origin && opening.get(id) === slot &&
          loaded()?.sheet === active && (!link || active.instance() === link.instance) && active.ownsMemory(origin.project))
        : undefined;
      if (active && reopen) {
        const actual = await reopen();
        if (actual) data = { revision: actual, sheet: active };
        else status = active.status() === "denied" ? "denied" : "failed";
      } else if (key.kind === "application" && grant && expected && target && !listed) {
        const application = await readApplication(sdk, key.session, expected, { id: key.id, revision: target }, grant, history,
          () => !slot.changed && scope === origin && stillRequested() && currentGrant() === grant);
        if (application && !slot.changed) data = { application, revision: target };
      } else if (!evidenceReplaced()) {
        data = listed ?? await read(sdk, key, origin.project, run, !!restore || run !== undefined);
      }
      // Coalesce notifications into the existing owner. Never mount the stale first read.
      while (slot.changed && data?.sheet && data.sheet.current() && scope === origin && opening.get(id) === slot) {
        const expected = slot.minimum;
        if (!slot.unversioned && covers(data.sheet.document()?.revision, expected)) break;
        slot.changed = slot.unversioned = false;
        const actual = await (reopen ? reopen() : data.sheet.recover(false, true));
        if (data.sheet.status() === "denied") { data = null; break; }
        // A failed refresh may leave a readable but obsolete document in the draft.
        if (!actual || (expected && !covers(actual, expected))) throw new Error("Sheet revision not confirmed");
        data = { sheet: data.sheet, revision: actual };
      }
      if (slot.minimum && data?.sheet && !covers(data.sheet.document()?.revision, slot.minimum)) throw new Error("Sheet revision not confirmed");
      if (data && (typeof data.revision === "string" ? key.kind === "application" || key.kind === "simulation" || key.kind === "research" || key.kind === "sheet" || key.kind === "document" || key.kind === "surface" : Number.isSafeInteger(data.revision) && data.revision >= 0)) status = "granted";
    } catch (cause) {
      status = cause instanceof RpcError && [-32008, -32009].includes(cause.code) ? "denied" : "failed";
    }
    if (opening.get(id) === slot) opening.delete(id);
    if (!sdk.active() || !available(view)) return;
    if (scope !== origin) {
      // A run change cancels navigation, but the same source authorization can still be denied.
      if (status === "denied" && scope && sameWorkspace(origin, scope)) link?.composition?.unavailable();
      return;
    }
    const identity = data?.application?.instance ?? data?.catalog?.session_instance ?? data?.sheet?.instance() ?? data?.designInstance ?? data?.recordInstance;
    const settle = (result: { status: string; revision?: string | number }, saved: boolean) =>
      dispatch({ type: "resolve", scope: origin, key, request: begin.request, result,
        activity: { compact: ctx.compact(), instance: identity,
          fallback: identity ? undefined : JSON.stringify([origin.connection, origin.project_generation]),
          editing: ctx.editing(), composing: ctx.composing(), dirty: !saved || !!pendingLeave() || ctx.dirty() || (!!loaded()?.sheet && loaded()?.sheet?.status() !== "saved"), opening: picking(),
          fullscreen: ctx.fullscreen(), team: ctx.team(), background: ctx.hidden() || !sdk.chatForeground() } });
    if ((grant && (grant !== currentGrant() || !stillRequested())) || (manual && superseded()) || (link?.current && !stillRequested()) || (restore && restoring !== restore)) {
      if (status === "denied") link?.composition?.unavailable();
      // Release only this pending request, without applying its result or capturing the new editor.
      settle({ status: "failed" }, false);
      return;
    }
    if (evidenceReplaced()) status = "replaced";
    if ((link || restore) && status === "granted" && identity !== expected) status = identity ? "replaced" : "denied";
    if (status !== "granted") link?.unavailable?.();
    // A pinned composition must never silently open another revision for editing.
    const changed = link?.composition && status === "granted" && link.ref.revision !== data?.revision;
    if (changed) status = "failed";
    // Discard belongs to this navigation only. A later edit must pass capture again.
    const saved = (discard && leavingAt === interaction) || save();
    // Settle only the matching request, without switching away from an unsaved editor.
    const blocked = manual && status === "granted" && !saved;
    const result = settle(blocked ? { status: "failed" } : status === "granted" ? { status, revision: data?.revision } : { status }, saved);
    if (result.effect === "keep") return;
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
    if (result.effect === "retain_instance") {
      retainInstance(result.instance);
      const visible = resource()?.instance;
      if (visible && visible !== result.instance) closeUnavailable({ replaced: true });
      return;
    }
    const reopening = manual && !current() && sameResource(last(view)?.key, key);
    if (identity && !blocked && (status === "granted" || status === "replaced")) retainInstance(identity);
    if (blocked && result.effect === "explain") {
      interact();
      replaceLeave({ resume, applicationInstance });
      return;
    }
    if (restore) restoring = undefined;
    if (result.effect === "close" || result.effect === "explain") {
      if (result.effect === "close") {
        const visible = resource()?.instance;
        closeUnavailable({ replaced: !!identity && !!visible && visible !== identity });
      }
      if (changed || status === "denied") link?.composition?.unavailable(changed ? String(data?.revision) : undefined);
      if (grant && expected && target && (status === "failed" || status === "denied")) {
        removeLocation(key, { instance: expected, revision: target, grant });
      } else if (status === "denied") removeLocation(key);
      if (reopening) pick();
      if (!run) {
        error.set({ key: changed ? "chat.panel.catalog_source_changed" : link?.composition && status === "replaced" ? "chat.panel.catalog_replaced" :
          link?.composition && status === "denied" ? "chat.panel.sheet_editor_access_denied" : "workbench.panel.cannot_open_this_resource", args: undefined });
        retry.set(!changed && status === "failed" ? () => {
          if (scope !== origin) return;
          if (restore) restoring = restore;
          void resolve(key, preferred, undefined, undefined, restore, undefined, false, slot.minimum, link);
        } : null);
      }
    }
    if (result.effect !== "show" || !data) return;
    const sheet = data.sheet;
    sheet?.onInvalidated(() => {
      if (!scope || loaded()?.sheet !== sheet) return;
      const replacement = sheet.instance();
      if (dispatch({ type: "revoke_resource", scope, key, instance: replacement }).effect !== "close") return;
      if (replacement) retainInstance(replacement);
      removeLocation(key);
      closeUnavailable();
      error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined });
    });
    if (restore?.pinned) pin(true);
    const application = grant && target ? { grant, revision: target } : undefined;
    if (continuity) continuity.workspace = identity && key.kind !== "simulation" ? { key, view: result.resource.view, instance: identity, application, pinned: pinned(), open: true } : undefined;
    if (run !== undefined && resource()?.key.kind === key.kind && resource()?.key.id === key.id) {
      resource.set(result.resource);
      return true;
    }
    batch(() => {
      capture = undefined;
      design = writable && cache ? (cache.design ??= {}) : undefined;
      if (cache) { cache.view = "design_draft"; cache.instance = data.designInstance; }
      viewport = cache ? design?.viewport ?? null : result.viewport;
      remember(result.resource.view, result.resource.key, identity, application);
      if (link?.composition && sheet) {
        sheet.pinRevision();
        data.composition = { ref: { type: "object", key: link.composition.key }, instance: link.instance,
          current: () => loaded() === data && !!scope && sameWorkspace(origin, scope) && sheet.current() &&
            sheet.instance() === link.instance && sheet.canReturn() };
      }
      if (link && (key.kind === "simulation" || referenceState(link.ref, String(data.revision)) === "changed")) data.originalRevision = link.ref.revision;
      // Keep the authorized reader mounted after a selection in its own directory.
      if (listed && (key.kind === "simulation" || key.kind === "application")) {
        loaded.set(data);
        resource.set(result.resource);
        return;
      }
      loaded.set(data);
      resource.set(result.resource);
      focusOnOpen.set(run === undefined && !restore && !ctx.composing());
      show(result.resource.view);
    });
    return true;
  }
  function rememberBrowser(id: string | null) {
    if (!scope?.session || current() !== "browser") return;
    if (id) remember("browser", { kind: "webpage", session: scope.session, id });
    else remembered = remembered.filter(item => item.view !== "browser");
  }
  function openBrowser(origin: Scope | null, id: string, tabs: BrowserWorkspaceTab[]) {
    if (!origin || origin !== scope) return;
    const tab = tabs.find(row => row.id === id);
    if (!tab || !Number.isSafeInteger(tab.generation) || tab.generation < 0) return;
    if (!origin.session) return directory("browser", { tabs, selectedTab: id });
    return resolve({ session: origin.session, kind: "webpage", id }, "browser", undefined, { revision: tab.generation, tabs, selectedTab: id });
  }
  // A manual choice supersedes pending history before the editor read completes.
  function selectRecord() { ++revision; }
  function recordLoaded(key: ResourceKey, instance: string, version: string) {
    if (!scope || key.session !== scope.session || current() !== "trade" || !instance || !isRevision(version)) return;
    const active = resource();
    if (active) {
      if (sameResource(active.key, key) && loaded()?.recordInstance === instance && active.revision !== version) {
        resource.set({ ...active, revision: version });
      }
      return;
    }
    void resolve(key, "trade", undefined, { recordInstance: instance, revision: version });
  }
  function openResult(link: NavigationLink) {
    void resolve(link.ref.key, undefined, undefined, undefined, undefined, undefined, false, undefined, link);
  }
  function openResource(key: ResourceKey, preferred?: ViewId): void {
    const record = last("trade");
    if (key.kind === "simulation" && record?.instance && sameResource(record.key, key)) {
      return openResult({ ref: { type: "object", key }, instance: record.instance });
    }
    void resolve(key, preferred);
  }
  function offerResource(key: ResourceKey, runId: string, seq?: number): void { void resolve(key, undefined, runId, undefined, undefined, seq); }
  function reopen(item: Location) {
    const { key, instance, application } = item;
    if (key.kind === "application") {
      if (application && application.grant === currentGrant()) openResult({ ref: { type: "application", key: { ...key, kind: "application" }, revision: application.revision }, instance });
    } else openResource(key, item.view);
  }
  function select(view: WorkspaceTab) {
    if (view === "context") return directory(view);
    const previous = last(view);
    if (previous && !previous.directory) reopen(previous);
    else directory(view);
  }
  const open = () => current() !== null || picking();
  function pick() {
    if (!scope) return;
    ++revision;
    interact();
    focusOnOpen.set(!ctx.composing());
    pickerScope.set(scope);
    ctx.onShow();
  }
  function cancelPicker() {
    ++revision;
    if (current()) pickerScope.set(null);
    else close();
  }
  function toggle() {
    if (open()) return close();
    opener = null;
    for (const item of remembered) {
      if (available(item.view)) return reopen(item);
    }
    pick();
  }
  function recent(): PickerItem[] {
    applicationChanges();
    const result: PickerItem[] = [];
    function add(view: ViewId, key: ResourceKey, instance?: string) {
      if (available(view) && key.session === scope?.session && !result.some(item => sameResource(item.key, key))) {
        result.push({ id: view, label: `${key.id} · ${labels[view][0](ctx.t)}`, key, instance });
      }
    }
    for (const { view, key, instance } of [...proposals()].reverse()) {
      add(view, key, instance ?? remembered.find(item => sameResource(item.key, key))?.instance);
    }
    for (const { view, key, instance, application } of remembered) {
      if (key.kind !== "application") add(view, key, instance);
      else if (application && instance && available(view) && application.grant === currentGrant()) {
        result.push({ id: view, key, instance, revision: application.revision,
          label: `${key.id} · ${ctx.t("workbench.application.version", { revision: application.revision })}` });
      }
    }
    return result;
  }
  function activate() {
    let prior = "";
    effect(() => {
      const state = sdk.connection();
      const workspace = views();
      const room = workspace[0]?.room;
      const session = ctx.session() ?? "";
      const next = { endpoint: state.endpoint, subject: state.subject ?? "", connection: `${room ? "room" : "global"}:${sdk.generation}`,
        project: room?.projectId ?? ctx.project() ?? "", project_generation: sdk.workspaceGeneration(), session,
        run: session ? ctx.run() : null };
      const foreground = inForeground();
      const connected = state.state === "connected" && !!next.subject && !!next.endpoint;
      const ready = ctx.ready();
      const signature = JSON.stringify([next, workspace, foreground, connected, ready]);
      if (signature === prior) return;
      prior = signature;
      untracked(() => {
        const saved = save();
        const priorScope = scope ?? pickerScope();
        const changed = priorScope && !sameWorkspace(priorScope, next);
        if (!connected || !workspace.length || (room && room.sessionKey !== session)) {
          if (scope) dispatch({ type: connected ? "revoke" : "invalidate", scope });
          if (connected) forget();
          continuity = undefined;
          restoring = undefined;
          // The shell temporarily projects no views while refreshing capabilities. Keep only the search in the same foreground scope.
          closeUnavailable({ keepPicker: connected && foreground && !changed && picking() && !workspace.length });
          remembered = [];
          suspended = null;
          if (connected) { scope = null; ctx.onReset(); }
          activation.set(null);
          return;
        }
        if (changed) {
          continuity = undefined;
          restoring = undefined;
          clearContext();
          suspended = null;
        }
        scope = { ...next, generation: ++generation };
        const change = dispatch({ type: session ? "switch" : "switch_library", scope, workspace });
        activation.set(scope);
        retry.set(null);
        remembered = remembered.filter(item => available(item.view));
        if (continuity?.workspace && !available(continuity.workspace.view)) forget();
        if (change.effect === "close" || (current() && !available(current()!))) closeUnavailable();
        if (ready && session && foreground && !continuity) {
          continuity = sdk.sheetMemory?.(session, JSON.stringify(["workspace", next.endpoint, next.subject, next.project])) ?? undefined;
          const recent = continuity?.workspace;
          if (recent && available(recent.view) && (recent.key.kind !== "application" || (recent.application && recent.application.grant === currentGrant()))) {
            remember(recent.view, recent.key, recent.instance, recent.application);
            if (recent.open && !current() && !suspended) restoring = recent;
          } else if (recent) forget();
        }
        if (foreground && restoring) {
          void resolve(restoring.key, restoring.view, undefined, undefined, restoring);
        } else if (!foreground && current() && saved) {
          suspended = { view: current()!, instance: resource()?.instance };
          release();
        } else if (foreground && suspended) {
          const { view } = suspended;
          suspended = null;
          select(selectedTab(view));
        }
      });
    });
    if (ctx.applicationSession) effect(() => {
      const active = activation();
      const grant = active && currentGrant();
      untracked(() => {
        for (const item of remembered) {
          if (item.application && item.application.grant !== grant) removeLocation(item.key);
        }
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
  return { focusOnOpen, applicationChanged, applicationLoaded, catalog, selectRecord, recordLoaded, handleChange, activate, instance, rememberBrowser, openBrowser, openResult, openResource, offerResource, invalidateOffers, visible, available, views, select, directory, toggle, close: () => close(), returnToComposer: () => close(false, true), reset, hide,
    clearContext, saveBeforeSwitch: save, beforeNew, mountedView,
    navigation,
    pendingLeave, finishLeave, interact, pin, follow, pinned, proposals, hint, error, retry, loaded, resource, viewport: () => viewport, capture: (fn: () => Viewport) => { capture = fn; },
    contextAvailable, open, picking, pick, cancelPicker, recent, editorTitle, revision: () => revision, scope: activation,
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
  const title = () => {
    const view = controller.visible();
    if (!view) return props.t("workbench.panel.choose_workspace");
    if (view === "context") return props.t("chat.panel.context");
    if (view === "research") return controller.editorTitle()?.() || labels[view][1](props.t);
    const body = controller.loaded()?.sheet?.document()?.body;
    const heading = body?.kind === "document" ? body.blocks.find(block => block.kind === "title") : undefined;
    return controller.editorTitle()?.() || (heading?.kind === "title" && heading.text.trim()) || controller.resource()?.key.id || labels[view][1](props.t);
  };
  const items = (): PickerItem[] => [
    ...controller.recent(),
    ...controller.views().map(({ id }) => ({ id, label: labels[id][0](props.t) })),
    ...(controller.contextAvailable() ? [{ id: "context" as const, label: props.t("chat.panel.context") }] : []),
  ];
  function choose(item: PickerItem) {
    if (controller.visible()) controller.cancelPicker();
    if (item.key?.kind === "application" && item.revision && item.instance) controller.openResult({ ref: { type: "application", key: { ...item.key, kind: "application" }, revision: item.revision }, instance: item.instance });
    else if (item.key && item.instance) controller.openResult({ ref: { type: "object", key: item.key }, instance: item.instance });
    else if (item.key) controller.openResource(item.key, item.id === "context" ? undefined : item.id);
    else controller.directory(item.id);
  }
  const shown = () => controller.visible() !== null || controller.picking();
  const mounted = () => {
    const view = controller.mountedView();
    return view ? [{ view, instance: controller.instance() }] : [];
  };
  const notices = () => <View class="shrink-0 gap-1 px-3">
    <If when={controller.loaded()?.composition}>{link => <PanelAction label={props.t("chat.panel.catalog_return")}
      disabled={!controller.loaded()?.sheet?.canReturn()} onPress={() => controller.openResult(link())} />}</If>
    <If when={controller.loaded()?.originalRevision === controller.resource()?.revision ? undefined : controller.loaded()?.originalRevision}>{original => <Text>{props.t("workbench.panel.result_changed", {
      original: original(), current: String(controller.resource()?.revision) })}</Text>}</If>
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
    <If when={controller.picking() ? undefined : controller.hint()}>{(offer) => <PanelAction
      label={props.t("workbench.panel.open_view_id", { view: String(labels[offer().view][0](props.t)), id: String(offer().key.id) }) +
        (controller.proposals().length > 1 ? ` +${controller.proposals().length - 1}` : "")}
      accessibilityLiveRegion="polite" onPress={() => {
        const { key, view, instance } = offer();
        if (instance) controller.openResult({ ref: { type: "object", key }, instance });
        else controller.openResource(key, view);
      }} />}</If>
  </View>;
  return <View class={props.hidden ? "hidden" : "flex-1 min-w-0"}>
    <WorkspacePane focusOnOpen={controller.focusOnOpen()} open={shown()} hidden={props.hidden}
      windowTop={props.windowTop} band={props.band}
      preferredWidth={props.preferredWidth} onCommitWidth={props.onCommitWidth}
      title={title()} closeLabel={props.t("workbench.panel.close_workspace")} t={props.t} close={controller.close}
      pick={controller.pick} picking={controller.picking()} cancelPicker={controller.cancelPicker}
      actions={<If when={controller.resource() && !controller.picking()}>
        <PanelAction tone="quiet" label={controller.pinned() ? props.t("workbench.panel.unpin") : props.t("workbench.panel.pin")} onPress={() => controller.pin(!controller.pinned())} />
        <PanelAction tone="quiet" label={props.t("workbench.panel.follow")} onPress={controller.follow} />
      </If>}
      main={<View class="flex-1 min-h-0 min-w-0">
        {props.main}
        <If when={!shown()}>{notices()}</If>
      </View>}>
      <If when={shown()}>{notices()}</If>
      <If when={controller.picking()}>
        <WorkspacePicker items={items()} choose={choose} cancel={controller.cancelPicker} t={props.t} />
      </If>
      <View class={controller.picking() ? "hidden" : "flex-1 min-h-0"}>
        <Each of={mounted()} key={item => `${item.view}:${item.instance}`}>{(item) => <ErrorBoundary fallback={() =>
          <PanelAction label={props.t("workbench.panel.retry")} onPress={() => {
            if (!props.sdk.active()) return;
            controller.select(item().view);
          }} />}>{props.render[item().view]()}</ErrorBoundary>}</Each>
      </View>
    </WorkspacePane>
  </View>;
}
