import { cleanup, Clipboard, effect, keymap, signal, Scroll, Text, View } from "nsh";
import { PanelAction, PanelInput, panelInputClass } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { endExportRecovery, officeMemory, type ExportRequest, cellStyle, legacyGrid, source, type CellValue, type Op, type Mutation, readSheet, sameKey, sheetAvailable, sheetPermission, type Draft, type Grid, type ResourceKey, type SheetMemory } from "./workbenchDraft";
import { OfficeEditor } from "./OfficeEditor";
import { WorkbenchPreview } from "./WorkbenchPreview";

export function cellInput(initial: string, commit: (text: string) => void) {
  let value = initial;
  let composing = false;
  let focused = true;
  let candidate: string | undefined;
  function change(next: string) {
    if (!focused) return;
    if (composing) { candidate = next; return; }
    if (value !== next) { value = next; commit(next); }
  }
  return { change, focus(current = value) { focused = true; value = current; }, blur() { focused = composing = false; candidate = undefined; },
    composition(active: boolean) {
      if (!focused || composing === active) return;
      composing = active;
      if (!active && candidate !== undefined) { const next = candidate; candidate = undefined; change(next); }
    } };
}

function typed(text: string): CellValue {
  if (text.startsWith("'")) return text.slice(1);
  if (text.startsWith("=")) return { formula: text };
  if (/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(text)) return { number: text };
  return text;
}
function columnLabel(index: number): string {
  let result = "";
  for (let n = index + 1; n; n = Math.floor((n - 1) / 26)) result = String.fromCharCode(65 + (n - 1) % 26) + result;
  return result;
}
type Focus = { focus(): void };
type Editor = { grid: Grid; draft: Draft | ReturnType<Draft["grid"]>; readOnly: boolean; chinese?: boolean };
function Cell(props: Editor & { row: string; column: string; label: string; highlighted: boolean;
  bind(node?: Focus): void; move(key: string): void }) {
  const { draft, row, column } = props;
  let compositionBase: string | undefined;
  const restored = "input" in draft ? draft.input(row, column) : undefined;
  const editing = signal<string | undefined>(restored?.text);
  const style = () => cellStyle(props.grid, row, column);
  function operation(text: string): Op {
    const cell = { row_id: row, column_id: column };
    if (legacyGrid(props.grid)) return { ...cell, op: "set_cell", text };
    const lines = text.replace(/\r\n?/g, "\n").replace(/\n$/, "").split("\n");
    const values = lines.map(line => line.split("\t").map(typed));
    const value = values[0][0];
    return values.length === 1 && values[0].length === 1 && typeof value === "string"
      ? { ...cell, op: "set_cell", text: value } : { ...cell, op: "paste", values };
  }
  function submit(text: string, base = compositionBase) {
    if (props.readOnly || !draft.writable()) return;
    if ("forgetInput" in draft) draft.forgetInput(row, column);
    draft.stage([operation(text)], base);
    if ("flush" in draft) void draft.flush();
  }
  let base = restored?.base;
  function finish() {
    const value = editing();
    editing.set(undefined);
    if (value !== undefined) submit(value, base);
    base = undefined;
  }
  const input = cellInput(draft.text(row, column), text => {
    if (props.readOnly || !draft.writable()) return;
    if (!("flush" in draft)) { submit(text, compositionBase); return; }
    base ??= compositionBase ?? draft.document()?.revision;
    if (base) draft.rememberInput({ row, column, base, text, op: operation(text) });
    editing.set(text);
  });
  const navigating = signal(false);
  effect(() => {
    if (!navigating() || props.readOnly) return;
    const bindings = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Escape"].map(key =>
      keymap.bind(key.toLowerCase(), () => {
        if (!navigating() || props.readOnly) return;
        if (key === "Escape") { if ("forgetInput" in draft) draft.forgetInput(row, column); editing.set(undefined); base = undefined; input.focus(draft.text(row, column)); }
        else { finish(); props.move(key); }
      }, { when: "always" }));
    return () => { for (const unbind of bindings) unbind(); };
  });
  cleanup(() => { input.blur(); props.bind(); });
  return <PanelInput class={`${panelInputClass()} w-32 ${style().bold ? "font-bold" : ""} ${style().italic ? "italic" : ""} ${props.highlighted ? "bg-accent border-primary" : ""}`}
    accessibilityLabel={props.label} ref={node => props.bind(node)} selectTextOnFocus
    value={editing() ?? draft.text(row, column)} disabled={props.readOnly}
    onFocus={() => { navigating.set(true); input.focus(draft.text(row, column)); draft.select(row, column); }}
    onBlur={() => { navigating.set(false); input.blur(); compositionBase = undefined; finish(); }}
    submitBehavior="submit" onSubmit={finish} pasteBehavior="report" onPaste={({ text }) => {
      if (!text) return;
      editing.set(undefined); submit(text, base); base = undefined;
    }}
    onCompositionChange={({ composing }) => {
      navigating.set(!composing);
      if (composing) compositionBase ??= draft.document()?.revision;
      input.composition(composing);
      if (!composing) compositionBase = undefined;
    }} onChange={({ value }) => input.change(value)} />;
}

