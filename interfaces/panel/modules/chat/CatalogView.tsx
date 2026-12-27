import { resolveMessage, type MessageRef, type Translator } from "../../i18n";
import { batch, cleanup, Clipboard, effect, Scroll, signal, Text, View } from "nsh";
import { covers, createReadQueue, isRevision, type Change } from "./workspaceReads";
import { PanelAction, PanelInput } from "../../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { TradeChart, type Viewport } from "./TradeChart";
import type { CatalogKey as Key, CatalogOp, CatalogReview, CatalogSend, SheetMemory } from "./workbenchDraft";

type SourceKey = { session: string; kind: "sheet" | "simulation"; id: string };
type Reference = { id: string; key: SourceKey; revision: string; available: boolean };
type Source = { key: SourceKey; revision: string; rows: string[][] };
type Placement = { id: string; parent?: string };
type Component = { id: string } & ({ type: "text"; text: string } | { type: "table" | "chart"; reference: string }
  | { type: "input"; label: string } | { type: "design_selection"; options: string[] }
  | { type: "button"; label: string; action: { type: "send_to_chat" | "save_inputs"; fields: string[] } });
export type Surface = { kind: "surface"; catalog_version: 1; surface_kind: "dashboard" | "form"; complete: boolean;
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
      (matches(key, event) || event.kind === "sheet" || event.kind === "simulation")) notify(event);
  });
}
class InvalidProjection extends Error {}
export async function readCatalog(sdk: PanelSdk, key: Key): Promise<CatalogRead> {
  const connection = sdk.connectionScope(), generation = sdk.workspaceGeneration();
  const { subject, endpoint } = sdk.connection();
  const changes: Change[] = [];
  const stop = watch(sdk, key, change => changes.push(change));
  try {
    const read = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor" }) as Projection;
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
  return ref.available && source?.revision === ref.revision && source.key.session === ref.key.session &&
    source.key.kind === ref.key.kind && source.key.id === ref.key.id ? source.rows : [];
}

export function catalogDraft(initial: Surface, changed?: (ops: CatalogOp[]) => void) {
  const layout = signal(initial.layout);
  const inputs = signal(initial.inputs);
  const preview = signal<Preview | null>(null);
  const busy = signal(false);
  const dirty = signal(false);
  let ops: CatalogOp[] = [];
  const invalidate = () => { if (preview()) preview.set(null); };
  function stage(op: CatalogOp) {
    invalidate();
    if (op.op === "set_input") {
      inputs.set({ ...inputs(), [op.id]: op.value });
      ops = ops.filter(x => x.op !== "set_input" || x.id !== op.id);
    } else if (op.op === "move_component") {
      const next = layout().filter(x => x.id !== op.id);
      next.splice(op.index, 0, { id: op.id, parent: op.parent });
      layout.set(next);
    }
    ops = [...ops, op];
    dirty.set(true);
    changed?.(ops);
  }
  const canConfirm = () => !!preview() && !busy() && !dirty();
  return { layout, inputs, preview, busy, dirty, canConfirm, invalidate, stage,
    input(id: string, value: string) { stage({ op: "set_input", id, value }); },
    restore(surface: Surface, pending: CatalogOp[] = []) {
      invalidate(); ops = []; dirty.set(false); inputs.set(surface.inputs); layout.set(surface.layout);
      for (const op of pending) stage(op);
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
function SourceView(props: { t: Translator; component: Extract<Component, { reference: string }>; surface: Surface; sources: CatalogRead["sources"]; readOnly: boolean; refresh(id: string, revision: string): void }) {
  const ref = () => props.surface.references.find(r => r.id === props.component.reference)!;
  const rows = () => visibleRows(ref(), props.sources.find(s => s.id === ref().id));
  const next = signal("");
  const selected = signal("");
  const series = () => rows().flatMap((row, i) => {
    const value = row.at(-1);
    if (!value?.trim() || !Number.isFinite(Number(value)) || Math.abs(Number(value)) > Number.MAX_SAFE_INTEGER) return [];
    return [{ symbol: ref().key.kind === "simulation" ? row[0] : ref().key.id, timestamp: ref().key.kind === "simulation" ? row[1] : i + 1,
      open: value, high: value, low: value, close: value, volume: "0" }];
  });
  const symbols = () => [...new Set(series().map(bar => bar.symbol))];
  const symbol = () => symbols().includes(selected()) ? selected() : symbols()[0];
  function Chart() {
    const viewport = signal<Viewport>({ end: null, count: 30 });
    return <TradeChart t={props.t} series={true} bars={series().filter(bar => bar.symbol === symbol())} viewport={viewport()} lines={[]} limit="" readOnly={true}
      onViewport={v => viewport.set(v)} onLines={() => {}} onPricePreview={() => {}} />;
  }
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{props.t("chat.panel.catalog_version", { id: String(ref().key.id), revision: String(ref().revision) })}</Text>
    <If when={!ref().available}>
      <Text class="text-foreground">{props.t("chat.panel.catalog_hidden")}</Text>
      <If when={!props.readOnly}>
        <PanelInput accessibilityLabel={props.t("chat.panel.catalog_revision")} placeholder={props.t("chat.panel.catalog_enter_version")} value={next()} onChange={({value}) => next.set(value)} />
        <PanelAction label={props.t("chat.panel.catalog_use_version")} disabled={!/^[1-9]\d*$/.test(next())} onPress={() => props.refresh(ref().id, next())} />
      </If>
    </If>
    <If when={ref().available && !rows().length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_no_data")}</Text></If>
    <If when={rows().length > 0}>
      <Text class="text-xs text-muted-foreground">{props.t("chat.panel.catalog_limit")}</Text>
      <If when={props.component.type === "chart"}>
        <Text class="text-xs text-muted-foreground">{series().length ? props.t("chat.panel.catalog_last") : props.t("chat.panel.catalog_empty_chart")}</Text>
        <If when={ref().key.kind === "simulation" && series().length > 0}>
          <Text class="text-foreground">{props.t("chat.panel.catalog_symbol", { symbol: String(symbol()) })}</Text>
          <View class="flex-row flex-wrap gap-1">
            <Each of={symbols()} key={s => s}>{s => <PanelAction label={s()} onPress={() => selected.set(s())} />}</Each>
          </View>
        </If>
        <If when={series().length > 0}>
          <Each of={[JSON.stringify([ref().key, ref().revision, symbol()])]} key={id => id}>{() => <Chart />}</Each>
        </If>
      </If>
      <If when={props.component.type === "table"}>
        <Each of={rows()}>{row => <View class="flex-row border-b border-border gap-1">
          <Each of={row()}>{cell => <Text class="flex-1 text-xs text-foreground">{cell()}</Text>}</Each>
        </View>}</Each>
      </If>
    </If>
  </View>;
}

export function CatalogView(props: { interact?(): void; t: Translator; surface: Surface; draft: Draft; readOnly: boolean; onReview(id: string): void;
  sources: CatalogRead["sources"]; refresh(id: string, revision: string): void }) {
  const draft = props.draft;
  const locked = () => props.readOnly || !props.surface.complete || draft.busy();
  const component = (id: string) => props.surface.components.find(c => c.id === id)!;
  function Item(p: { id: string }) {
    const c = component(p.id);
    switch (c.type) {
      case "text": return <Text class="text-foreground">{c.text}</Text>;
      case "input": return <View class="gap-1"><Text class="text-foreground">{c.label}</Text>
        <PanelInput accessibilityLabel={c.label} disabled={locked()} value={Object.hasOwn(draft.inputs(), c.id) ? draft.inputs()[c.id] : ""}
          onFocus={props.interact} onChange={({value}) => draft.input(c.id, value)} /></View>;
      case "design_selection": return <View class="flex-row flex-wrap gap-1">
        <Each of={c.options}>{option => <PanelAction label={(draft.inputs()[c.id] === option() ? "✓ " : "") + option()}
          disabled={locked()} onPress={() => draft.input(c.id, option())} />}</Each></View>;
      case "table": case "chart": return <SourceView t={props.t} component={c} surface={props.surface} sources={props.sources} readOnly={locked()} refresh={props.refresh} />;
      case "button": return <PanelAction label={props.t("chat.panel.catalog_review", { label: String(c.label) })} disabled={locked() || draft.dirty() || props.surface.references.some(r => !r.available)} onPress={() => props.onReview(c.id)} />;
    }
  }
  return <View class="gap-3">
    <Text class="font-bold text-foreground">{props.surface.surface_kind === "form" ? props.t("chat.panel.catalog_form") : props.t("chat.panel.catalog_dashboard")}{props.surface.complete ? "" : props.t("chat.panel.catalog_generating")}</Text>
    <If when={!draft.layout().length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_empty")}</Text></If>
    <Each of={draft.layout()} key={x => x.id}>{(item, index) => <View class="gap-1">
      <View class="flex-row items-center gap-2"><Text class="flex-1 text-xs text-muted-foreground">{item().parent ? item().parent + " / " : ""}{item().id}</Text>
        <If when={!locked()}><PanelAction label={props.t("chat.panel.catalog_up")} disabled={index() === 0} onPress={() => draft.stage({ op: "move_component", ...item(), index: index() - 1 })} />
          <PanelAction label={props.t("chat.panel.catalog_down")} disabled={index() === draft.layout().length - 1} onPress={() => draft.stage({ op: "move_component", ...item(), index: index() + 1 })} /></If>
      </View>
      <Each of={[component(item().id)]} key={c => JSON.stringify(c)}>{c => <Item id={c().id} />}</Each>
    </View>}</Each>
  </View>;
}

export function catalogMemory(sdk: PanelSdk, session: string, project: string | undefined, id: string) {
  const { endpoint, subject } = sdk.connection();
  return sdk.sheetMemory?.(session, JSON.stringify(["surface", endpoint, subject, project, id]));
}

type PanelProps = { setTitle?(read: () => string): void; interact?(): void; catalog?: CatalogRead; project?: string; t: Translator; sdk: PanelSdk; session: string; id?: string; open(key: Key): void; directory(): void;
  modelOverride(): CatalogSend["model_override"];
  agentBinding?(): CatalogSend["binding"];
  send(request: CatalogSend, recovery: boolean): Promise<string> };
export function CatalogPanel(props: PanelProps) {
  const { sdk, session } = props;
  const keys = signal<Key[]>([]);
  const message = signal<MessageRef | string>({ key: "chat.panel.catalog_loading", args: undefined });
  let closed = false;
  cleanup(() => { closed = true; });
  async function list() {
    try {
      const result = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as { keys: Key[] };
      if (closed) return;
      keys.set(result.keys.filter(k => k.kind === "surface" && k.session === session));
      message.set(keys().length ? { key: "chat.panel.catalog_open", args: undefined } : { key: "chat.panel.catalog_start", args: undefined });
    } catch { keys.set([]); message.set({ key: "chat.panel.catalog_unavailable", args: undefined }); }
  }
  effect(() => { if (!props.id) void list(); });
  return <Scroll scrollbar class="flex-1 min-h-0" onScroll={({ offset }) => { if (offset.y) props.interact?.(); }}><View class="gap-2 p-2">
    <If when={!props.id}><Text class="text-foreground">{resolveMessage(props.t, message())}</Text>
      <PanelAction label={props.t("chat.panel.catalog_refresh")} onPress={() => void list()} />
      <Each of={keys()} key={key => key.id}>{key => <PanelAction label={key().id} onPress={() => props.open(key())} />}</Each>
    </If>
    <Each of={props.id ? [props.id] : []} key={id => id}>{id => <CatalogEditor panel={props} id={id()} />}</Each>
  </View></Scroll>;
}

function CatalogEditor(props: { panel: PanelProps; id: string }) {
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
  const current = () => !closed && project === props.panel.project && connection === sdk.connectionScope() && sdk.active() && sdk.workspaceGeneration() === generation && !!subject &&
    sdk.connection().state === "connected" && sdk.connection().subject === subject && sdk.connection().endpoint === endpoint &&
    sdk.workspaceViews().some(v => v.id === "catalog" && v.status === "enabled" && (!v.room || v.room.sessionKey === session)) &&
    (!memory || memory.owner === owner);
  const writable = (read = state()) => current() && read?.can_edit === true && sdk.workspaceViews().some(v => v.id === "catalog" &&
    v.permissions?.includes("workbench.apply") && v.permissions.includes("workbench.review"));
  function clear() {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined; scheduled.length = 0; invalidSources.clear(); candidate = undefined;
    ++sequence; draft()?.invalidate(); draft.set(null); state.set(null);
    conflict.set(false); pending.set(false); attempt.set(undefined);
  }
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
  function notify(event: Change) {
    const read = state();
    if (!current()) return;
    if (!read) return deferTarget(event);
    if (!relevant(read, event)) return;
    const body = read.document.body;
    ++reviewEpoch;
    draft()?.invalidate();
    if (body.kind === "surface" && !matches(key, event)) {
      for (const ref of body.references) if (matches(ref.key, event) && !covers(ref.revision, event.revision)) {
        invalidateSource(ref.id, event);
      }
      state.set(hideInvalidSources(read));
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
      const initial = seed;
      seed = undefined;
      const checks = new Map([...invalidSources].map(([id, source]) => [id, source.check]));
      const read = initial ?? await readCatalog(sdk, key);
      if (token !== sequence || !current()) return [];
      const { revision, body } = read.document;
      const previous = state();
      if (previous && previous.session_instance !== read.session_instance) {
        queue.dispose(); queue = createReadQueue(refresh);
        clear(); memory = undefined; load(); return [];
      }
      const seen: Change[] = [{ ...root, revision }];
      if (body.kind === "surface") for (const ref of body.references) {
        const source = read.sources.find(item => item.id === ref.id);
        if (ref.available && source?.revision === ref.revision && source.key.session === ref.key.session &&
          source.key.kind === ref.key.kind && source.key.id === ref.key.id) {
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
      if (!local.ops.length) local.revision = revision;
      batch(() => {
        pending.set(!!local.pending); attempt.set(local.unknownSend);
        conflict.set(local.revision !== revision);
        state.set(hideInvalidSources(read));
        if (body.kind !== "surface" || body.catalog_version !== 1) {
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
      message.set({ key: "chat.panel.catalog_access", args: undefined });
      throw error;
    }
  }
  load();
  effect(() => {
    if (!current()) { queue.dispose(); clear(); message.set({ key: "chat.panel.catalog_changed", args: undefined }); }
    else if (!writable()) draft()?.invalidate();
  });
  async function save() {
    const editor = draft(), read = state(), local = memory?.catalog;
    if (!editor || !read || !local || !writable() || conflict() || !local.ops.length || editor.busy()) return;
    editor.invalidate(); editor.busy.set(true);
    const request_id = local.pending ??= newIdempotencyKey();
    pending.set(true);
    try {
      const edit = { key, request_id, base_revision: local.revision, ops: local.ops };
      const receipt = await sdk.invokeOnConnection("workbench.apply", { edit, session_instance: read.session_instance }) as { request_id: string };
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
      <CatalogView interact={props.panel.interact} t={props.panel.t} surface={state()!.document.body as Surface} draft={d()} sources={state()!.sources}
        readOnly={!writable() || pending() || conflict() || unknown() || sending()} onReview={id => void review(d(), id)}
        refresh={(id, revision) => { d().stage({ op: "refresh_reference", id, revision }); void save(); }} />
      <If when={d().dirty()}><PanelAction label={pending() ? props.panel.t("chat.panel.catalog_retry") : props.panel.t("chat.panel.catalog_save")} disabled={!writable() || d().busy()} onPress={() => void save()} /></If>
      <If when={d().preview()}>{p => <View class="gap-2">
        <Text class="font-bold text-foreground">{p().action === "save_inputs" ? props.panel.t("chat.panel.catalog_save_to") : props.panel.t("chat.panel.catalog_send_to")} · {p().recipient}</Text>
        <Text class="text-foreground">{JSON.stringify(p().fields, null, 2)}</Text>
        <PanelAction label={props.panel.t("common.cancel")} onPress={() => d().invalidate()} />
        <PanelAction label={p().action === "save_inputs" ? props.panel.t("chat.panel.catalog_confirm_save") : props.panel.t("chat.panel.catalog_confirm_send")} disabled={!d().canConfirm() || !writable()} onPress={() => void confirm(d(), p())} />
      </View>}</If>
    </View>}</If>
  </View>;
}
