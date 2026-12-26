import { type Translator, messageSignal } from "../../i18n";
import { readCatalog, type CatalogRead } from "./CatalogView";
import { createDraft, type Draft, type SheetMemory } from "./workbenchDraft";
import { batch, cleanup, effect, ErrorBoundary, signal, untracked, View, type JSX, type ViewRef } from "nsh";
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
type Resource = { key: ResourceKey; view: ViewId; revision: number | string };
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
  editing(): boolean;
  composing(): boolean;
  dirty(): boolean;
  t: Translator;
  focusComposer(): void;
  openerVisible(view: ViewId): boolean;
  onShow(): void;
  onReset(): void;
};

async function read(sdk: PanelSdk, key: ResourceKey, project: string, run?: string): Promise<Read | null> {
  switch (key.kind) {
    case "surface": {
      const catalog = await readCatalog(sdk, { ...key, kind: "surface" });
      return { catalog, revision: catalog.document.revision };
    }
    case "document":
    case "sheet": {
      const sheet = createDraft(sdk, { ...key, kind: key.kind }, project);
      await sheet.recover(false);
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
  const contextSelected = signal(false);
  const instance = signal(0);
  const hint = signal<Resource | null>(null);
  const error = messageSignal(ctx.t);
  const retry = signal<ResourceKey | null>(null);
  const loaded = signal<ViewData | null>(null);
  const resource = signal<Resource | null>(null);
  const openers = new Map<ViewId, ViewRef>();
  let opener: ViewId | null = null;
  let toggleButton: ViewRef | undefined;
  let last: ViewId | null = null;
  let scope: Scope | null = null;
  const activation = signal<Scope | null>(null);
  let generation = 0;
  let offerEpoch = 0;
  let revision = 0;
  let frame = 0;
  let viewport: Viewport | null = null;
  let capture: (() => Viewport) | undefined;
  let design: SheetMemory["design"];
  const dispatch = (event: object) => model.dispatch(event) as Result;
  const views = () => sdk.workspaceViews().filter(row => row.status === "enabled" &&
    (row.availability !== "session" || row.id === "canvas" || ctx.ready()) &&
    (row.id !== "design" || ctx.ready()));
  const available = (view: ViewId) => visibleViewer(view, views(), true) !== null;
  const contextAvailable = () => ctx.fullTranscript() && available("files");
  const selectedTab = (view: ViewId): WorkspaceTab =>
    view === "files" && contextSelected() && ctx.fullTranscript() ? "context" : view;
  const visible = () => {
    const view = visibleViewer(current(), views(), !ctx.hidden() && !ctx.fullscreen() && !ctx.team() && sdk.chatForeground());
    return view && selectedTab(view);
  };
  function snapshot() {
    if (!capture) return;
    viewport = capture();
    if (design) design.viewport = viewport;
  }
  function save() {
    const item = resource();
    if (scope && item && capture) {
      snapshot();
      dispatch({ type: "save", scope, key: item.key, revision: item.revision, viewport });
    }
  }
  function clear() {
    ++revision;
    cancelAnimationFrame(frame);
    current.set(null);
    hint.set(null);
    retry.set(null);
    error.set("");
    loaded.set(null);
    resource.set(null);
    viewport = null;
    design = undefined;
    capture = undefined;
  }
  function closeUnavailable() {
    const wasOpen = current() !== null;
    clear();
    contextSelected.set(false);
    if (wasOpen && sdk.active() && sdk.chatForeground() && !ctx.hidden() && !ctx.team() && !ctx.fullscreen()) ctx.focusComposer();
  }
  function hide(dismiss = false) {
    save();
    if (scope) dispatch({ type: dismiss ? "dismiss" : "directory", scope });
    clear();
  }
  function reset() {
    hide();
    contextSelected.set(false);
    remembered.clear();
    last = opener = null;
    ctx.onReset();
  }
  function close() {
    const origin = opener;
    hide(true);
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
    hint.set(null);
    ctx.onShow();
  }
  const remembered = new Map<ViewId, ResourceKey>();
  function directory(tab: WorkspaceTab, browser?: { tabs: BrowserWorkspaceTab[]; selectedTab: string }) {
    const view = tab === "context" ? "files" : tab;
    if (!scope || !available(view) || (tab === "context" && !ctx.fullTranscript())) return;
    save();
    const result = dispatch({ type: "directory", scope, view });
    if (result.effect !== "show_directory") return;
    batch(() => {
      clear();
      remembered.delete(result.view);
      if (browser) loaded.set(browser);
      show(result.view, tab === "context" && result.view === "files");
    });
    return true;
  }
  function invalidateOffers() {
    ++offerEpoch;
    hint.set(null);
  }
  const opening = new Map<string, { scope: Scope; request: number }>();
  async function resolve(key: ResourceKey, preferred?: ViewId, run?: string, listed?: Read) {
    const origin = scope;
    const epoch = offerEpoch;
    if (!origin || !sdk.active() || origin.session !== key.session || (run !== undefined && run !== origin.run)) return;
    const view = key.kind === "webpage" ? "browser" : key.kind === "surface" ? "catalog" : key.kind;
    if (!available(view)) return;
    const begin = dispatch(run === undefined ? { type: "open", scope: origin, key, preferred } : { type: "offer", scope: origin, key });
    if (begin.effect !== "keep" || !begin.request) return;
    if (key.kind === "surface") opening.set(key.id, { scope: origin, request: begin.request });
    let data: Read | null = null;
    let status = "denied";
    try {
      data = listed ?? await read(sdk, key, origin.project, run);
      if (data && (typeof data.revision === "string" ? key.kind === "research" || key.kind === "sheet" || key.kind === "document" || key.kind === "surface" : Number.isSafeInteger(data.revision) && data.revision >= 0)) status = "granted";
    } catch (cause) {
      status = cause instanceof RpcError && [-32008, -32009].includes(cause.code) ? "denied" : "failed";
    }
    if (key.kind === "surface" && opening.get(key.id)?.request === begin.request) opening.delete(key.id);
    if (!sdk.active() || scope !== origin || !available(view)) return;
    // Recovery can retain the same run. Discard stale offers before they update the model, but still apply access denials.
    if (run !== undefined && epoch !== offerEpoch && status === "granted") return;
    save();
    const cache = key.kind === "design_draft" ? sdk.sheetMemory?.(key.session, JSON.stringify([origin.project, key.kind, key.id])) : null;
    const writable = views().some(row => row.id === "design_draft" && row.permissions?.includes("workbench.create"));
    if (cache && (status === "denied" || !writable || (data && cache.instance !== data.designInstance))) {
      if (cache.design === design) design = undefined;
      cache.design = {};
    }
    const result = dispatch({ type: "resolve", scope: origin, key, request: begin.request,
      result: status === "granted" ? { status, revision: data?.revision } : { status },
      activity: { editing: ctx.editing(), composing: ctx.composing(), dirty: ctx.dirty() || current() === "catalog" || !!loaded()?.sheet || resource()?.key.kind === "design_draft", opening: false,
        fullscreen: ctx.fullscreen(), team: ctx.team(), background: ctx.hidden() || !sdk.chatForeground() } });
    if (result.effect === "hint") hint.set(result.resource);
    if (result.effect === "close" || result.effect === "explain") {
      if (result.effect === "close") closeUnavailable();
      if (status === "denied") {
        remembered.delete(view);
        const pending = hint()?.key;
        if (pending?.session === key.session && pending.kind === key.kind && pending.id === key.id) hint.set(null);
      }
      if (!run) {
        error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined });
        retry.set(status === "failed" ? key : null);
      }
    }
    if (result.effect !== "show" || !data) return;
    batch(() => {
      capture = undefined;
      design = writable && cache ? (cache.design ??= {}) : undefined;
      if (cache) cache.instance = data.designInstance;
      viewport = cache ? design?.viewport ?? null : result.viewport;
      remembered.set(result.resource.view, result.resource.key);
      loaded.set(data);
      resource.set(result.resource);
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
  function offerResource(key: ResourceKey, runId: string): void { void resolve(key, undefined, runId); }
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
      const signature = JSON.stringify([next, workspace, foreground, connected]);
      if (signature === prior) return;
      prior = signature;
      untracked(() => {
        save();
        if (!connected || !workspace.length || (room && room.sessionKey !== session)) {
          if (scope) dispatch({ type: connected ? "revoke" : "invalidate", scope });
          closeUnavailable();
          remembered.clear();
          suspended = null;
          if (connected) { scope = null; ctx.onReset(); }
          activation.set(null);
          return;
        }
        if (scope && (scope.session !== session || scope.project !== next.project || scope.project_generation !== next.project_generation ||
            scope.connection !== next.connection || scope.subject !== next.subject || scope.endpoint !== next.endpoint)) {
          reset();
          suspended = null;
        }
        scope = { ...next, generation: ++generation };
        // A completed run may leave an unread result. Opening it checks access again.
        const pending = hint();
        if (!foreground || (pending && !available(pending.view))) hint.set(null);
        const change = dispatch({ type: session ? "switch" : "switch_library", scope, workspace });
        activation.set(scope);
        retry.set(null);
        for (const view of remembered.keys()) if (!available(view)) remembered.delete(view);
        if (change.effect === "close" || (current() && !available(current()!))) closeUnavailable();
        if (!foreground && current()) { suspended = current(); hide(); }
        else if (foreground && suspended) { const id = suspended; suspended = null; select(selectedTab(id)); }
      });
    });
    cleanup(() => { snapshot(); cancelAnimationFrame(frame); scope = null; model.dispose(); });
  }
  function hasResource(key: ResourceKey) {
    const active = resource()?.key;
    return (active?.session === key.session && active.kind === key.kind && active.id === key.id) ||
      (key.kind === "surface" && opening.get(key.id)?.scope === scope);
  }
  function catalog() {
    const data = loaded()?.catalog, active = resource();
    return data && active?.key.kind === "surface" && active.revision === data.document.revision &&
      active.key.session === data.document.key.session && active.key.id === data.document.key.id ? data : undefined;
  }
  return { catalog, hasResource, activate, instance, rememberBrowser, openBrowser, openResource, offerResource, invalidateOffers, visible, available, views, select, directory, toggle, close, reset, hide,
    hint, error, retry, loaded, resource, viewport: () => viewport, capture: (fn: () => Viewport) => { capture = fn; },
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
    const view = controller.visible();
    return view ? [{ view, instance: controller.instance() }] : [];
  };
  const notices = () => <View class="shrink-0">
    <If when={controller.error()}>{(message) => <PanelStatus message={message()} />}</If>
    <If when={controller.retry()}>{key => <PanelAction label={props.t("workbench.panel.retry")}
      onPress={() => controller.openResource(key())} />}</If>
    <If when={controller.hint()}>{(offer) => <PanelAction
      label={props.t("workbench.panel.open_view_id", { view: String(labels[offer().view][0](props.t)), id: String(offer().key.id) })}
      onPress={() => controller.openResource(offer().key, offer().view)} />}</If>
  </View>;
  return <View class={props.hidden ? "hidden" : "flex-1 min-w-0"}>
    <WorkspacePane open={controller.visible() !== null} hidden={props.hidden}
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