export function SheetEditor(props: Editor) {
  const { draft } = props;
  const t = (en: string, zh: string) => props.chinese ? zh : en;
  const anchor = signal<[string, string] | undefined>(undefined);
  const nodes = new Map<string, Focus>();
  const key = (row: string, column: string) => JSON.stringify([row, column]);
  const position = ([row, column]: [string, string]) => [props.grid.rows.indexOf(row), props.grid.columns.indexOf(column)];
  const range = () => {
    const cell = draft.selected();
    if (!cell) return;
    const [r, c] = position(cell), [a, b] = position(anchor() ?? cell);
    if (Math.min(r, c, a, b) < 0) return;
    return { top: Math.min(r, a), bottom: Math.max(r, a), left: Math.min(c, b), right: Math.max(c, b) };
  };
  function highlighted(row: string, col: string) {
    const box = range(), [r, c] = position([row, col]);
    return !!box && r >= box.top && r <= box.bottom && c >= box.left && c <= box.right;
  }
  function move(row: string, col: string, arrow: string) {
    const [r, c] = position([row, col]);
    const next = props.grid.rows[r + Number(arrow === "ArrowDown") - Number(arrow === "ArrowUp")];
    const column = props.grid.columns[c + Number(arrow === "ArrowRight") - Number(arrow === "ArrowLeft")];
    nodes.get(key(next, column))?.focus();
  }
  const legacy = () => legacyGrid(props.grid);
  const locked = () => legacy() || props.readOnly || ("canChangeAxes" in draft ? !draft.canChangeAxes() : draft.status() !== "saved");
  function commit(ops: Op[]) {
    if (locked()) return;
    anchor.set(undefined); draft.stage(ops); if ("flush" in draft) void draft.flush();
  }
  function format(field: "bold" | "italic") {
    const box = range(); if (!box) return;
    const ops: Op[] = [];
    const value = !cellStyle(props.grid, props.grid.rows[box.top], props.grid.columns[box.left])[field];
    for (let r = box.top; r <= box.bottom; ++r) for (let c = box.left; c <= box.right; ++c) {
      const row_id = props.grid.rows[r], column_id = props.grid.columns[c];
      ops.push({ op: "set_style", row_id, column_id, style: { ...cellStyle(props.grid, row_id, column_id), [field]: value } });
    }
    commit(ops);
  }
  const selectedSource = () => {
    const cell = draft.selected(); if (!cell) return "";
    const value = source(props.grid, ...cell);
    return typeof value !== "string" && "formula" in value ? value.formula : "";
  };
  return <View class="flex-1 min-h-0 gap-1">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction label={anchor() ? t("End selection", "结束选区") : t("Extend selection", "扩展选区")} disabled={!range()} onPress={() => anchor.set(anchor() ? undefined : draft.selected())} />
      <PanelAction label={t("Bold", "加粗")} disabled={locked() || !range()} onPress={() => format("bold")} />
      <PanelAction label={t("Italic", "斜体")} disabled={locked() || !range()} onPress={() => format("italic")} />
      <PanelAction label={t("Insert row", "插入行")} disabled={locked()} onPress={() => commit([{ op: "insert_row", index: range()?.top ?? props.grid.rows.length, id: newIdempotencyKey() }])} />
      <PanelAction label={t("Insert column", "插入列")} disabled={locked()} onPress={() => commit([{ op: "insert_column", index: range()?.left ?? props.grid.columns.length, id: newIdempotencyKey() }])} />
      <PanelAction label={t("Delete row", "删除行")} disabled={locked() || !range()} onPress={() => commit([{ op: "delete_row", id: draft.selected()![0] }])} />
      <PanelAction label={t("Delete column", "删除列")} disabled={locked() || !range()} onPress={() => commit([{ op: "delete_column", id: draft.selected()![1] }])} />
    </View>
    <If when={legacy()}><Text>{t("Legacy sheet exceeds editing limits. Text edits only.", "旧表超出新表限额，仅支持文本编辑。")}</Text></If>
    <If when={draft.blocked() === "size"}><Text>{t("Edit or undo exceeds the connection limit. Nothing sent.", "编辑或撤销超出连接限额，未发送。")}</Text></If>
    <If when={anchor() && range()}>{box => <Text>{`${columnLabel(box().left)}${box().top + 1}:${columnLabel(box().right)}${box().bottom + 1}`}</Text>}</If>
    <If when={draft.selected() && !props.readOnly}><Text class="text-xs text-muted-foreground">{t("Enter to save · Esc to cancel", "回车保存 · Esc 取消")}</Text></If>
    <If when={selectedSource()}>{text => <Text>{text()}</Text>}</If>
    <Scroll class="flex-1 min-h-0" scrollbar><Scroll horizontal scrollbar>
      <View class="gap-1">
        <View class="flex-row gap-1"><Text class="w-10" /><Each of={props.grid.columns} key={id => id}>{col => <Text class="w-32">{columnLabel(props.grid.columns.indexOf(col()))}</Text>}</Each></View>
        <Each of={props.grid.rows} key={id => id}>{row => <View class="flex-row items-center gap-1">
          <Text class="w-10">{String(props.grid.rows.indexOf(row()) + 1)}</Text>
          <Each of={props.grid.columns} key={id => id}>{col => <Cell grid={props.grid} draft={draft} row={row()} column={col()} readOnly={props.readOnly || !draft.writable()}
            label={`${columnLabel(props.grid.columns.indexOf(col()))} ${props.grid.rows.indexOf(row()) + 1}`} highlighted={highlighted(row(), col())}
            bind={node => node ? nodes.set(key(row(), col()), node) : nodes.delete(key(row(), col()))} move={arrow => move(row(), col(), arrow)} />}</Each>
        </View>}</Each>
      </View>
    </Scroll></Scroll>
  </View>;
}

