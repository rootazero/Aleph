import { sourceGrant, type SourceFeedback } from "./workspaceSelection";
import { reviewAllowed } from "./codeReview";
import type { ResultLink, SelectionFeedback, LineRange } from "./workspaceReferences";
import { trendValues, type ReadCells, type Trend } from "./GridTrend";
import { readSheet, sheetAvailable } from "./workbenchDraft";
import { resolveMessage, type MessageRef, type Translator } from "../../i18n";
import { ApplicationView, applicationsAvailable, validApplicationInstance, type ApplicationSelection, type Summary, readApplications } from "./ApplicationView";
import { batch, cleanup, Clipboard, computed, effect, Scroll, signal, Text, untracked, View } from "nsh";
import { covers, createReadQueue, isRevision, type Change } from "./workspaceReads";
import { PanelAction } from "../../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import type { ReadRisk, RiskResult } from "./SimulationComposition";
import { WorkspaceComposition, currentSource, indexComposition, type CatalogControls } from "./WorkspaceComposition";
import type { CatalogKey as Key, CatalogOp, CatalogReview, CatalogSend, SheetMemory } from "./workbenchDraft";

type SourceKey = { session: string; kind: "sheet" | "simulation" | "document" | "design_draft" | "evidence"; id: string };
export type Reference = { id: string; key: SourceKey; revision: string; available: boolean };
type Source = import("./EvidenceView").EvidenceSource & { key: SourceKey; revision: string; rows?: string[][] };
type Placement = { id: string; parent?: string };
export type Component = { id: string } & ({ type: "text"; text: string } | { type: "table" | "chart"; reference: string }
  | { type: "embed"; reference: string; role: "grid" | "trend" | "paragraph" | "price_chart" | "risk_table" | "diagnostic" | "diff" | "verification" | "design" }
  | { type: "input"; label: string } | { type: "design_selection"; options: string[] }
  | { type: "button"; label: string; action: { type: "send_to_chat" | "save_inputs"; fields: string[] } });
export type Surface = { kind: "surface"; catalog_version: 1 | 2; surface_kind: "dashboard" | "form"; complete: boolean;
  layout: Placement[]; inputs: Record<string, string>; references: Reference[]; components: Component[] };
type Unsupported = { kind: "unsupported_surface"; catalog_version: number; original_document: string };
type Projection = { document: { key: Key; revision: string; body: Surface | Unsupported }; session_instance: string; can_edit: boolean; sources: (Source & { id: string })[] };
export type CatalogRead = Projection & { connection: object; generation: number; subject: string | null; endpoint: string;
  changes: Change[]; consumed?: boolean };
function coveredBy(reads: readonly Change[], event: Change) {
  return reads.some(item => item.session_key === event.session_key && item.kind === event.kind &&
    item.id === event.id && covers(item.revision, event.revision));
}
function matches(key: Key | SourceKey, event: Change) {
  return key.session === event.session_key && key.kind === event.kind && key.id === event.id;
}
function watch(sdk: PanelSdk, key: Key, notify: (change: Change) => void) {
  return sdk.on("workbench.changed", ({ topic, data }) => {
    const event = data as Change;
    if (topic === "workbench.changed" && event?.session_key === key.session &&
      (matches(key, event) || event.kind === "sheet" || event.kind === "simulation" || event.kind === "document" || event.kind === "design_draft" || event.kind === "evidence")) notify(event);
  });
}
class InvalidProjection extends Error {}
export async function readCatalog(sdk: PanelSdk, key: Key, project?: string): Promise<CatalogRead> {
  const connection = sdk.connectionScope(), generation = sdk.workspaceGeneration();
  const { subject, endpoint } = sdk.connection();
  const changes: Change[] = [];
  const stop = watch(sdk, key, change => changes.push(change));
  try {
    const instance = catalogMemory(sdk, key.session, project, key.id)?.evidenceInstance;
    const grant = instance && sdk.catalogGrantGeneration();
    if (instance && !reviewAllowed(sdk, key.session)) throw new InvalidProjection();
    const read = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor",
      ...(instance ? { session_instance: instance, evidence: true } : {}) }) as Projection;
    if (instance && (read?.session_instance !== instance || grant !== sdk.catalogGrantGeneration() || !reviewAllowed(sdk, key.session))) throw new InvalidProjection();
    if (!read?.document?.key || !read.document.body || !Array.isArray(read.sources)) throw new InvalidProjection();
    const { key: actual, revision } = read.document;
    if (actual.kind !== key.kind || actual.session !== key.session || actual.id !== key.id || !read.session_instance ||
      typeof revision !== "string" || !/^[1-9]\d*$/.test(revision) || connection !== sdk.connectionScope() ||
      subject !== sdk.connection().subject || endpoint !== sdk.connection().endpoint || generation !== sdk.workspaceGeneration()) throw new InvalidProjection();
    return { ...read, connection, generation, subject: subject ?? null, endpoint, changes };
  } finally { stop(); }
}
type Preview = CatalogReview["preview"] & { review?: CatalogReview };
export function visibleRows(ref: Reference, source?: Source) {
  return currentSource(ref, source)?.rows ?? [];
}

function onlyReordered(before: Surface, after: Surface) {
  const { layout, ...original } = before;
  const { layout: next, ...updated } = after;
  if (layout.length !== next.length || !next.some((item, i) => item.id !== layout[i].id)) return false;
  const parents = new Map(layout.map(item => [item.id, item.parent]));
  return next.every(item => parents.has(item.id) && parents.get(item.id) === item.parent) &&
    JSON.stringify(original) === JSON.stringify(updated);
}

