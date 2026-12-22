import { cleanup, Clipboard, effect, Scroll, signal, Text, View } from "nsh";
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
type Read = { document: { key: Key; revision: string; body: Surface | Unsupported }; session_instance: string; can_edit: boolean; sources: (Source & { id: string })[] };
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
  const invalidate = () => preview.set(null);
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
        if (seen !== preview() || JSON.stringify(current) !== JSON.stringify(seen)) throw new Error("确认已失效，请重新核对");
        invalidate();
        await dispatch(current);
      } finally { invalidate(); busy.set(false); }
    },
  };
}

type Draft = ReturnType<typeof catalogDraft>;
function SourceView(props: { component: Extract<Component, { reference: string }>; surface: Surface; sources: Read["sources"]; readOnly: boolean; refresh(id: string, revision: string): void }) {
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
    return <TradeChart series={true} bars={series().filter(bar => bar.symbol === symbol())} viewport={viewport()} lines={[]} limit="" readOnly={true}
      onViewport={v => viewport.set(v)} onLines={() => {}} onPricePreview={() => {}} />;
  }
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{ref().key.id} · v{ref().revision}</Text>
    <If when={!ref().available}>
      <Text class="text-foreground">来源权限或版本已变化，数据已隐藏</Text>
      <If when={!props.readOnly}>
        <PanelInput accessibilityLabel="来源新版本" placeholder="输入要采用的版本号" value={next()} onChange={({value}) => next.set(value)} />
        <PanelAction label="采用指定版本" disabled={!/^[1-9]\d*$/.test(next())} onPress={() => props.refresh(ref().id, next())} />
      </If>
    </If>
    <If when={ref().available && !rows().length}><Text class="text-muted-foreground">暂无可见数据</Text></If>
    <If when={rows().length > 0}>
      <Text class="text-xs text-muted-foreground">预览最多 50 行、8 列，每格 128 字</Text>
      <If when={props.component.type === "chart"}>
        <Text class="text-xs text-muted-foreground">{series().length ? "末列数值" : "末列没有可绘制的数值"}</Text>
        <If when={ref().key.kind === "simulation" && series().length > 0}>
          <Text class="text-foreground">当前标的 {symbol()}</Text>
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

export function CatalogView(props: { surface: Surface; draft: Draft; readOnly: boolean; onReview(id: string): void;
  sources: Read["sources"]; refresh(id: string, revision: string): void }) {
  const draft = props.draft;
  const locked = () => props.readOnly || !props.surface.complete || draft.busy();
  const component = (id: string) => props.surface.components.find(c => c.id === id)!;
  function Item(p: { id: string }) {
    const c = component(p.id);
    switch (c.type) {
      case "text": return <Text class="text-foreground">{c.text}</Text>;
      case "input": return <View class="gap-1"><Text class="text-foreground">{c.label}</Text>
        <PanelInput accessibilityLabel={c.label} disabled={locked()} value={Object.hasOwn(draft.inputs(), c.id) ? draft.inputs()[c.id] : ""}
          onChange={({value}) => draft.input(c.id, value)} /></View>;
      case "design_selection": return <View class="flex-row flex-wrap gap-1">
        <Each of={c.options}>{option => <PanelAction label={(draft.inputs()[c.id] === option() ? "✓ " : "") + option()}
          disabled={locked()} onPress={() => draft.input(c.id, option())} />}</Each></View>;
      case "table": case "chart": return <SourceView component={c} surface={props.surface} sources={props.sources} readOnly={locked()} refresh={props.refresh} />;
      case "button": return <PanelAction label={"核对 · " + c.label} disabled={locked() || draft.dirty() || props.surface.references.some(r => !r.available)} onPress={() => props.onReview(c.id)} />;
    }
  }
  return <View class="gap-3">
    <Text class="font-bold text-foreground">{props.surface.surface_kind === "form" ? "表单" : "仪表盘"}{props.surface.complete ? "" : " · 生成中，暂不可操作"}</Text>
    <If when={!draft.layout().length}><Text class="text-muted-foreground">暂无内容</Text></If>
    <Each of={draft.layout()} key={x => x.id}>{(item, index) => <View class="gap-1">
      <View class="flex-row items-center gap-2"><Text class="flex-1 text-xs text-muted-foreground">{item().parent ? item().parent + " / " : ""}{item().id}</Text>
        <If when={!locked()}><PanelAction label="上移" disabled={index() === 0} onPress={() => draft.stage({ op: "move_component", ...item(), index: index() - 1 })} />
          <PanelAction label="下移" disabled={index() === draft.layout().length - 1} onPress={() => draft.stage({ op: "move_component", ...item(), index: index() + 1 })} /></If>
      </View>
      <Item id={item().id} />
    </View>}</Each>
  </View>;
}

type PanelProps = { sdk: PanelSdk; session: string; id?: string; open(key: Key): void; directory(): void;
  modelOverride(): CatalogSend["model_override"];
  agentBinding?(): CatalogSend["binding"];
  send(request: CatalogSend, recovery: boolean): Promise<string> };