type Props = { kind?: ResourceKey["kind"]; sdk: PanelSdk; session: string; chinese: () => boolean; draft?: Draft;
  open(key: ResourceKey): void; directory(): void; feedback?(text: string): void };
export function SheetPane(props: Props) {
  const { sdk, session } = props;
  const kind = props.kind ?? "sheet";
  const report = kind === "document";
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const message = signal("");
  const busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sheetAvailable(sdk, session, kind);
  if (!props.draft) {
    const rows = signal<ResourceKey[]>([]);
    let read = 0;
    const instance = signal("");
    const directory: SheetMemory = sdk.sheetMemory?.(session, JSON.stringify([kind])) ?? { staged: [] };
    const retry = signal(!!directory.creation);
    async function list() {
      if (!active()) return;
      const request = ++read;
      try {
        const result = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as {session_instance: string; keys: ResourceKey[]};
        if (!active() || request !== read) return;
        if (typeof result?.session_instance !== "string" || !result.session_instance.trim()) throw new Error("Missing session instance");
        if (directory.creation && directory.creation.session_instance !== result.session_instance) {
          directory.creation = undefined; retry.set(false);
        }
        rows.set(result.keys.filter(k => k.kind === kind && k.session === session));
        instance.set(result.session_instance); message.set("");
      } catch { if (active() && request === read) { instance.set(""); rows.set([]); message.set(t("Cannot load list", "无法读取列表")); } }
    }
    async function add() {
      if (!instance() || busy() || !active() || !sheetPermission(sdk, session, "workbench.create", kind)) return;
      busy.set(true);
      try {
        let create = directory.creation;
        if (create) {
          const receipt = await sdk.invokeOnConnection("workbench.receipt", { key: create.document.key, request_id: create.request_id });
          if (!active() || instance() !== create.session_instance || !sheetPermission(sdk, session, "workbench.create", kind)) return;
          if (receipt) { directory.creation = undefined; retry.set(false); props.open(create.document.key); return; }
        }
        create ??= { session_instance: instance(), document: { key: { session, kind, id: newIdempotencyKey() }, revision: "0",
          body: report ? { kind: "document", blocks: [
            { kind: "title", id: newIdempotencyKey(), text: t("Weekly report", "周报") },
            { kind: "paragraph", id: newIdempotencyKey(), text: "" },
          ] } : { kind: "sheet", rows: ["1", "2", "3", "4", "5", "6"], columns: ["A", "B", "C", "D"], cells: {} } }, request_id: newIdempotencyKey() };
        directory.creation = create;
        await sdk.invokeOnConnection("workbench.create", create);
        if (active()) { directory.creation = undefined; retry.set(false); props.open(create.document.key); }
      } catch { if (active()) message.set(t("Creation unconfirmed. Retry.", "创建结果待确认，请重试")); }
      finally { retry.set(!!directory.creation); busy.set(false); }
    }
    void list();
    cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { session_key: string; kind: string };
      if (topic === "workbench.changed" && event?.session_key === session && event.kind === kind) void list();
    }));
    return <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-2 p-3">
      <PanelAction label={retry() ? t("Retry creation", "重试创建") : report ? t("New report", "新建周报") : t("New sheet", "新建表格")} disabled={!instance() || busy() || !sheetPermission(sdk, session, "workbench.create", kind)} onPress={() => void add()} />
      <PanelAction label={t("Refresh", "刷新")} onPress={() => void list()} />
      <Text>{message()}</Text>
      <Each of={rows()} key={k => k.id}>{k => <PanelAction label={k().id} onPress={() => props.open(k())} />}</Each>
    </View></Scroll>;
  }
  const draft = props.draft;
  const preview = signal<{html: string; revision: string} | null>(null);
  const note = signal("");
  function removeLabel(op: Mutation) {
    if (op.op === "copy_grid") return t("Cancel copy", "取消此次复制");
    if (op.op === "put_block" && op.block.kind === "grid") return t("Remove table", "移除新表格");
    return t("Remove edit", "移除此项修改");
  }
  function describe(op: Mutation) {
    if (op.op === "set_cell") {
      const body = draft.document()?.body;
      const remote = body?.kind === "sheet" ? body.cells[op.row_id]?.[op.column_id] ?? "" : "";
      return `${op.column_id} ${op.row_id} · ${op.text} → ${remote}`;
    }
    if (op.op === "paste") return `${t("Paste", "粘贴")} · ${op.row_id} × ${op.column_id} · ${JSON.stringify(op.values).slice(0, 180)}`;
    return JSON.stringify(op);
  }
  const ready = () => draft.status() === "saved" && !busy();
  const canExport = () => sheetPermission(sdk, session, "workbench.export", kind);
  type Format = "html" | "markdown" | "csv";
  const unresolved = signal<{ format: Format; request: ExportRequest; instance: string } | null>(null);
  function endRecovery() {
    const pending = unresolved();
    if (!pending || !active() || !ready() || !draft.current() || !canExport() || pending.instance !== draft.instance()) return;
    const memory = officeMemory(sdk, session, pending.instance, "export", draft.key, pending.format);
    if (!memory || !endExportRecovery(memory, pending.request)) return;
    unresolved.set(null);
    message.set(t("Recovery ended. Export again to save the current version.", "已结束恢复。再次点击导出可保存当前版本。"));
  }
  async function exportOffice(format: Format) {
    const saved = draft.document()?.revision, session_instance = draft.instance();
    if (!ready() || !saved || !session_instance || !draft.current() || !canExport()) return;
    const memory = officeMemory(sdk, session, session_instance, "export", draft.key, format);
    if (!memory) return;
    // Only an explicit click reconciles an unknown publication, using its original version.
    const retry = !!memory.exporting;
    unresolved.set(null);
    const request = memory.exporting ??= { request_id: newIdempotencyKey(), revision: saved };
    const { revision, request_id } = request;
    busy.set(true); message.set("");
    try {
      const result = await sdk.invokeOnConnection("workbench.export", { key: draft.key, revision, format, request_id, session_instance }) as
        { key: ResourceKey; revision: string; format: string; request_id: string; artifact_id: string };
      if (!active() || !draft.current() || !canExport()) return;
      if (!sameKey(result.key, draft.key) || result.request_id !== request_id || result.revision !== revision || result.format !== format || !result.artifact_id) throw new Error();
      if (session_instance !== draft.instance() || !endExportRecovery(memory, request)) return;
      message.set(t(`Exported v${revision} to Files`, `已导出 v${revision} 到文件`));
    } catch (error) {
      if (!active() || !draft.current() || !canExport() || session_instance !== draft.instance() || memory.exporting !== request) return;
      if ((error as { code?: number })?.code === -32031) {
        endExportRecovery(memory, request);
        message.set(t("Version changed. Refresh before exporting.", "版本已变化，请刷新后导出。"));
        return;
      }
      if (retry) unresolved.set({ format, request, instance: session_instance });
      message.set(t("Export failed. Retry to check the same request.", "导出失败，重试将核对同一请求。"));
    } finally { if (active()) busy.set(false); }
  }
  let update = 0;
  async function check(mode: "preview" | "feedback") {
    const token = update;
    const revision = draft.document()?.revision;
    const selection = draft.selected();
    if (!ready() || !revision || !draft.current()) return;
    busy.set(true);
    try {
      const result = await readSheet(sdk, draft.key, mode === "preview" ? mode : "editor");
      if (!active() || !draft.current()) return;
      if (!result.session_instance || result.session_instance !== draft.instance() || token !== update || (mode === "feedback" && draft.selectionRevision() !== revision) || result.document.revision !== revision || draft.document()?.revision !== revision || draft.status() !== "saved") {
        message.set(t("Sheet changed. Refresh selection.", "表格已更新，请刷新选区"));
        await draft.recover(false); return;
      }
      message.set("");
      if (mode === "preview" && !result.preview_html) throw new Error("Preview unavailable");
      if (mode === "preview" && result.preview_html) preview.set({ html: result.preview_html, revision });
      if (mode === "feedback" && selection && note().trim()) {
        const [row_id, column_id] = selection;
        props.feedback?.(JSON.stringify({ key: draft.key, revision, selection: { row_id, column_id }, note: note().trim() }));
      }
    } catch { if (active()) { message.set(t("Read failed", "读取失败")); await draft.recover(false); } }
    finally { busy.set(false); }
  }
  cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
    const event = data as ResourceKey & { session_key: string; revision: string };
    if (topic === "workbench.changed" && active() && event && sameKey({ ...event, session: event.session_key }, draft.key) && event.revision !== draft.document()?.revision) {
      ++update; preview.set(null); void draft.recover(false);
    }
  }));
  const labels = { unsaved: t("Unsaved", "未保存"), loading: t("Loading", "读取中"), saving: report ? t("Unsaved", "未保存") : t("Saving", "保存中"), saved: t("Saved", "已保存"),
    rejected: t("Rejected. Edit or discard the draft.", "修改被拒绝，请修正或放弃草稿"),
    replaced: t("Session replaced. Copy or discard the old draft.", "会话已重建，请复制或放弃旧草稿"),
    unknown: t("Unconfirmed", "结果待确认"), denied: t("Access denied", "访问已拒绝"), conflict: t("Conflict · remote version", "冲突 · 对方版本") };
  return <View class="flex-1 min-h-0 gap-2 p-2">
    <View class="flex-row flex-wrap items-center gap-1">
      <PanelAction label={report ? t("All documents", "全部文档") : t("All sheets", "全部表格")} onPress={props.directory} />
      <Text>{`${draft.discardOnly() ? t("Discard the rejected edit to continue.", "请放弃被拒绝的操作后继续。") : labels[draft.status()]} v${draft.document()?.revision ?? "–"}`}</Text>
      <PanelAction label={report && draft.status() === "unknown" ? t("Check and retry", "核对并重试") : t("Refresh", "刷新")} onPress={() => { preview.set(null); void draft.recover(true); }} />
      <If when={canExport()}>
        <PanelAction label={t("Export HTML", "导出 HTML")} disabled={!ready()} onPress={() => void exportOffice("html")} />
        <PanelAction label={report ? t("Export Markdown", "导出 Markdown") : t("Export CSV", "导出 CSV")} disabled={!ready()} onPress={() => void exportOffice(report ? "markdown" : "csv")} />
      </If>
      <If when={preview()} else={<PanelAction label={t("HTML preview", "HTML 预览")} disabled={!ready()} onPress={() => void check("preview")} />}>
        <PanelAction label={report ? t("Back to editor", "返回编辑器") : t("Back to sheet", "返回表格")} onPress={() => preview.set(null)} />
      </If>
    </View>
    <If when={message()}>{msg => <Text>{msg()}</Text>}</If>
    <If when={canExport() ? unresolved() : null}>{pending => <View class="gap-1">
      <Text>{t("The original export may already exist. Ending recovery leaves files unchanged.", "原文件可能已导出。结束恢复不会更改已有文件。")}</Text>
      <PanelAction label={t(`End ${pending().format.toUpperCase()} recovery for v${pending().request.revision}`, `结束 v${pending().request.revision} 的 ${pending().format.toUpperCase()} 导出恢复`)} disabled={!ready()} onPress={endRecovery} />
    </View>}</If>
    <If when={["conflict", "unknown", "rejected", "replaced"].includes(draft.status())}>
      <Scroll class="max-h-32" scrollbar><Each of={draft.local()}>{(op, index) => <View class="gap-1">
        <Text>{describe(op()).slice(0, 240)}</Text>
        <If when={draft.canRemoveRejected()}><PanelAction label={removeLabel(op())}
          onPress={() => draft.removeRejected(index())} /></If>
      </View>}</Each></Scroll>
      <View class="flex-row flex-wrap gap-1">
        <PanelAction label={t("Copy draft", "复制草稿")} onPress={() => void Clipboard.writeText(JSON.stringify(draft.local()))} />
        <PanelAction label={t("Discard", "放弃")} onPress={() => draft.resolve(false)} />
        <If when={draft.status() === "conflict"}>
          <PanelAction label={t("Reapply", "在新版重做")} disabled={!draft.canReapply()} onPress={() => draft.resolve(true)} />
        </If>
      </View>
    </If>
    <If when={preview()}>{p => <WorkbenchPreview html={p().html} revision={p().revision} />}</If>
    <If when={preview() ? null : draft.document()}>{doc => <View class="flex-1 min-h-0 gap-2">
      <View class="flex-row flex-wrap gap-1">
        <If when={report}><PanelAction label={t("Save report", "保存周报")} disabled={draft.status() !== "saving" || busy()} onPress={() => void draft.flush()} /></If>
        <PanelAction label={t("Undo", "撤销")} disabled={!draft.canUndo()} onPress={() => void draft.undo()} />
        <PanelAction label={t("Redo", "重做")} disabled={!draft.canRedo()} onPress={() => void draft.redo()} />
        <If when={!draft.editable()}><Text>{t("Read only", "只读")}</Text></If>
      </View>
      <If when={report} else={<View class="flex-1 min-h-0">
      <SheetEditor chinese={props.chinese()} grid={doc().body as Grid} draft={draft} readOnly={!draft.writable() || busy()} />
      <If when={draft.selected()}>{cell => <View class="gap-1">
        <Text>{`${columnLabel((doc().body as Grid).columns.indexOf(cell()[1]))} ${(doc().body as Grid).rows.indexOf(cell()[0]) + 1}`}</Text>
        <PanelInput accessibilityLabel={t("Selection note", "选区说明")} placeholder={t("Selection note", "选区说明")} value={note()} onChange={({value}) => note.set(value)} />
        <PanelAction label={t("Return selection to chat", "将选区带回对话")} disabled={!ready() || !note().trim()} onPress={() => void check("feedback")} />
      </View>}</If>
      </View>}>
        <OfficeEditor sdk={sdk} draft={draft} chinese={props.chinese()} readOnly={!draft.writable() || busy()} />
      </If>
    </View>}</If>
  </View>;
}