export function catalogDraft(initial: Surface, changed?: (ops: CatalogOp[]) => void) {
  const layout = signal(initial.layout);
  const inputs = signal(initial.inputs);
  const preview = signal<Preview | null>(null);
  const busy = signal(false);
  const dirty = signal(false);
  let ops: CatalogOp[] = [];
  let previous = initial;
  const invalidate = () => { if (preview()) preview.set(null); };
  function move(positions: Placement[], op: Extract<CatalogOp, { op: "move_component" }>) {
    const next = positions.filter(x => x.id !== op.id);
    next.splice(op.index, 0, { id: op.id, parent: op.parent });
    return next;
  }
  function stage(op: CatalogOp) {
    invalidate();
    if (op.op === "set_input") {
      inputs.set({ ...inputs(), [op.id]: op.value });
      ops = ops.filter(x => x.op !== "set_input" || x.id !== op.id);
    } else if (op.op === "move_component") {
      layout.set(move(layout(), op));
    }
    ops = [...ops, op];
    dirty.set(true);
    changed?.(ops);
  }
  const canConfirm = () => !!preview() && !busy() && !dirty();
  return { layout, inputs, preview, busy, dirty, canConfirm, invalidate, stage,
    input(id: string, value: string) { stage({ op: "set_input", id, value }); },
    restore(surface: Surface, pending: CatalogOp[] = []) {
      invalidate();
      const prior = previous;
      previous = surface;
      ops = pending;
      if (pending.length) {
        const oldTypes = new Map(prior.components.map(c => [c.id, c.type]));
        const types = new Map(surface.components.map(c => [c.id, c.type]));
        ops = pending.filter(op => op.op !== "set_input" ||
          (oldTypes.get(op.id) === types.get(op.id) && (types.get(op.id) === "input" || types.get(op.id) === "design_selection")));
        if (ops.length !== pending.length) changed?.(ops);
      }
      const values = { ...surface.inputs };
      let positions = surface.layout;
      for (const op of ops) {
        if (op.op === "set_input") Object.defineProperty(values, op.id, { value: op.value, enumerable: true, configurable: true });
        if (op.op === "move_component") positions = move(positions, op);
      }
      dirty.set(!!ops.length); inputs.set(values); layout.set(positions);
    },
    review(value: Preview) { if (!dirty() && !busy()) preview.set(value); },
    async confirm(check: () => Promise<Preview>, dispatch: (p: Preview) => Promise<void>) {
      const seen = preview();
      if (!seen || !canConfirm()) return;
      busy.set(true);
      try {
        const current = await check();
        if (seen !== preview() || JSON.stringify(current) !== JSON.stringify(seen)) throw new Error("stale catalog confirmation");
        invalidate();
        await dispatch(current);
      } finally { invalidate(); busy.set(false); }
    },
  };
}

type Draft = ReturnType<typeof catalogDraft>;
export function CatalogView(props: CatalogControls & { t: Translator; surface: Surface; readOnly: boolean; sources: CatalogRead["sources"] }) {
  return <WorkspaceComposition t={props.t} surface={props.surface} sources={props.sources} readOnly={props.readOnly} controls={props} />;
}

export function catalogMemory(sdk: PanelSdk, session: string, project: string | undefined, id: string) {
  const { endpoint, subject } = sdk.connection();
  return sdk.sheetMemory?.(session, JSON.stringify(["surface", endpoint, subject, project, id]));
}

export type CompositionOrigin = { key: Key; unavailable(revision?: string): void };
export type ApplicationSession = { key: string; instance?: string };
export function applicationGrant(sdk: PanelSdk, project: string | undefined, session: string, chat?: ApplicationSession | null) {
  if (!applicationsAvailable(sdk)) return null;
  if (!chat || chat.key !== session) return undefined;
  const { subject, endpoint } = sdk.connection();
  return JSON.stringify([endpoint, subject, sdk.generation, project, sdk.workspaceGeneration(), sdk.catalogGrantGeneration(), session, chat.instance]);
}
type Directory = { keys: Key[]; session_instance?: string };
export type ApplicationRead = { directory: Directory; summary: Summary; instance: string; grant: string };
export async function readApplication(sdk: PanelSdk, session: string, instance: string, target: ApplicationSelection,
  grant: string, history: string | undefined, current: () => boolean): Promise<ApplicationRead | null> {
  const directory = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as Directory;
  if (!current() || !Array.isArray(directory.keys) || (directory.session_instance === undefined ? history : directory.session_instance) !== instance) return null;
  const [summary] = await readApplications(sdk, { session, instance }, { kind: "exact", ...target });
  return summary && current() ? { directory, summary, instance, grant } : null;
}
type PanelProps = {
  applicationSession(): ApplicationSession | null;
  initialApplication?: ApplicationRead;
  navigationRevision?(): number;
  applicationLoaded?(instance: string, selection: ApplicationSelection | "unavailable" | null): void;
  timeFeedback?(instance: string): SourceFeedback | undefined;
  feedback?(feedback: SelectionFeedback): void; reviewInstance?(): string | undefined; splitAt(width: number): boolean; openResult(link: ResultLink & { composition: CompositionOrigin }): void; setTitle?(read: () => string): void; interact?(): void; catalog?: CatalogRead; project?: string; t: Translator; sdk: PanelSdk; session: string; id?: string; open(key: Key): void; directory(): void;
  modelOverride(): CatalogSend["model_override"];
  agentBinding?(): CatalogSend["binding"];
  send(request: CatalogSend, recovery: boolean): Promise<string> };