export function CatalogPanel(props: PanelProps) {
  const { sdk, session } = props;
  const keys = signal<Key[]>([]);
  const message = signal("读取中…");
  let closed = false;
  cleanup(() => { closed = true; });
  async function list() {
    try {
      const result = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as { keys: Key[] };
      if (closed) return;
      keys.set(result.keys.filter(k => k.kind === "surface" && k.session === session));
      message.set(keys().length ? "打开已保存的表单或仪表盘" : "暂无内容，可在对话中请助手创建表单或仪表盘。");
    } catch { keys.set([]); message.set("目录不可用，请检查连接和权限"); }
  }
  effect(() => { if (!props.id) void list(); });
  return <Scroll scrollbar class="flex-1 min-h-0"><View class="gap-2 p-2">
    <If when={!props.id}><Text class="text-foreground">{message()}</Text>
      <PanelAction label="刷新目录" onPress={() => void list()} />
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
  const state = signal<Read | null>(null);
  const draft = signal<Draft | null>(null);
  const message = signal("读取中…");
  const conflict = signal(false);
  const pending = signal(false);
  const attempt = signal<CatalogSend | undefined>(undefined);
  const unknown = () => !!attempt() && sdk.chatSendUnknown(session, attempt()?.idempotency_key);
  const sending = signal(false);
  const owner = {};
  let memory: SheetMemory | undefined;
  let closed = false, sequence = 0;
  const current = () => !closed && sdk.active() && sdk.workspaceGeneration() === generation && !!subject &&
    sdk.connection().state === "connected" && sdk.connection().subject === subject && sdk.connection().endpoint === endpoint &&
    sdk.workspaceViews().some(v => v.id === "catalog" && v.status === "enabled" && (!v.room || v.room.sessionKey === session)) &&
    (!memory || memory.owner === owner);
  const writable = (read = state()) => current() && read?.can_edit === true && sdk.workspaceViews().some(v => v.id === "catalog" &&
    v.permissions?.includes("workbench.apply") && v.permissions.includes("workbench.review"));
  function clear() {
    ++sequence; draft()?.invalidate(); draft.set(null); state.set(null);
    conflict.set(false); pending.set(false); attempt.set(undefined);
  }
  cleanup(() => { closed = true; clear(); });
  async function load() {
    clear();
    const token = sequence;
    try {
      const read = await sdk.invokeOnConnection("workbench.get", { key, presentation: "editor" }) as Read;
      if (token !== sequence || !current()) return;
      const { key: actual, revision, body } = read.document;
      if (actual.kind !== key.kind || actual.session !== session || actual.id !== key.id || !read.session_instance || !/^[1-9]\d*$/.test(revision)) throw new Error();
      const slot = memory = sdk.sheetMemory?.(session, JSON.stringify(["surface", endpoint, subject, read.session_instance, key.id])) ?? { staged: [] };
      slot.owner = owner;
      if (!writable(read)) slot.catalog = undefined;
      if (slot.catalog?.pending) {
        const request_id = slot.catalog.pending;
        const receipt = await sdk.invokeOnConnection("workbench.receipt", { key, request_id }) as { request_id: string; revision: string } | null;
        if (token !== sequence || !current()) return;
        if (receipt?.request_id === request_id) {
          slot.catalog = { revision, ops: [], unknownSend: slot.catalog.unknownSend };
          if (receipt.revision !== revision) return void load();
        }
      }
      const local = slot.catalog ??= { revision, ops: [] };
      if (!local.ops.length) local.revision = revision;
      pending.set(!!local.pending); attempt.set(local.unknownSend);
      conflict.set(local.revision !== revision);
      state.set(read);
      if (body.kind !== "surface" || body.catalog_version !== 1) {
        message.set(`目录版本 ${body.catalog_version} 不受支持，原稿已保留。`);
        return;
      }
      const editor = catalogDraft(body, ops => { local.ops = ops; });
      if (!conflict()) editor.restore(body, local.ops);
      draft.set(editor);
      message.set(conflict() ? "版本冲突，当前显示最新内容。请先复制未保存的修改。" : pending() ? "保存结果未知，可按原请求号重试" : "");
    } catch (error) {
      if (token !== sequence) return;
      if (memory?.owner === owner && error instanceof RpcError && [-32008, -32009, -32601].includes(error.code)) {
        memory.catalog = undefined;
      }
      clear(); message.set("无法读取，请检查权限或重新连接");
    }
  }
  void load();
  const unsubscribe = sdk.on("workbench.changed", ({ data }) => {
    const event = data as { session_key: string; kind: string; id: string };
    const body = state()?.document.body;
    if (event?.session_key === session && ((event.kind === "surface" && event.id === key.id) ||
      (!body && (event.kind === "sheet" || event.kind === "simulation")) ||
      (body?.kind === "surface" && body.references.some(r => r.key.id === event.id && r.key.kind === event.kind)))) void load();
  });
  cleanup(unsubscribe);
  effect(() => {
    if (!current()) { clear(); message.set("连接或权限已变化，请重新打开"); }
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
      if (receipt.request_id !== request_id) throw new Error();
      local.pending = undefined; local.ops = [];
      if (current()) await load();
    } catch (error) {
      if (!current() || editor !== draft()) return;
      if (error instanceof RpcError && error.code !== HOST_UNAVAILABLE) {
        local.pending = undefined;
        local.ops = local.ops.filter(op => op.op !== "refresh_reference");
        await load();
        if (!conflict()) message.set("保存被拒绝，请检查版本、字段和权限");
      } else message.set("保存结果未知，请查询回执或按原请求重试");
    } finally { editor.busy.set(false); }
  }
  async function check(button_id: string): Promise<Preview> {
    const read = state();
    if (!read || !writable() || pending() || conflict() || unknown()) throw new Error();
    const result = await sdk.invokeOnConnection("workbench.review", { key, button_id, revision: read.document.revision,
      session_instance: read.session_instance }) as CatalogReview;
    const p = result.preview;
    if (state() !== read || !writable() || result.session_instance !== read.session_instance || !result.generation ||
      result.key?.session !== session || result.key.kind !== "surface" || result.key.id !== key.id || !result.message ||
      p.revision !== read.document.revision || p.button_id !== button_id ||
      !(p.action === "save_inputs" && p.recipient === key.id || p.action === "send_to_chat" && p.recipient === session)) throw new Error();
    return { ...p, review: result };
  }
  async function review(editor: Draft, id: string) {
    if (editor.busy() || editor.dirty()) return;
    editor.invalidate(); editor.busy.set(true);
    try { const result = await check(id); editor.busy.set(false); editor.review(result); }
    catch { await load(); message.set("核对失败，请检查权限和来源版本"); }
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
      if (!current() || local.unknownSend !== request) return;
      if (sdk.chatSendUnknown(session, request.idempotency_key)) {
        if (recovery) message.set("未查到原请求结果，请核对会话记录后再决定是否新提交");
        return;
      }
      local.unknownSend = undefined; attempt.set(undefined);
      message.set(result === "sent" ? "已发送到当前对话" : "未发送，请重新核对");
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
          if (!Object.keys(checked.fields).length) { message.set("没有已选择的字段，无需保存"); return; }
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
    } catch { await load(); message.set("确认已失效，请重新核对"); }
  }
  return <View class="gap-2">
    <PanelAction label="返回目录" onPress={() => props.panel.directory()} />
    <Text class="text-foreground">{key.id} · v{state()?.document.revision ?? "…"}</Text>
    <If when={message()}>{m => <Text class="text-foreground">{m()}</Text>}</If>
    <PanelAction label="重新读取" onPress={() => void load()} />
    <If when={state()?.document.body.kind === "unsupported_surface"}>
      <PanelAction label="复制原稿" onPress={() => void Clipboard.writeText((state()!.document.body as Unsupported).original_document)} />
    </If>
    <If when={conflict()}>
      <PanelAction label="复制未保存的修改" onPress={() => void Clipboard.writeText(JSON.stringify(memory?.catalog?.ops))} />
      <PanelAction label="放弃本地修改" onPress={() => { if (memory?.catalog) { memory.catalog.ops = []; memory.catalog.pending = undefined; void load(); } }} />
    </If>
    <If when={sending()}><Text class="text-foreground">正在发送…</Text></If>
    <If when={unknown() && !sending()}><Text class="text-foreground">发送结果未知，请核对会话记录，不会自动重发。</Text>
      <Text class="text-foreground">{attempt()?.session_key} · {attempt()?.message}</Text>
      <PanelAction label="查询原请求结果" disabled={!writable() || sdk.chatSendPending(session)} onPress={() => { const send = attempt(); if (send && unknown()) void dispatch(send, true); }} />
      <PanelAction label="已核对记录，允许新提交" disabled={sdk.chatSendPending(session)} onPress={allowNew} /></If>
    <If when={draft()}>{d => <View class="gap-2">
      <If when={!writable()}><Text class="text-muted-foreground">只读</Text></If>
      <CatalogView surface={state()!.document.body as Surface} draft={d()} sources={state()!.sources}
        readOnly={!writable() || pending() || conflict() || unknown() || sending()} onReview={id => void review(d(), id)}
        refresh={(id, revision) => { d().stage({ op: "refresh_reference", id, revision }); void save(); }} />
      <If when={d().dirty()}><PanelAction label={pending() ? "按原请求重试保存" : "保存输入和布局"} disabled={!writable() || d().busy()} onPress={() => void save()} /></If>
      <If when={d().preview()}>{p => <View class="gap-2">
        <Text class="font-bold text-foreground">{p().action === "save_inputs" ? "保存至原稿" : "发送至会话"} · {p().recipient}</Text>
        <Text class="text-foreground">{JSON.stringify(p().fields, null, 2)}</Text>
        <PanelAction label="取消" onPress={() => d().invalidate()} />
        <PanelAction label={p().action === "save_inputs" ? "确认保存" : "确认发送"} disabled={!d().canConfirm() || !writable()} onPress={() => void confirm(d(), p())} />
      </View>}</If>
    </View>}</If>
  </View>;
}
