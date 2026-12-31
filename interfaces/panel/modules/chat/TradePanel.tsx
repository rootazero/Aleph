import { messageSignal, type MessageRef, type Translator } from "../../i18n";
import { cleanup, Clipboard, computed, effect, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { TradeChart, type Bar, type Line, type Viewport } from "./TradeChart";

type Key = { session: string; kind: "simulation"; id: string };
type Base = { key: Key; session_instance: string; base_revision: string; cursor: number; dataset_id: string };
type Request = Base & { command: Record<string, unknown>; request_id: string };
type Invoke = PanelSdk["invokeOnConnection"];
type Balance = { total: string; frozen: string };
type Simulation = {
  source: string; bars: Bar[]; cursor: number; playing: boolean; initial_cash: string; cash: Balance;
  positions: Record<string, Balance>;
  orders: { id: number; symbol: string; quantity: string; kind: { kind: string; limit?: string; budget?: string }; status: string }[];
  fills: { order_id: number; timestamp: Bar["timestamp"]; price: string }[];
};
type Editor = { document: { key: Key; revision: string; body: Simulation }; session_instance: string; can_edit: boolean; waiting_for_data: boolean };
export type TradeProposal = { symbol: string; quantity: string; side: "buy" | "sell"; type: "market" | "limit"; limit?: string; budget?: string };
type Card = { base: Base; order: TradeProposal };
const sample = `symbol,timestamp,open,high,low,close,volume
AAA,1700000000,8,10,7,8,100
AAA,1700000060,9,12,8,10,0
AAA,1700000120,11,12,9,10,20
BBB,1700000000,6,7,5,6,100
BBB,1700000120,7,8,6,7,30`;

export function decimal(text = "", scale = 8) {
  const [whole, fraction = ""] = text.split(".");
  if (!/^\d+(\.\d+)?$/.test(text) || fraction.length > scale || text.length > 64) return 0n;
  const value = BigInt(whole + fraction.padEnd(scale, "0"));
  return value < 2n ** 127n ? value : 0n;
}
export function budgetFor(price: string, quantity: string) {
  const product = decimal(price) * decimal(quantity);
  if (!product || product >= 2n ** 127n) return "";
  const digits = String(product).padStart(17, "0");
  return `${digits.slice(0, -16)}.${digits.slice(-16)}`.replace(/\.?0+$/, "");
}
export function prepare(base: Base, order: TradeProposal): Card {
  return { base: { ...base, key: { ...base.key } }, order: { ...order } };
}
function current(a: Base, b: Base) {
  return a.key.id === b.key.id && a.key.session === b.key.session && a.session_instance === b.session_instance &&
    a.dataset_id === b.dataset_id && a.cursor === b.cursor && a.base_revision === b.base_revision;
}
function valid(order: TradeProposal) {
  return !!decimal(order.quantity) && (order.type === "limit" ? !!decimal(order.limit) : order.side === "sell" || !!decimal(order.budget, 16));
}
export function confirm(card: Card, live: Base, submit: (request: Request) => void) {
  if (!current(card.base, live) || !valid(card.order)) return false;
  const { symbol, quantity, type, side, limit, budget } = card.order;
  const kind = type === "limit" ? { kind: `limit_${side}`, limit } : side === "buy" ? { kind: "market_buy", budget } : { kind: "market_sell" };
  submit({ ...card.base, request_id: newIdempotencyKey(), command: { type: "place", symbol, quantity, kind } });
  return true;
}
type Pending = Request;
type Recovery = { pending?: Pending };
type ChartState = { viewport: Viewport; lines: Line[] };
type RecordMemory = Recovery & {
  symbol?: string; charts: Map<string, ChartState>; drafts: Map<string, TradeProposal>;
};
export type TradeMemory = Recovery & {
  instance: string; initial?: string; source?: string; records: Map<string, RecordMemory>;
};

class TradeFailure extends Error {
  readonly ref: MessageRef;
  constructor(ref: MessageRef) {
    super(ref.key);
    this.ref = ref;
  }
}

async function receipt(invoke: Invoke, pending: Pending) {
  const result = await invoke("workbench.receipt", { key: pending.key, request_id: pending.request_id }) as (Pick<Request, "key" | "request_id"> & { revision: string }) | null;
  if (!result || result.request_id !== pending.request_id || result.key?.session !== pending.key.session ||
      result.key.kind !== pending.key.kind || result.key.id !== pending.key.id || !/^[1-9]\d*$/.test(result.revision)) {
    throw new TradeFailure({ key: "chat.panel.trade_receipt_pending", args: undefined });
  }
  return result;
}

export async function sendTrade(invoke: Invoke, request: Request, memory: Recovery = {}) {
  if (memory.pending) throw new TradeFailure({ key: "chat.panel.trade_check_first", args: undefined });
  const pending: Request = JSON.parse(JSON.stringify(request));
  memory.pending = pending;
  let result: unknown;
  try { result = await invoke("workbench.trade", pending); }
  catch (error) {
    const { code, data } = error as { code?: number; data?: { outcome?: string } };
    if ([-32002, -32031, -32008, -32009, -32601, -32602].includes(code ?? 0) ||
        (code === -32099 && data?.outcome === "not_executed")) {
      if (memory.pending === pending) memory.pending = undefined;
      throw error;
    }
    result = await receipt(invoke, pending);
  }
  if (memory.pending === pending) memory.pending = undefined;
  return result;
}

// Reopening only checks receipts. Explicit retries keep the original instance, payload and ID.
function recovery(t: Translator, invoke: Invoke, active: () => boolean, reload: () => Promise<void>) {
  const pending = signal<Pending | null>(null), checking = signal(false), outcome = messageSignal(t);
  const message = messageSignal(t);
  let memory: Recovery | undefined;
  function sync(next: Recovery) {
    memory = next;
    pending.set(next.pending ?? null);
    outcome.set(""); message.set("");
  }
  async function check(retry = false) {
    const owner = memory, original = pending();
    if (!owner || !original || !active() || checking()) return;
    checking.set(true);
    try {
      let conflict = false;
      try {
        if (retry) await invoke("workbench.trade", original);
        else await receipt(invoke, original);
      } catch (error) {
        if (!active() || owner !== memory || original !== pending()) return;
        // Only a retry reaches Core's revision check after the receipt lookup.
        if (!retry || (error as { code?: number })?.code !== -32031) {
          message.set(error instanceof TradeFailure ? error.ref : String(error));
          return;
        }
        conflict = true;
      }
      if (!active() || owner !== memory || original !== pending()) return;
      if (owner.pending === original) owner.pending = undefined;
      pending.set(null);
      outcome.set(conflict ? { key: "chat.panel.trade_conflict", args: undefined } : { key: "chat.panel.trade_found", args: undefined });
      await reload();
    } finally { checking.set(false); }
  }
  function Notice() {
    return <If when={pending() || outcome()}>
      <If when={pending()}>{item => <View class="gap-1">
        <Text class="text-foreground">{t("chat.panel.trade_pending", { id: String(item().request_id) })}</Text>
        <If when={message()}>{text => <Text class="text-xs text-foreground">{text()}</Text>}</If>
        <PanelAction label={t("chat.panel.trade_check")} disabled={checking()} onPress={() => void check()} />
        <PanelAction label={t("chat.panel.trade_retry")} disabled={checking()} onPress={() => void check(true)} />
      </View>}</If>
      <If when={outcome()}>{text => <Text class="text-foreground">{text()}</Text>}</If>
    </If>;
  }
  return { pending, checking, sync, check, Notice };
}

type RecordLoaded = (key: Key, instance: string, revision: string) => void;
export function TradePanel(props: { t: Translator; sdk: PanelSdk; key: string; recordId?: string; recordInstance?: string;
  onRecord: RecordLoaded; onSelectRecord(): void; onDirectory(): void; readOnly: boolean }) {
  const sdk = props.sdk, session = props.key;
  const invoke: Invoke = (method, params) => sdk.invokeOnConnection(method, params);
  const keys = signal<Key[]>([]), selected = signal<Key | null>(null), error = messageSignal(props.t);
  const initial = signal("10000"), source = signal(""), busy = signal(false);
  const instance = signal("");
  let disposed = false, generation = 0;
  let memory: TradeMemory | undefined;
  const createRecovery = recovery(props.t, invoke, () => !disposed && !props.readOnly, directory);
  const disabled = () => props.readOnly || busy() || !instance() || disposed || createRecovery.checking() || !!createRecovery.pending();
  async function directory(recordId?: string) {
    const token = ++generation;
    try {
      const result = await invoke("workbench.list", { session, presentation: "editor" }) as { session_instance: string; keys: Key[] };
      if (disposed || token !== generation) return;
      if (instance() && instance() !== result.session_instance) selected.set(null);
      if (instance() !== result.session_instance) {
        memory = sdk.tradeMemory?.(session, result.session_instance) ?? { instance: result.session_instance, records: new Map() };
        if (!props.readOnly) {
          initial.set(memory.initial ?? "10000"); source.set(memory.source ?? "");
          createRecovery.sync(memory);
          void createRecovery.check();
        }
      }
      instance.set(result.session_instance);
      const records = result.keys.filter(k => k.kind === "simulation" && k.session === session);
      keys.set(records);
      if (recordId !== undefined) {
        const match = records.find(record => record.id === recordId);
        if (match && result.session_instance && props.recordInstance === result.session_instance) selected.set(match);
        else error.set({ key: "workbench.panel.cannot_open_this_resource", args: undefined });
      }
    } catch (e) { if (!disposed) error.set(e instanceof TradeFailure ? e.ref : String(e)); }
  }
  async function create(example: boolean) {
    if (disabled() || !memory) return;
    props.onSelectRecord();
    const key: Key = { session, kind: "simulation", id: newIdempotencyKey() };
    const dataset_id = example ? "Aleph 示例" : source().trim(), initial_cash = initial(), session_instance = instance();
    busy.set(true); error.set("");
    try {
      const csv = example ? sample : await Clipboard.readText();
      if (disposed || session_instance !== instance() || props.readOnly) return;
      if (!dataset_id || !csv || !decimal(initial_cash, 16)) throw new TradeFailure({ key: "chat.panel.trade_csv_required", args: undefined });
      await sendTrade(invoke, { key, session_instance, dataset_id, cursor: 0, base_revision: "0", request_id: newIdempotencyKey(),
        command: { type: "create", csv, initial_cash } }, memory);
      if (!disposed) { createRecovery.sync(memory); await directory(); if (!disposed && instance() === session_instance) selected.set(key); }
    } catch (e) { if (!disposed) { createRecovery.sync(memory); if (!memory.pending) error.set(e instanceof TradeFailure ? e.ref : String(e)); } }
    finally { if (!disposed) busy.set(false); }
  }
  void directory(props.recordId);
  cleanup(() => {
    disposed = true;
    if (memory && !props.readOnly) { memory.initial = initial(); memory.source = source(); }
  });
  cleanup(sdk.on("workbench.changed", ({ data }) => {
    const event = data as { session_key: string; kind: string };
    if (event?.session_key === session && event.kind === "simulation" && !selected()) void directory(props.recordId);
  }));
  return <View class="flex-1 min-h-0 gap-1 p-2">
    <View class="flex-row flex-wrap items-center gap-2"><Text class="font-bold text-foreground">{props.t("chat.panel.trade_title")}</Text>
      <PanelAction label={props.t("chat.panel.trade_records")} onPress={() => selected() || props.recordId ? props.onDirectory() : void directory()} /></View>
    <If when={error()}>{msg => <Text class="text-xs text-foreground">{msg()}</Text>}</If>
    <If when={!selected()}><Scroll scrollbar class="flex-1 min-h-0"><View class="gap-2">
      <Each of={keys()} key={k => k.id}>{k => <PanelAction label={k().id} onPress={() => { props.onSelectRecord(); selected.set(k()); }} />}</Each>
      <If when={!props.readOnly}>
        <createRecovery.Notice />
        <Text class="text-foreground">{props.t("chat.panel.trade_new")}</Text>
        <PanelInput accessibilityLabel={props.t("chat.panel.trade_balance")} value={initial()} onChange={({value}) => initial.set(value)} />
        <PanelAction label={props.t("chat.panel.trade_example")} disabled={disabled()} onPress={() => void create(true)} />
        <PanelInput accessibilityLabel={props.t("chat.panel.trade_source")} placeholder={props.t("chat.panel.trade_source")} value={source()} onChange={({value}) => source.set(value)} />
        <Text class="text-xs text-muted-foreground">{props.t("chat.panel.trade_csv")}</Text>
        <PanelAction label={props.t("chat.panel.trade_import")} disabled={disabled()} onPress={() => void create(false)} />
      </If>
    </View></Scroll></If>
    <If when={selected()}>{k => <RecordView t={props.t} sdk={sdk} record={k()} instance={instance()} onRecord={props.onRecord} readOnly={props.readOnly} />}</If>
  </View>;
}

function RecordView(props: { t: Translator; sdk: PanelSdk; record: Key; instance: string; onRecord: RecordLoaded; readOnly: boolean }) {
  const { sdk, record: key, instance: session_instance } = props;
  const invoke: Invoke = (method, params) => sdk.invokeOnConnection(method, params);
  const editor = signal<Editor | null>(null), busy = signal(false), error = messageSignal(props.t);
  const card = signal<Card | null>(null), attached = signal(false);
  const symbol = signal(""), quantity = signal("1"), limit = signal(""), budget = signal<string | null>(null);
  const side = signal<TradeProposal["side"]>("buy"), type = signal<TradeProposal["type"]>("limit");
  const viewport = signal<Viewport>({ count: 32, end: null }), lines = signal<Line[]>([]);
  const body = () => editor()!.document.body;
  const bars = () => body().bars.filter(b => b.symbol === symbol());
  const marketBudget = () => budget() ?? budgetFor(bars().at(-1)?.close ?? "", quantity());
  const readOnly = computed(() => props.readOnly || !editor()?.can_edit);
  let record: RecordMemory | undefined;
  let editableRecord: RecordMemory | undefined;
  const operation = recovery(props.t, invoke, () => !disposed && !readOnly(), refresh);
  const disabled = () => disposed || busy() || readOnly() || operation.checking() || !!operation.pending();
  const base = (): Base => ({ key, session_instance, base_revision: editor()!.document.revision, cursor: body().cursor, dataset_id: body().source });
  let disposed = false, sequence = 0;
  const close = sdk.tradeViewerCloser(key.session);
  effect(() => {
    if (readOnly()) return;
    const view_id = newIdempotencyKey();
    let active = true;
    const detach = () => close(key.id, session_instance, view_id);
    const opening = invoke("workbench.trade", { key, session_instance, command: { type: "attach", view_id } });
    void opening.then(() => {
      if (active) attached.set(true);
    }, e => { if (active) error.set({ key: "chat.panel.trade_playback_failure", args: { error: String(e) } }); });
    // The attach can commit after this view disappears, even when its response is lost.
    return () => { active = false; attached.set(false); void opening.then(detach, detach); };
  });
  async function refresh() {
    const seq = ++sequence;
    try {
      const next = await invoke("workbench.get", { key, presentation: "editor" }) as Editor;
      if (disposed || seq !== sequence) return;
      if (next.session_instance !== session_instance || next.document.key.session !== key.session ||
          next.document.key.id !== key.id || next.document.key.kind !== key.kind) {
        card.set(null);
        throw new TradeFailure({ key: "chat.panel.trade_changed", args: undefined });
      }
      const sim = next.document.body;
      // Older cores send JSON numbers. A rounded timestamp cannot identify a candle.
      const unsafe = ({ timestamp }: Pick<Bar, "timestamp">) => typeof timestamp === "number" && !Number.isSafeInteger(timestamp);
      if (sim.bars.some(unsafe) || sim.fills.some(unsafe)) throw new TradeFailure({ key: "chat.panel.trade_precision", args: undefined });
      const allowed = next.can_edit && !props.readOnly;
      if (!record || allowed !== !!editableRecord) {
        if (record) save();
        else {
          const session = sdk.tradeMemory?.(key.session, session_instance);
          record = session?.records.get(key.id) ?? { charts: new Map(), drafts: new Map() };
          session?.records.set(key.id, record);
        }
        editableRecord = allowed ? record : undefined;
        if (editableRecord) operation.sync(editableRecord);
        const saved = record.symbol;
        restore(saved && Object.hasOwn(sim.positions, saved) ? saved : sim.bars[0].symbol);
      }
      editor.set(next);
      props.onRecord(key, session_instance, next.document.revision);
      if (allowed && operation.pending() && !busy()) void operation.check();
    } catch (e) { if (!disposed && seq === sequence) { editor.set(null); error.set(e instanceof TradeFailure ? e.ref : String(e)); } }
  }
  async function send(request: Request) {
    if (disabled() || !editableRecord || !current(request, base())) return;
    const owner = editableRecord;
    busy.set(true); error.set(""); card.set(null);
    try { await sendTrade(invoke, request, owner); }
    catch (e) { if (!disposed && !owner.pending) error.set(e instanceof TradeFailure ? e.ref : String(e)); }
    finally {
      if (!disposed) {
        if (owner === editableRecord) operation.sync(owner);
        await refresh();
        if (!disposed) busy.set(false);
      }
    }
  }
  function command(type: string, id?: number) {
    if (!disabled()) void send({ ...base(), request_id: newIdempotencyKey(), command: id === undefined ? { type } : { type, id } });
  }
  function save() {
    if (!record || !symbol()) return;
    record.symbol = symbol();
    record.charts.set(symbol(), { lines: lines(), viewport: viewport() });
    editableRecord?.drafts.set(symbol(), {
      symbol: symbol(), quantity: quantity(), type: type(), side: side(), limit: limit(), budget: budget() ?? undefined,
    });
  }
  function restore(next: string) {
    const chart = record?.charts.get(next), order = editableRecord?.drafts.get(next);
    symbol.set(next); limit.set(order?.limit ?? ""); budget.set(order?.budget ?? null);
    quantity.set(order?.quantity ?? "1"); type.set(order?.type ?? "limit"); side.set(order?.side ?? "buy");
    lines.set(chart?.lines ?? []); viewport.set(chart?.viewport ?? { count: 32, end: null }); card.set(null);
  }
  function choose(next: string) { save(); restore(next); }
  function preview(price: string) { type.set("limit"); limit.set(price); card.set(null); }
  async function copyDraft() {
    try { await Clipboard.writeText(JSON.stringify(proposal())); }
    catch (e) { if (!disposed) error.set(e instanceof TradeFailure ? e.ref : String(e)); }
  }
  function proposal(): TradeProposal {
    return { symbol: symbol(), quantity: quantity(), type: type(), side: side(), limit: limit(), budget: marketBudget() };
  }
  async function prefill() {
    try {
      const value = JSON.parse(await Clipboard.readText()) as TradeProposal;
      if (disabled()) return;
      if (typeof value.symbol !== "string" || !Object.hasOwn(body().positions, value.symbol) || !["buy", "sell"].includes(value.side) || !["limit", "market"].includes(value.type) ||
          typeof value.quantity !== "string" || typeof (value.limit ?? "") !== "string" || typeof (value.budget ?? "") !== "string") throw new TradeFailure({ key: "chat.panel.trade_invalid", args: undefined });
      choose(value.symbol); side.set(value.side); type.set(value.type); quantity.set(value.quantity);
      limit.set(value.limit ?? ""); budget.set(value.budget ?? null);
    } catch (e) { if (!disposed) error.set(e instanceof TradeFailure ? e.ref : { key: "chat.panel.trade_clipboard", args: { error: String(e) } }); }
  }
  cleanup(sdk.on("workbench.changed", ({ data }) => {
    const event = data as { session_key: string; kind: string; id: string };
    if (event?.session_key === key.session && event.kind === key.kind && event.id === key.id) void refresh();
  }));
  cleanup(() => { save(); disposed = true; });
  void refresh();
  return <Scroll scrollbar class="flex-1 min-h-0"><View class="gap-2">
    <If when={error()}>{msg => <Text class="text-xs text-foreground">{msg()}</Text>}</If>
    <If when={!readOnly()}><operation.Notice /></If>
    <PanelAction label={props.t("chat.panel.sheet_editor_refresh")} onPress={() => { error.set(""); void refresh(); }} />
    <If when={editor()}>{row => <View class="gap-2">
      <Text class="text-foreground">{props.t("chat.panel.trade_progress", { source: String(body().source), cursor: String(body().cursor), time: String(body().bars.at(-1)?.timestamp) })}</Text>
      <Text class="text-foreground">{props.t("chat.panel.trade_cash", { total: String(body().cash.total), frozen: String(body().cash.frozen), initial: String(body().initial_cash) })}</Text>
      <Text class="text-xs text-muted-foreground">{readOnly() ? props.t("chat.panel.trade_read_only") : ""}{row().waiting_for_data ? props.t("chat.panel.trade_waiting") : body().playing ? props.t("chat.panel.trade_playing") : props.t("chat.panel.research_pane_paused")}</Text>
      <View class="flex-row flex-wrap gap-1">
        <PanelAction label={body().playing ? props.t("chat.panel.run_pause") : props.t("chat.panel.trade_play")} disabled={disabled() || !attached() || row().waiting_for_data} onPress={() => command(body().playing ? "pause" : "play")} />
        <PanelAction label={props.t("chat.panel.trade_step")} disabled={disabled() || row().waiting_for_data || body().playing} onPress={() => command("advance")} />
        <Each of={Object.keys(body().positions)} key={s => s}>{s => <PanelAction label={s()} onPress={() => choose(s())} />}</Each>
      </View>
      <Text class="text-foreground">{props.t("chat.panel.trade_last", { symbol: String(symbol()), close: String(bars().at(-1)?.close), limit: String(limit() || "—") })}</Text>
      <Each of={[symbol()]} key={s => s}>{() => <TradeChart t={props.t} bars={bars()} viewport={viewport()} lines={lines()} limit={type() === "limit" ? limit() : ""} readOnly={disabled()}
        onViewport={next => viewport.set(next)} onLines={next => lines.set(next)} onPricePreview={preview} />}</Each>
      <If when={!readOnly()}>
        <View class="flex-row flex-wrap gap-1">
          <PanelAction label={props.t("chat.panel.trade_prefill")} onPress={() => void prefill()} />
          <PanelAction label={side() === "buy" ? props.t("chat.panel.trade_buy_toggle") : props.t("chat.panel.trade_sell_toggle")} onPress={() => { side.set(side() === "buy" ? "sell" : "buy"); card.set(null); }} />
          <PanelAction label={type() === "limit" ? props.t("chat.panel.trade_limit_toggle") : props.t("chat.panel.trade_market_toggle")} onPress={() => { type.set(type() === "limit" ? "market" : "limit"); card.set(null); }} />
        </View>
        <View class="flex-row flex-wrap gap-1">
          <PanelAction label={props.t("chat.panel.sheet_editor_copy_draft")} onPress={() => void copyDraft()} />
          <PanelAction label={props.t("chat.panel.trade_discard")} onPress={() => { save(); editableRecord?.drafts.delete(symbol()); restore(symbol()); }} />
        </View>
        <Text class="text-foreground">{props.t("chat.panel.trade_quantity")}</Text>
        <PanelInput accessibilityLabel={props.t("chat.panel.trade_quantity")} value={quantity()} onChange={({value}) => { quantity.set(value); budget.set(null); card.set(null); }} />
        <If when={type() === "limit"}><PanelInput accessibilityLabel={props.t("chat.panel.trade_limit")} placeholder={props.t("chat.panel.trade_limit")} value={limit()} onChange={({value}) => preview(value)} /></If>
        <If when={type() === "market" && side() === "buy"}>
          <Text class="text-foreground">{props.t("chat.panel.trade_budget_hint")}</Text>
          <PanelInput accessibilityLabel={props.t("chat.panel.trade_budget")} value={marketBudget()} onChange={({value}) => { budget.set(value); card.set(null); }} />
        </If>
        <PanelAction label={props.t("chat.panel.trade_review")} disabled={disabled() || !valid(proposal())} onPress={() => card.set(prepare(base(), proposal()))} />
        <If when={card()}>{c => <View class="gap-1 p-2 border border-border">
          <Text class="text-foreground">{props.t("chat.panel.trade_order", { symbol: String(c().order.symbol), side: String(c().order.side === "buy" ? props.t("chat.panel.trade_buy") : props.t("chat.panel.trade_sell")), quantity: String(c().order.quantity), price: String(c().order.type === "limit" ? props.t("chat.panel.trade_limit_value", { limit: String(c().order.limit) }) : c().order.side === "buy" ? props.t("chat.panel.trade_market_value", { budget: String(c().order.budget) }) : props.t("chat.panel.trade_market")) })}</Text>
          <Text class="text-foreground">{props.t("chat.panel.trade_version", { source: String(c().base.dataset_id), cursor: String(c().base.cursor), version: String(c().base.base_revision) })}</Text>
          <If when={!current(c().base, base())}><Text class="text-foreground">{props.t("chat.panel.trade_expired")}</Text></If>
          <PanelAction label={props.t("chat.panel.trade_confirm")} disabled={disabled() || !current(c().base, base())} onPress={() => confirm(c(), base(), req => void send(req))} />
          <PanelAction label={props.t("chat.panel.trade_cancel")} onPress={() => card.set(null)} />
        </View>}</If>
      </If>
      <Text class="font-bold text-foreground">{props.t("chat.panel.trade_positions")}</Text>
      <Each of={Object.entries(body().positions)}>{p => <Text class="text-foreground">{props.t("chat.panel.trade_position", { symbol: String(p()[0]), total: String(p()[1].total), frozen: String(p()[1].frozen) })}</Text>}</Each>
      <Each of={body().orders} key={o => o.id}>{o => <View class="gap-1">
        <Text class="text-foreground">#{o().id} {o().symbol} {o().quantity} · {o().kind.kind} {o().kind.limit ?? o().kind.budget} · {o().status}</Text>
        <If when={o().status === "pending"}><PanelAction label={props.t("chat.panel.trade_cancel_order", { id: String(o().id) })} disabled={disabled()} onPress={() => command("cancel", o().id)} /></If>
      </View>}</Each>
      <Each of={body().fills}>{f => <Text class="text-foreground">{props.t("chat.panel.trade_fill", { id: String(f().order_id), price: String(f().price), time: String(f().timestamp) })}</Text>}</Each>
    </View>}</If>
  </View></Scroll>;
}