export function CatalogPanel(props: PanelProps) {
  const { sdk, session } = props;
  const keys = signal<Key[]>([]);
  const message = signal<MessageRef | string>({ key: "chat.panel.catalog_loading", args: undefined });
  const connection = sdk.connectionScope();
  const application = signal<{ selection: ApplicationSelection | null } | null>(null);
  const surfaceId = computed(() => props.id);
  const browsing = computed(() => application() !== null);
  const directory = signal<{ grant: string; instance: string } | null>(null);
  const update = signal(0);
  // null keeps legacy forms available. undefined waits for authoritative chat history.
  const grant = computed(() => {
    if (surfaceId() || connection !== sdk.connectionScope()) return null;
    return applicationGrant(sdk, props.project, session, props.applicationSession());
  });
  const context = () => {
    const entry = directory();
    return entry && entry.grant === grant() ? { session, instance: entry.instance } : null;
  };
  let initial = props.initialApplication;
  let seed: Summary | undefined;
  let request = 0;
  // Keep the last authorized identity during manual refresh, without keeping the entry open.
  let listedInstance: string | undefined;
  let revokedInstance: string | undefined;
  cleanup(() => { ++request; });
  async function list(owner = grant()) {
    const read = ++request;
    directory.set(null);
    if (owner === undefined) return;
    try {
      const opened = initial?.grant === owner ? initial : undefined;
      initial = undefined;
      const result = opened?.directory ?? await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as Directory;
      if (read !== request || grant() !== owner) return;
      const history = props.applicationSession()?.instance;
      const instance = result.session_instance === undefined ? history : result.session_instance;
      if ((validApplicationInstance(history) && validApplicationInstance(result.session_instance) && history !== result.session_instance) ||
          (revokedInstance && instance === revokedInstance)) {
        keys.set([]);
        message.set({ key: "chat.panel.catalog_unavailable", args: undefined });
        return;
      }
      keys.set(result.keys.filter(k => k.kind === "surface" && k.session === session));
      message.set(keys().length ? { key: "chat.panel.catalog_open", args: undefined } : { key: "chat.panel.catalog_start", args: undefined });
      if (owner && validApplicationInstance(instance) && (history === undefined || history === instance)) {
        listedInstance = instance;
        if (opened && opened.instance === instance) {
          seed = opened.summary;
          application.set({ selection: { id: seed.id, revision: seed.revision } });
        }
        directory.set({ grant: owner, instance });
      }
    } catch {
      if (read !== request) return;
      keys.set([]);
      message.set({ key: "chat.panel.catalog_unavailable", args: undefined });
    }
  }
  function leaveApplication() {
    if (listedInstance && application()?.selection) props.applicationLoaded?.(listedInstance, null);
    seed = undefined;
  }
  function resetDirectory(owner: ReturnType<typeof grant>, id = props.id) {
    leaveApplication();
    listedInstance = undefined;
    application.set(null);
    keys.set([]);
    message.set({ key: "chat.panel.catalog_loading", args: undefined });
    if (!id && sdk.active() && connection === sdk.connectionScope()) void list(owner);
    else ++request;
  }
  effect(() => {
    const owner = grant(), id = surfaceId();
    const stop = owner ? sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { kind?: string; session_key?: string; session_instance?: string };
      if (topic !== "workbench.changed" || event?.kind !== "application" || event.session_key !== session ||
          !validApplicationInstance(event.session_instance) || grant() !== owner) return;
      const instance = listedInstance ?? props.applicationSession()?.instance;
      if (event.session_instance === instance) {
        if (browsing() && context()) update.update(value => value + 1);
        return;
      }
      // Even the first directory read can predate a replacement. Never authorize from the event.
      if (instance) revokedInstance = instance;
      resetDirectory(owner);
    }) : undefined;
    untracked(() => resetDirectory(owner, id));
    return stop;
  });
  return <If when={browsing() && context()} else={<Scroll scrollbar class="flex-1 min-h-0" onScroll={({ offset }) => { if (offset.y) props.interact?.(); }}><View class="gap-2 p-2">
    <If when={!props.id}><Text class="text-foreground">{resolveMessage(props.t, message())}</Text>
      <PanelAction label={props.t("chat.panel.catalog_refresh")} onPress={() => void list()} />
      <If when={context()}><PanelAction label={props.t("workbench.application.title")} onPress={() => {
        if (context()) { props.interact?.(); application.set({ selection: null }); }
      }} /></If>
      <Each of={keys()} key={key => key.id}>{key => <PanelAction label={key().id} onPress={() => props.open(key())} />}</Each>
    </If>
    <Each of={props.id ? [props.id] : []} key={id => id}>{id => {
      const instance = catalogMemory(sdk, session, props.project, id())?.evidenceInstance;
      const grant = instance && sdk.catalogGrantGeneration();
      const authorized = () => !instance || (instance === props.reviewInstance?.() && grant === sdk.catalogGrantGeneration());
      return <If when={authorized()} else={<View class="gap-2">
        <PanelAction label={props.t("chat.panel.catalog_back")} onPress={() => props.directory()} />
        <Text class="text-foreground">{props.t("chat.panel.evidence_missing")}</Text>
      </View>}><CatalogEditor panel={props} id={id()} evidenceInstance={instance} authorized={authorized} /></If>;
    }}</Each>
  </View></Scroll>}>
    <PanelAction label={props.t("chat.panel.catalog_back")} onPress={() => { leaveApplication(); application.set(null); }} />
    <ApplicationView navigationRevision={props.navigationRevision} initial={seed} confirmed={selection => {
      const owner = context();
      if (owner) props.applicationLoaded?.(owner.instance, selection ?? "unavailable");
    }} sdk={sdk} t={props.t} context={context} update={update} selection={() => application()?.selection ?? null}
      select={selection => { leaveApplication(); props.interact?.(); application.set({ selection }); }} />
  </If>;
}

function CatalogEditor(props: { panel: PanelProps; id: string; evidenceInstance?: string; authorized(): boolean }) {
  const { sdk, session } = props.panel;
  const key: Key = { session, kind: "surface", id: props.id };
  const generation = sdk.workspaceGeneration();
  const { subject, endpoint } = sdk.connection();
  const connection = sdk.connectionScope(), project = props.panel.project;
  const state = signal<CatalogRead | null>(null);
  const title = () => props.panel.t("chat.panel.catalog_version", { id: key.id, revision: String(state()?.document.revision ?? "…") });
  props.panel.setTitle?.(title);
  const draft = signal<Draft | null>(null);
  const message = signal<MessageRef | string>({ key: "chat.panel.catalog_loading", args: undefined });
  const conflict = signal(false);
  const pending = signal(false);
  const attempt = signal<CatalogSend | undefined>(undefined);
  const unknown = () => !!attempt() && sdk.chatSendUnknown(session, attempt()?.idempotency_key);
  const sending = signal(false);
  const owner = {};
  let memory: SheetMemory | undefined;
  let closed = false, sequence = 0;
  let candidate: { instance: string; revision: string; targets: Map<string, Change> } | undefined;
  function deferTarget(event: Change) {
    // The next instance check covers unversioned events, even after a manual retry.
    if (!candidate || !isRevision(event.revision)) return;
    const id = JSON.stringify([event.kind, event.id]);
    if (!covers(candidate.targets.get(id)?.revision, event.revision)) candidate.targets.set(id, event);
  }
  const invalidSources = new Map<string, { version?: Change; check?: Change }>();
  function invalidateSource(id: string, event: Change) {
    const prior = invalidSources.get(id) ?? {};
    if (!isRevision(event.revision)) prior.check = event;
    else if (!covers(prior.version?.revision, event.revision)) prior.version = event;
    invalidSources.set(id, prior);
  }
  let frame: number | undefined;
  const scheduled: Change[] = [];
  const evidenceInstance = props.evidenceInstance;
  const current = () => props.authorized() && (!evidenceInstance || reviewAllowed(sdk, session)) &&
    !closed && project === props.panel.project && connection === sdk.connectionScope() && sdk.active() && sdk.workspaceGeneration() === generation && !!subject &&
    sdk.connection().state === "connected" && sdk.connection().subject === subject && sdk.connection().endpoint === endpoint &&
    sdk.workspaceViews().some(v => v.id === "catalog" && v.status === "enabled" && (!v.room || v.room.sessionKey === session)) &&
    (!memory || memory.owner === owner);
  const writable = (read = state()) => current() && read?.can_edit === true && sdk.workspaceViews().some(v => v.id === "catalog" &&
    v.permissions?.includes("workbench.apply") && v.permissions.includes("workbench.review"));
  // Each surface notification requires a new instance check, even at the same revision.
  const queryAccess = signal<{ pending: boolean; instance?: string; revision?: string }>({ pending: true });
  function lineFeedback() {
    const read = state();
    const ready = () => read && read === state() && evidenceInstance && evidenceInstance === read.session_instance &&
      sdk.connection().workspace_selection_v2 === true && writable() && !queryAccess().pending &&
      !pending() && !conflict() && !unknown() && !sending() && !draft()?.dirty() && !draft()?.busy();
    if (!read || !ready() || !props.panel.feedback) return;
    return (selection: LineRange, summary: string) => {
      if (ready()) props.panel.feedback?.({ ref: { key, revision: read.document.revision, selection },
        instance: read.session_instance, summary, note: "" });
    };
  }
  function invalidateQueries(read: CatalogRead | null, event?: Change) {
    queryAccess.update(access => {
      const instance = read?.session_instance ?? access.instance;
      let revision = access.instance === instance ? access.revision : undefined;
      if (read && !covers(revision, read.document.revision)) revision = read.document.revision;
      if (isRevision(event?.revision) && !covers(revision, event.revision)) revision = event.revision;
      return { pending: true, instance, revision };
    });
  }
  function clear() {
    invalidateQueries(state());
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined; scheduled.length = 0; invalidSources.clear(); candidate = undefined;
    ++sequence; draft()?.invalidate(); draft.set(null); state.set(null);
    conflict.set(false); pending.set(false); attempt.set(undefined);
  }
  const tradeAvailable = () => current() && sdk.workspaceViews().some(v => v.id === "trade" && v.status === "enabled" && (!v.room || v.room.sessionKey === session));
  function timeFeedback(): CatalogControls["timeFeedback"] {
    const read = state(), access = queryAccess();
    const feedback = read?.session_instance && props.panel.timeFeedback?.(read.session_instance);
    if (!feedback || !read || access.pending || !tradeAvailable()) return;
    return (ref, selection, selected) => {
      const body = read.document.body;
      if (ref.key.kind !== "simulation" || ref.key.session !== session || !ref.key.id.trim() ||
          !isRevision(ref.revision) || ref.revision === "0" || body.kind !== "surface" || body.catalog_version !== 2) return;
      const references = body.references.filter(r => r.id === ref.id), sources = read.sources.filter(s => s.id === ref.id);
      if (references.length !== 1 || sources.length !== 1) return;
      const current = () => read === state() && access === queryAccess() && tradeAvailable() && selected() && body.complete &&
        references[0].available && !!currentSource(ref, references[0]) && sources[0].available !== false && !!currentSource(ref, sources[0]);
      if (!current()) return;
      return () => feedback({ key: { ...ref.key, kind: "simulation" }, revision: ref.revision, selection },
        `${props.panel.t("chat.panel.feedback_simulation")} · ${selection.symbol} · ${selection.start}–${selection.end} · v${ref.revision}`, current);
    };
  }
  const readRisk: ReadRisk = async (ref, query) => {
    const read = state();
    const access = queryAccess();
    function authorized(projection: Projection) {
      const body = projection.document.body;
      return body.kind === "surface" && body.catalog_version === 2 && body.complete &&
        body.components.some(c => c.id === query.component && c.type === "embed" && c.role === "risk_table" && c.reference === ref.id) &&
        body.references.some(r => r.id === ref.id && r.available && currentSource(ref, r)) &&
        currentSource(ref, projection.sources.find(source => source.id === ref.id));
    }
    if (!read || access.pending || !tradeAvailable() || !authorized(read)) throw new InvalidProjection();
    const response = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor", query }) as Projection & {
      risk: RiskResult & { component: string; reference: string; source_key: SourceKey; source_revision: string };
    };
    const { document, session_instance, risk } = response;
    const latest = state();
    if (!tradeAvailable() || queryAccess() !== access || !latest || !authorized(latest) ||
      latest.session_instance !== read.session_instance || latest.document.revision !== read.document.revision ||
      session_instance !== read.session_instance || document.revision !== read.document.revision ||
      document.key.session !== session || document.key.kind !== key.kind || document.key.id !== key.id ||
      !authorized(response) || risk.component !== query.component ||
      risk.reference !== ref.id || !currentSource(ref, { key: risk.source_key, revision: risk.source_revision }) ||
      !Number.isSafeInteger(risk.count) || risk.count <= 0 || typeof risk.downside !== "string" || !/^\d+(\.\d+)?$/.test(risk.downside)) throw new InvalidProjection();
    return { count: risk.count, downside: risk.downside };
  };
  function sourceAvailable(ref: Reference) {
    const { kind, id } = ref.key;
    return current() && (kind === "sheet" || kind === "document") && ref.key.session === session && !!id &&
      isRevision(ref.revision) && ref.revision !== "0" && sheetAvailable(sdk, session, kind);
  }
  function openSource(ref: Reference) {
    const read = state(), access = queryAccess(), kind = ref.key.kind;
    if (!read || !read.session_instance || (kind !== "sheet" && kind !== "document")) return;
    const body = read.document.body;
    const sameAccess = () => state() === read && queryAccess() === access && !access.pending && sourceAvailable(ref) &&
      body.kind === "surface" && body.catalog_version === 2 && body.complete &&
      body.references.some(r => r.id === ref.id && r.available && currentSource(ref, r)) &&
      !!currentSource(ref, read.sources.find(source => source.id === ref.id));
    const valid = () => sameAccess() && writable() && !pending() && !conflict() && !unknown() && !sending() && !draft()?.busy() && !draft()?.dirty();
    const unavailable = (revision?: string) => {
      if (!sameAccess() || body.kind !== "surface") return;
      const change = { session_key: session, kind, id: ref.key.id, revision };
      for (const item of body.references) if (matches(item.key, change)) invalidateSource(item.id, change);
      draft()?.invalidate();
      publish(read);
    };
    if (valid()) props.panel.openResult({ composition: { key, unavailable }, instance: read.session_instance, current: valid,
      ref: { type: "object", key: { ...ref.key, kind }, revision: ref.revision } });
  }
  const sheetsAvailable = () => current() && sheetAvailable(sdk, session);
  const readCells: ReadCells = async (ref, grid, range, active) => {
    const read = state(), access = queryAccess();
    const body = read?.document.body;
    if (!read || body?.kind !== "surface" || ref.key.kind !== "sheet" || ref.key.session !== session ||
        !isRevision(ref.revision) || ref.revision === "0" || !read.session_instance || access.pending) return "catalog_access";
    const trends = body.components.filter(c => c.type === "embed" && c.role === "trend" && c.reference === ref.id);
    function authorized(projection?: Projection | null) {
      if (!projection || projection.session_instance !== read?.session_instance) return false;
      const { document, sources } = projection;
      const surface = document.body;
      if (document.key.session !== session || document.key.kind !== key.kind || document.key.id !== key.id ||
          document.revision !== read.document.revision || surface.kind !== "surface" || surface.catalog_version !== 2 || !surface.complete) return false;
      const bound = (id: string, role: string) => surface.components.some(c => c.id === id && c.type === "embed" && c.role === role && c.reference === ref.id);
      return bound(grid, "grid") && trends.length > 0 && trends.every(c => bound(c.id, "trend")) &&
        surface.references.some(r => r.id === ref.id && r.available && currentSource(ref, r)) &&
        !!currentSource(ref, sources.find(source => source.id === ref.id));
    }
    const sameAccess = () => queryAccess() === access && sheetsAvailable() && authorized(state());
    const valid = () => active() && sameAccess();
    if (!valid()) return "catalog_access";
    let querying = false;
    try {
      const sheet = await readSheet(sdk, { ...ref.key, kind: "sheet" }, "editor");
      if (!valid()) return "catalog_access";
      const axes = sheet.document.body;
      const axis = (ids: string[]) => Array.isArray(ids) && ids.every(id => typeof id === "string" && id.trim()) && new Set(ids).size === ids.length;
      if (sheet.session_instance !== read.session_instance || sheet.document.revision !== ref.revision || axes.kind !== "sheet" ||
          !axis(axes.rows) || !axis(axes.columns)) throw new InvalidProjection();
      if (!axes.rows.length || !axes.columns.length) return "trend_empty";
      if (range.last > axes.rows.length || range.column >= axes.columns.length) return "trend_invalid";
      const rows = axes.rows.slice(range.first - 1, range.last), column = axes.columns[range.column];
      const results = new Map<string, Trend>();
      querying = true;
      for (const { id: component } of trends) {
        if (!valid()) return "catalog_access";
        const query = { kind: "cells", component, source_revision: ref.revision, rows, column };
        const response = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor", query }) as Projection & {
          cells: typeof query & { reference: string; source_key: SourceKey; values: string[] };
        };
        if (!valid()) return "catalog_access";
        const { cells } = response;
        if (!authorized(response) || cells.component !== component || cells.reference !== ref.id ||
            !currentSource(ref, { key: cells.source_key, revision: cells.source_revision }) || cells.column !== column ||
            !Array.isArray(cells.rows) || cells.rows.length !== rows.length || !rows.every((id, i) => cells.rows[i] === id) ||
            !Array.isArray(cells.values) || cells.values.length !== rows.length || !cells.values.every(v => typeof v === "string")) throw new InvalidProjection();
        results.set(component, trendValues(range, cells.values));
      }
      return results;
    } catch (error) {
      const denied = error instanceof RpcError && [-32008, -32009, -32601].includes(error.code);
      if (!sameAccess() || (!denied && !active())) return "catalog_access";
      if (querying && error instanceof RpcError && error.code === -32602 && error.message === "workbench size limit exceeded") return "trend_limit";
      if (error instanceof InvalidProjection || denied) {
        if (memory?.owner === owner) memory.catalog = undefined;
        queue.dispose(); queue = createReadQueue(refresh);
        clear(); message.set({ key: "chat.panel.catalog_access", args: undefined });
      }
      return "catalog_access";
    }
  };
  let reviewEpoch = 0;
  let seed = props.panel.catalog;
  if (seed?.consumed || seed?.connection !== connection || seed.generation !== generation || seed.subject !== subject || seed.endpoint !== endpoint ||
    seed.document.key.session !== session || seed.document.key.id !== key.id) seed = undefined;
  if (seed) seed.consumed = true;
  const root = { session_key: session, kind: key.kind, id: key.id };
  let queue = createReadQueue(refresh);
  let afterLoad: MessageRef | undefined;
  function load(notice?: MessageRef) {
    ++reviewEpoch;
    draft()?.invalidate();
    afterLoad = notice;
    queue.push(root);
  }
  function relevant(read: CatalogRead, event: Change) {
    const body = read.document.body;
    return matches(key, event) || (body.kind === "surface" && body.references.some(ref => matches(ref.key, event)));
  }
  function hideInvalidSources(read: CatalogRead) {
    const { body } = read.document;
    if (!invalidSources.size || body.kind !== "surface") return read;
    const references = body.references.map(ref => invalidSources.has(ref.id) ? { ...ref, available: false } : ref);
    return { ...read, document: { ...read.document, body: { ...body, references } },
      sources: read.sources.filter(source => !invalidSources.has(source.id)) };
  }
  function validMoves(read: CatalogRead, ops: CatalogOp[]) {
    const body = read.document.body;
    if (body.kind !== "surface" || !ops.some(op => op.op === "move_component")) return ops;
    const index = indexComposition(body, read.sources);
    return ops.filter(op => op.op !== "move_component" || index.canMove(op.id));
  }
  function publish(read: CatalogRead) {
    const visible = hideInvalidSources(read);
    state.set(visible);
    const local = memory?.catalog;
    // Never change the payload of an outstanding idempotent request.
    if (!local || local.pending || visible.document.body.kind !== "surface") return;
    const ops = validMoves(visible, local.ops);
    if (ops.length !== local.ops.length) {
      local.ops = ops;
      return { body: visible.document.body, ops };
    }
  }
  function notify(event: Change) {
    const read = state();
    if (!current()) return;
    if (!read) {
      if (matches(key, event) && queryAccess().instance) invalidateQueries(null, event);
      return deferTarget(event);
    }
    if (!relevant(read, event)) return;
    const body = read.document.body;
    ++reviewEpoch;
    draft()?.invalidate();
    if (matches(key, event)) {
      invalidateQueries(read, event);
    } else if (body.kind === "surface") {
      for (const ref of body.references) if (matches(ref.key, event) && !covers(ref.revision, event.revision)) {
        invalidateSource(ref.id, event);
      }
      const pruned = publish(read);
      if (pruned && !conflict()) draft()?.restore(pruned.body, pruned.ops);
    }
    scheduled.push(event);
    frame ??= requestAnimationFrame(() => {
      frame = undefined;
      if (current()) for (const change of scheduled) {
        queue.push(change);
        // Surface notifications carry no instance identity, even at the same revision.
        if (matches(key, change)) queue.push(root);
      }
      scheduled.length = 0;
    });
  }
  cleanup(watch(sdk, key, notify));
  cleanup(() => { closed = true; queue.dispose(); clear(); });
  async function refresh(changes: readonly Change[]): Promise<readonly Change[]> {
    const token = ++sequence;
    if (!current()) return [];
    try {
      const access = queryAccess();
      const initial = seed;
      seed = undefined;
      const checks = new Map([...invalidSources].map(([id, source]) => [id, source.check]));
      const read = initial ?? await readCatalog(sdk, key, project);
      if (token !== sequence || !current()) return [];
      const { revision, body } = read.document;
      const previous = state();
      if (previous && previous.session_instance !== read.session_instance) {
        queue.dispose(); queue = createReadQueue(refresh);
        clear(); memory = undefined; load(); return [];
      }
      const seen: Change[] = [{ ...root, revision }];
      const sources = new Map(read.sources.map(source => [source.id, source]));
      if (body.kind === "surface") for (const ref of body.references) {
        const source = currentSource(ref, sources.get(ref.id));
        if (source) {
          seen.push({ session_key: source.key.session, kind: source.key.kind, id: source.key.id, revision: source.revision });
        }
      }
      // A candidate is never displayed. Resolve dependencies only against the confirmed instance.
      const prior = candidate?.instance === read.session_instance ? candidate : undefined;
      if (!previous && read.changes.some(event => matches(key, event))) {
        const stalled = candidate && (!prior || covers(prior.revision, revision));
        candidate = { instance: read.session_instance, revision, targets: prior?.targets ?? new Map() };
        for (const event of read.changes) deferTarget(event);
        if (stalled) {
          message.set({ key: "chat.panel.catalog_access", args: undefined });
        } else queue.push(root);
        return seen;
      }
      // Clearing the editor must not let a stale retry reauthorize the same instance.
      if (!previous && access.instance === read.session_instance && !covers(revision, access.revision)) {
        message.set({ key: "chat.panel.catalog_access", args: undefined });
        return seen;
      }
      candidate = undefined;
      const deferred = prior?.targets.values() ?? [];
      for (const event of [...deferred, ...read.changes]) {
        if (previous && relevant(previous, event)) continue;
        if (!relevant(read, event) || coveredBy(seen, event)) continue;
        if (body.kind === "surface") for (const ref of body.references) {
          if (matches(ref.key, event)) invalidateSource(ref.id, event);
        }
        queue.push(event);
      }
      read.changes.length = 0;
      for (const [id, source] of invalidSources) {
        if (source.version && (!relevant(read, source.version) || coveredBy(seen, source.version))) source.version = undefined;
        if (source.check && (!relevant(read, source.check) || checks.get(id) === source.check)) source.check = undefined;
        if (!source.version && !source.check) invalidSources.delete(id);
      }
      const behind = changes.some(change => matches(key, change) && isRevision(change.revision) && !covers(revision, change.revision));
      const priorBody = previous?.document.body;
      const stalledSource = priorBody?.kind === "surface" && priorBody.references.some(ref => {
        if (!invalidSources.get(ref.id)?.version || !changes.some(change => matches(ref.key, change))) return false;
        const actual = seen.find(item => matches(ref.key, item))?.revision;
        return !isRevision(actual) || covers(ref.revision, actual);
      });
      if (previous && (!covers(revision, previous.document.revision) || (behind && revision === previous.document.revision))) {
        message.set({ key: "chat.panel.catalog_access", args: undefined });
        return seen;
      }
      const slot: SheetMemory = memory = catalogMemory(sdk, session, project, key.id) ?? { staged: [] };
      slot.owner = owner;
      slot.view = "catalog";
      if (!writable(read) || slot.instance !== read.session_instance) slot.catalog = undefined;
      slot.instance = read.session_instance;
      if (slot.catalog?.pending) {
        const request_id = slot.catalog.pending;
        const receipt = await sdk.invokeOnConnection("workbench.receipt", { key, request_id }) as { request_id: string; revision: string } | null;
        if (token !== sequence || !current()) return [];
        if (receipt?.request_id === request_id) {
          slot.catalog = { revision, ops: [], unknownSend: slot.catalog.unknownSend };
          if (receipt.revision !== revision) { load(); return seen; }
        }
      }
      const local = slot.catalog ??= { revision, ops: [] };
      const editing = draft();
      // A confirmed layout-only revision cannot overwrite any of these input fields.
      if (!local.ops.length || (previous && previous.document.revision === local.revision && revision !== local.revision &&
        writable(previous) && writable(read) && editing && !editing.busy() && !editing.preview() &&
        !pending() && !local.pending && !local.unknownSend && !sending() && !conflict() && !invalidSources.size &&
        local.ops.every(op => op.op === "set_input") && priorBody?.kind === "surface" && body.kind === "surface" &&
        body.references.every(ref => currentSource(ref, sources.get(ref.id))) && onlyReordered(priorBody, body))) {
        local.revision = revision;
      }
      batch(() => {
        pending.set(!!local.pending); attempt.set(local.unknownSend);
        conflict.set(local.revision !== revision);
        publish(read);
        if (access.pending && queryAccess() === access && (access.instance !== read.session_instance || covers(revision, access.revision))) {
          queryAccess.set({ pending: false });
        }
        if (body.kind !== "surface" || (body.catalog_version !== 1 && body.catalog_version !== 2)) {
          draft.set(null);
          message.set({ key: "chat.panel.catalog_unsupported", args: { version: String(body.catalog_version) } });
          return;
        }
        const editor = draft() ?? catalogDraft(body, ops => { if (ops.length) props.panel.interact?.(); if (memory?.catalog) memory.catalog.ops = ops; });
        editor.restore(body, conflict() ? [] : local.ops);
        draft.set(editor);
        message.set(conflict() ? { key: "chat.panel.catalog_conflict", args: undefined } : pending() ? { key: "chat.panel.catalog_save_unknown", args: undefined } :
          afterLoad ?? (stalledSource ? { key: "chat.panel.catalog_access", args: undefined } : ""));
        afterLoad = undefined;
      });
      return seen;
    } catch (error) {
      if (token !== sequence || !current()) return [];
      if (error instanceof InvalidProjection || (error instanceof RpcError && [-32008, -32009, -32601].includes(error.code))) {
        if (memory?.owner === owner) memory.catalog = undefined;
        queue.dispose(); queue = createReadQueue(refresh);
        clear();
      }
      message.set({ key: evidenceInstance ? "chat.panel.evidence_missing" : "chat.panel.catalog_access", args: undefined });
      throw error;
    }
  }
  load();
  effect(() => {
    if (!current()) { queue.dispose(); clear(); message.set({ key: evidenceInstance ? "chat.panel.evidence_missing" : "chat.panel.catalog_changed", args: undefined }); }
    else if (!writable()) draft()?.invalidate();
  });
  function invalidMove() {
    const read = state(), ops = memory?.catalog?.ops;
    return !!read && !!ops && validMoves(read, ops).length !== ops.length;
  }
  async function save() {
    const editor = draft(), read = state(), local = memory?.catalog;
    if (!editor || !read || !local || !writable() || conflict() || !local.ops.length || editor.busy() || invalidMove()) return;
    editor.invalidate(); editor.busy.set(true);
    const request_id = local.pending ??= newIdempotencyKey();
    pending.set(true);
    try {
      const edit = { key, request_id, base_revision: local.revision, ops: local.ops };
      const receipt = await sdk.invokeOnConnection("workbench.apply", { edit, session_instance: read.session_instance, ...(evidenceInstance ? { evidence: true } : {}) }) as { request_id: string };
      if (!current() || memory?.catalog !== local || editor !== draft()) return;
      if (receipt.request_id !== request_id) throw new Error();
      local.pending = undefined; local.ops = [];
      if (current()) load();
    } catch (error) {
      if (!current() || memory?.catalog !== local || editor !== draft()) return;
      if (error instanceof RpcError && error.code !== HOST_UNAVAILABLE) {
        local.pending = undefined;
        local.ops = local.ops.filter(op => op.op !== "refresh_reference");
        load({ key: "chat.panel.catalog_denied", args: undefined });
      } else message.set({ key: "chat.panel.catalog_receipt", args: undefined });
    } finally { editor.busy.set(false); }
  }
  async function check(button_id: string): Promise<Preview> {
    const epoch = reviewEpoch;
    const read = state();
    if (!read || !writable() || pending() || conflict() || unknown()) throw new Error();
    const result = await sdk.invokeOnConnection("workbench.review", { key, button_id, revision: read.document.revision,
      session_instance: read.session_instance }) as CatalogReview;
    const p = result.preview;
    if (epoch !== reviewEpoch || state() !== read || !writable() || result.session_instance !== read.session_instance || !result.generation ||
      result.key?.session !== session || result.key.kind !== "surface" || result.key.id !== key.id || !result.message ||
      p.revision !== read.document.revision || p.button_id !== button_id ||
      !(p.action === "save_inputs" && p.recipient === key.id || p.action === "send_to_chat" && p.recipient === session)) throw new Error();
    return { ...p, review: result };
  }
  async function review(editor: Draft, id: string) {
    if (editor.busy() || editor.dirty()) return;
    editor.invalidate(); editor.busy.set(true);
    try { const result = await check(id); editor.busy.set(false); editor.review(result); }
    catch { load({ key: "chat.panel.catalog_check_failed", args: undefined }); }
    finally { editor.busy.set(false); }
  }
  async function dispatch(request: CatalogSend, recovery: boolean) {
    const local = memory?.catalog;
    if (!local || !writable() || sending() || sdk.chatSendPending(session) ||
      request.catalog_submission.review.session_instance !== state()?.session_instance) return;
    local.unknownSend = request;
    attempt.set(request); sending.set(true);
    try {
      const result = await props.panel.send(request, recovery);
      if (!current() || memory?.catalog !== local || local.unknownSend !== request) return;
      if (sdk.chatSendUnknown(session, request.idempotency_key)) {
        if (recovery) message.set({ key: "chat.panel.catalog_missing", args: undefined });
        return;
      }
      local.unknownSend = undefined; attempt.set(undefined);
      message.set(result === "sent" ? { key: "chat.panel.catalog_sent", args: undefined } : { key: "chat.panel.catalog_not_sent", args: undefined });
    } finally { sending.set(false); }
  }
  function allowNew() {
    const send = attempt();
    if (!send || !unknown() || sdk.chatSendPending(session)) return;
    sdk.dismissChatSendUnknown(session, send.idempotency_key);
    if (memory?.catalog?.unknownSend === send) memory.catalog.unknownSend = undefined;
    attempt.set(undefined); message.set("");
  }
  async function confirm(editor: Draft, p: Preview) {
    const model = props.panel.modelOverride();
    const binding = props.panel.agentBinding?.();
    try {
      await editor.confirm(() => check(p.button_id), async checked => {
        if (!writable() || editor !== draft() || !memory?.catalog) throw new Error();
        if (checked.action === "save_inputs") {
          if (!Object.keys(checked.fields).length) { message.set({ key: "chat.panel.catalog_no_fields", args: undefined }); return; }
          for (const [id, value] of Object.entries(checked.fields)) editor.input(id, value);
          editor.busy.set(false); await save(); return;
        }
        if (!checked.review) throw new Error();
        const request: CatalogSend = { session_key: session, idempotency_key: newIdempotencyKey(), channel: "gui:chat", stream: true,
          ...(binding && !checked.project ? { binding } : {}),
          ...(model ? { model_override: model } : {}),
          ...(checked.project ? { project_id: checked.project } : {}), message: checked.review.message,
          catalog_submission: { key, review: checked.review } };
        await dispatch(request, false);
      });
    } catch { load({ key: "chat.panel.catalog_expired", args: undefined }); }
  }
  return <View class="gap-2">
    <PanelAction label={props.panel.t("chat.panel.catalog_back")} onPress={() => props.panel.directory()} />
    <If when={!props.panel.setTitle}><Text class="text-foreground">{title()}</Text></If>
    <If when={message()}>{m => <Text class="text-foreground">{resolveMessage(props.panel.t, m())}</Text>}</If>
    <PanelAction label={props.panel.t("chat.panel.catalog_reload")} onPress={() => void load()} />
    <If when={state()?.document.body.kind === "unsupported_surface"}>
      <PanelAction label={props.panel.t("chat.panel.catalog_copy")} onPress={() => void Clipboard.writeText((state()!.document.body as Unsupported).original_document)} />
    </If>
    <If when={conflict()}>
      <PanelAction label={props.panel.t("chat.panel.catalog_copy_changes")} onPress={() => void Clipboard.writeText(JSON.stringify(memory?.catalog?.ops))} />
      <PanelAction label={props.panel.t("chat.panel.catalog_discard")} onPress={() => { if (memory?.catalog) { memory.catalog.ops = []; memory.catalog.pending = undefined; void load(); } }} />
    </If>
    <If when={sending()}><Text class="text-foreground">{props.panel.t("chat.panel.catalog_sending")}</Text></If>
    <If when={unknown() && !sending()}><Text class="text-foreground">{props.panel.t("chat.panel.catalog_send_unknown")}</Text>
      <Text class="text-foreground">{attempt()?.session_key} · {attempt()?.message}</Text>
      <PanelAction label={props.panel.t("chat.panel.catalog_query")} disabled={!writable() || sdk.chatSendPending(session)} onPress={() => { const send = attempt(); if (send && unknown()) void dispatch(send, true); }} />
      <PanelAction label={props.panel.t("chat.panel.catalog_allow")} disabled={sdk.chatSendPending(session)} onPress={allowNew} /></If>
    <If when={draft()}>{d => <View class="gap-2">
      <If when={!writable()}><Text class="text-muted-foreground">{props.panel.t("chat.panel.sheet_editor_read_only")}</Text></If>
      <CatalogView timeFeedback={timeFeedback()} lineFeedback={lineFeedback()} evidenceSession={current() && !queryAccess().pending && state()?.session_instance ? session : undefined}
        splitAt={props.panel.splitAt} sourceAvailable={sourceAvailable} openSource={queryAccess().pending ? undefined : openSource} marketVersion={JSON.stringify([state()!.session_instance, state()!.document.revision, tradeAvailable(), sourceGrant(sdk, session, "trade")])}
        sheetVersion={JSON.stringify([state()!.session_instance, key, state()!.document.revision])}
        readCells={sheetsAvailable() && !queryAccess().pending ? readCells : undefined}
        readRisk={tradeAvailable() && !queryAccess().pending ? readRisk : undefined} interact={props.panel.interact} t={props.panel.t} surface={state()!.document.body as Surface} draft={d()} sources={state()!.sources}
        readOnly={!writable() || pending() || conflict() || unknown() || sending()} onReview={id => void review(d(), id)}
        refresh={(id, revision) => { d().stage({ op: "refresh_reference", id, revision }); void save(); }} />
      <If when={d().dirty()}><PanelAction label={pending() ? props.panel.t("chat.panel.catalog_retry") : props.panel.t("chat.panel.catalog_save")} disabled={!writable() || d().busy() || invalidMove()} onPress={() => void save()} /></If>
      <If when={d().preview()}>{p => <View class="gap-2">
        <Text class="font-bold text-foreground">{p().action === "save_inputs" ? props.panel.t("chat.panel.catalog_save_to") : props.panel.t("chat.panel.catalog_send_to")} · {p().recipient}</Text>
        <Text class="text-foreground">{JSON.stringify(p().fields, null, 2)}</Text>
        <PanelAction label={props.panel.t("common.cancel")} onPress={() => d().invalidate()} />
        <PanelAction label={p().action === "save_inputs" ? props.panel.t("chat.panel.catalog_confirm_save") : props.panel.t("chat.panel.catalog_confirm_send")} disabled={!d().canConfirm() || !writable()} onPress={() => void confirm(d(), p())} />
      </View>}</If>
    </View>}</If>
  </View>;
}
