import { includesRange, selectedCells, selectionBox } from "./workspaceSelection";
import { messageSignal, type Translator } from "../../i18n";
import { cleanup, Clipboard, effect, keymap, signal, Scroll, Text, View } from "nsh";
import { PanelAction, PanelInput, panelInputClass } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { OriginalMessage, type AnswerSheets } from "./AnswerSheets";
import { newIdempotencyKey } from "../chatIdempotency";
import { endExportRecovery, officeMemory, type ExportRequest, cellStyle, legacyGrid, source, type CellValue, type Op, type Mutation, readSheet, sameKey, sheetAvailable, sheetPermission, type Draft, type Grid, type ResourceKey, type SheetMemory } from "./workbenchDraft";
import { OfficeEditor } from "./OfficeEditor";
import { WorkbenchPreview } from "./WorkbenchPreview";

export function cellInput(initial: string, commit: (text: string) => void, mark?: (active: boolean) => void) {
  let value = initial;
  let composing = false;
  let focused = true;
  let candidate: string | undefined;
  function change(next: string) {
    if (!focused) return;
    if (composing) { candidate = next; return; }
    if (value !== next) { value = next; commit(next); }
  }
  return { change, focus(current = value) { focused = true; value = current; }, blur() { if (composing) mark?.(false); focused = composing = false; candidate = undefined; },
    composition(active: boolean) {
      if (!focused || composing === active) return;
      composing = active;
      mark?.(active);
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
type Editor = { interact?(): void; grid: Grid; draft: Draft | ReturnType<Draft["grid"]>; readOnly: boolean; t: Translator; };
function Cell(props: Omit<Editor, "t"> & { row: string; column: string; label: string; highlighted: boolean;
  bind(node?: Focus): void; move(key: string): void }) {
  const { draft, row, column } = props;
  let compositionBase: string | undefined;
  const cellDraft = () => "input" in draft ? draft.input(row, column) : undefined;
  const editing = signal<string | undefined>(cellDraft()?.text);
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
  function submit(text: string) {
    if (props.readOnly || !draft.writable()) return;
    const base = cellDraft()?.base ?? compositionBase;
    if ("forgetInput" in draft) draft.forgetInput(row, column);
    draft.stage([operation(text)], base);
    if ("flush" in draft) void draft.flush();
  }
  function finish() {
    const value = editing();
    editing.set(undefined);
    if (value !== undefined) submit(value);
  }
  const input = cellInput(draft.text(row, column), text => {
    if (props.readOnly || !draft.writable()) return;
    if (!("flush" in draft)) { submit(text); return; }
    const base = cellDraft()?.base ?? compositionBase ?? draft.document()?.revision;
    if (base) draft.rememberInput({ row, column, base, text, op: operation(text) });
    editing.set(text);
  }, draft.composing.set);
  const navigating = signal(false);
  effect(() => {
    if (!navigating() || props.readOnly) return;
    const bindings = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Escape"].map(key =>
      keymap.bind(key.toLowerCase(), () => {
        if (!navigating() || props.readOnly) return;
        props.interact?.();
        if (key === "Escape") { if ("forgetInput" in draft) draft.forgetInput(row, column); editing.set(undefined); input.focus(draft.text(row, column)); }
        else { finish(); props.move(key); }
      }, { when: "always" }));
    return () => { for (const unbind of bindings) unbind(); };
  });
  cleanup(() => { input.blur(); props.bind(); });
  return <PanelInput class={`${panelInputClass()} w-32 ${style().bold ? "font-bold" : ""} ${style().italic ? "italic" : ""} ${props.highlighted ? "bg-accent border-primary" : ""}`}
    accessibilityLabel={props.label} ref={node => props.bind(node)} selectTextOnFocus
    value={editing() ?? draft.text(row, column)} disabled={props.readOnly}
    onFocus={() => { props.interact?.(); navigating.set(true); input.focus(draft.text(row, column)); draft.select(row, column); }}
    onBlur={() => { navigating.set(false); input.blur(); compositionBase = undefined; finish(); }}
    submitBehavior="submit" onSubmit={finish} pasteBehavior="report" onPaste={({ text }) => {
      if (!text) return;
      editing.set(undefined); submit(text);
    }}
    onCompositionChange={({ composing }) => {
      navigating.set(!composing);
      if (composing) compositionBase ??= draft.document()?.revision;
      input.composition(composing);
      if (!composing) compositionBase = undefined;
    }} onChange={({ value }) => { props.interact?.(); input.change(value); }} />;
}

export function SheetEditor(props: Editor) {
  const { draft } = props;
  const { t } = props;
  const anchor = "anchor" in draft ? draft.anchor : signal<[string, string] | undefined>(undefined);
  const setAnchor = "setAnchor" in draft ? draft.setAnchor : anchor.set;
  const nodes = new Map<string, Focus>();
  const key = (row: string, column: string) => JSON.stringify([row, column]);
  const position = ([row, column]: [string, string]) => [props.grid.rows.indexOf(row), props.grid.columns.indexOf(column)];
  const range = () => {
    const cell = draft.selected();
    return cell && selectionBox(props.grid, cell, anchor());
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
    setAnchor(undefined); draft.stage(ops); if ("flush" in draft) void draft.flush();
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
      <PanelAction label={anchor() ? t("chat.panel.sheet_editor_end_selection") : t("chat.panel.sheet_editor_extend_selection")}
        disabled={!range() || ("selectionRevision" in draft && draft.selectionRevision() !== draft.document()?.revision)}
        onPress={() => setAnchor(anchor() ? undefined : draft.selected())} />
      <PanelAction label={t("chat.panel.sheet_editor_bold")} disabled={locked() || !range()} onPress={() => format("bold")} />
      <PanelAction label={t("chat.panel.sheet_editor_italic")} disabled={locked() || !range()} onPress={() => format("italic")} />
      <PanelAction label={t("chat.panel.sheet_editor_insert_row")} disabled={locked()} onPress={() => commit([{ op: "insert_row", index: range()?.top ?? props.grid.rows.length, id: newIdempotencyKey() }])} />
      <PanelAction label={t("chat.panel.sheet_editor_insert_column")} disabled={locked()} onPress={() => commit([{ op: "insert_column", index: range()?.left ?? props.grid.columns.length, id: newIdempotencyKey() }])} />
      <PanelAction label={t("chat.panel.sheet_editor_delete_row")} disabled={locked() || !range()} onPress={() => commit([{ op: "delete_row", id: draft.selected()![0] }])} />
      <PanelAction label={t("chat.panel.sheet_editor_delete_column")} disabled={locked() || !range()} onPress={() => commit([{ op: "delete_column", id: draft.selected()![1] }])} />
    </View>
    <If when={legacy()}><Text>{t("chat.panel.sheet_editor_legacy_sheet_exceeds_editing_limits_text")}</Text></If>
    <If when={draft.blocked() === "size"}><Text>{t("chat.panel.sheet_editor_edit_or_undo_exceeds_the_connection")}</Text></If>
    <If when={anchor() && range()}>{box => <Text>{`${columnLabel(box().left)}${box().top + 1}:${columnLabel(box().right)}${box().bottom + 1}`}</Text>}</If>
    <If when={draft.selected() && !props.readOnly}><Text class="text-xs text-muted-foreground">{t("chat.panel.sheet_editor_enter_to_save_esc_to_cancel")}</Text></If>
    <If when={selectedSource()}>{text => <Text>{text()}</Text>}</If>
    <Scroll class="flex-1 min-h-0" scrollbar onScroll={({ offset }) => { if (offset.y) props.interact?.(); }}><Scroll horizontal scrollbar onScroll={({ offset }) => { if (offset.x) props.interact?.(); }}>
      <View class="gap-1">
        <View class="flex-row gap-1"><Text class="w-10" /><Each of={props.grid.columns} key={id => id}>{col => <Text class="w-32">{columnLabel(props.grid.columns.indexOf(col()))}</Text>}</Each></View>
        <Each of={props.grid.rows} key={id => id}>{row => <View class="flex-row items-center gap-1">
          <Text class="w-10">{String(props.grid.rows.indexOf(row()) + 1)}</Text>
          <Each of={props.grid.columns} key={id => id}>{col => <Cell interact={props.interact} grid={props.grid} draft={draft} row={row()} column={col()} readOnly={props.readOnly || !draft.writable()}
            label={`${columnLabel(props.grid.columns.indexOf(col()))} ${props.grid.rows.indexOf(row()) + 1}`} highlighted={highlighted(row(), col())}
            bind={node => node ? nodes.set(key(row(), col()), node) : nodes.delete(key(row(), col()))} move={arrow => move(row(), col(), arrow)} />}</Each>
        </View>}</Each>
      </View>
    </Scroll></Scroll>
  </View>;
}

import type { SourceFeedback } from "./workspaceSelection";
import type { SelectionFeedback } from "./workspaceReferences";

type Props = { paragraphFeedback?: SourceFeedback; answerSheets?: AnswerSheets; interact?(): void; kind?: ResourceKey["kind"]; sdk: PanelSdk; session: string; t: Translator; draft?: Draft;
  open(key: ResourceKey): void; directory(): void; beginFeedback?(): (feedback: SelectionFeedback) => void };
export function SheetPane(props: Props) {
  const { sdk, session } = props;
  const kind = props.kind ?? "sheet";
  const report = kind === "document";
  const { t } = props;
  const message = messageSignal(props.t);
  const busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sheetAvailable(sdk, session, kind);
  if (!props.draft) {
    const rows = signal<ResourceKey[]>([]);
    let read = 0;
    const instance = signal("");
    const directory: SheetMemory = sdk.sheetMemory?.(session, JSON.stringify([kind])) ?? { staged: [] };
    directory.view = kind;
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
      } catch { if (active() && request === read) { instance.set(""); rows.set([]); message.set({ key: "chat.panel.sheet_editor_cannot_load_list", args: undefined }); } }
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
            { kind: "title", id: newIdempotencyKey(), text: t("chat.panel.sheet_editor_weekly_report") },
            { kind: "paragraph", id: newIdempotencyKey(), text: "" },
          ] } : { kind: "sheet", rows: ["1", "2", "3", "4", "5", "6"], columns: ["A", "B", "C", "D"], cells: {} } }, request_id: newIdempotencyKey() };
        directory.creation = create;
        await sdk.invokeOnConnection("workbench.create", create);
        if (active()) { directory.creation = undefined; retry.set(false); props.open(create.document.key); }
      } catch { if (active()) message.set({ key: "chat.panel.sheet_editor_creation_unconfirmed_retry", args: undefined }); }
      finally { retry.set(!!directory.creation); busy.set(false); }
    }
    void list();
    cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { session_key: string; kind: string };
      if (topic === "workbench.changed" && event?.session_key === session && event.kind === kind) void list();
    }));
    return <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-2 p-3">
      <PanelAction label={retry() ? t("chat.panel.sheet_editor_retry_creation") : report ? t("chat.panel.sheet_editor_new_report") : t("chat.panel.sheet_editor_new_sheet")} disabled={!instance() || busy() || !sheetPermission(sdk, session, "workbench.create", kind)} onPress={() => void add()} />
      <PanelAction label={t("chat.panel.sheet_editor_refresh")} onPress={() => void list()} />
      <Text>{message()}</Text>
      <Each of={rows()} key={k => k.id}>{k => <PanelAction label={k().id} onPress={() => props.open(k())} />}</Each>
    </View></Scroll>;
  }
  const draft = props.draft;
  const preview = signal<{html: string; revision: string} | null>(null);
  const note = draft.selectionNote;
  const composingNote = signal(false);
  const noteInput = cellInput(note(), value => {
    if (active()) draft.setSelectionNote(value);
  }, draft.composing.set);
  cleanup(() => noteInput.blur());
  function removeLabel(op: Mutation) {
    if (op.op === "copy_grid") return t("chat.panel.sheet_editor_cancel_copy");
    if (op.op === "put_block" && op.block.kind === "grid") return t("chat.panel.sheet_editor_remove_table");
    return t("chat.panel.sheet_editor_remove_edit");
  }
  function describe(op: Mutation) {
    if (op.op === "set_cell") {
      const body = (draft.remote()?.document ?? draft.document())?.body;
      const remote = body?.kind === "sheet" ? body.cells[op.row_id]?.[op.column_id] ?? "" : "";
      return `${op.column_id} ${op.row_id} · ${op.text} → ${remote}`;
    }
    if (op.op === "paste") return `${t("chat.panel.sheet_editor_paste")} · ${op.row_id} × ${op.column_id} · ${JSON.stringify(op.values).slice(0, 180)}`;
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
    message.set({ key: "chat.panel.sheet_editor_recovery_ended_export_again_to_save", args: undefined });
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
      message.set({ key: "chat.panel.sheet_editor_exported_v_revision_to_files", args: { revision: String(revision) } });
    } catch (error) {
      if (!active() || !draft.current() || !canExport() || session_instance !== draft.instance() || memory.exporting !== request) return;
      if ((error as { code?: number })?.code === -32031) {
        endExportRecovery(memory, request);
        message.set({ key: "chat.panel.sheet_editor_version_changed_refresh_before_exporting", args: undefined });
        return;
      }
      if (retry) unresolved.set({ format, request, instance: session_instance });
      message.set({ key: "chat.panel.sheet_editor_export_failed_retry_to_check_the", args: undefined });
    } finally { if (active()) busy.set(false); }
  }
  let update = 0;
  async function check(mode: "preview" | "feedback") {
    const token = update;
    const revision = draft.document()?.revision;
    const selection = draft.selected();
    const anchor = draft.anchor();
    const body = draft.document()?.body;
    const range = selection && body?.kind === "sheet" && selectedCells(body, selection, anchor);
    const description = note();
    if (mode === "feedback" && (!range || composingNote())) return;
    if (!ready() || !revision || !draft.current()) return;
    const stillCurrent = () => active() && draft.current() && (mode !== "feedback" ||
      (token === update && draft.document()?.revision === revision &&
        selection === draft.selected() && anchor === draft.anchor() && description === note() && !composingNote()));
    const feedback = mode === "feedback" ? props.beginFeedback?.() : undefined;
    busy.set(true);
    try {
      const result = await readSheet(sdk, draft.key, mode === "preview" ? mode : "editor");
      if (!stillCurrent()) return;
      if (!result.session_instance || result.session_instance !== draft.instance() || token !== update ||
          (mode === "feedback" ? draft.selectionRevision() !== revision : draft.document()?.revision !== revision) ||
          result.document.revision !== revision || draft.status() !== "saved") {
        message.set({ key: "chat.panel.sheet_editor_sheet_changed_refresh_selection", args: undefined });
        await draft.recover(false); return;
      }
      message.set("");
      if (mode === "preview" && !result.preview_html) throw new Error("Preview unavailable");
      if (mode === "preview" && result.preview_html) preview.set({ html: result.preview_html, revision });
      if (mode === "feedback" && range && description.trim()) {
        const grid = result.document.body;
        if (!draft.checkSelectionAccess(result) || grid.kind !== "sheet" || !includesRange(grid, range) || range.rows.length * range.columns.length > 256) {
          message.set({ key: "workbench.panel.selection_unavailable", args: undefined });
          return;
        }
        const row = grid.rows.indexOf(range.rows[0]), column = grid.columns.indexOf(range.columns[0]);
        const cell = range.rows.length === 1 && range.columns.length === 1 ? `${columnLabel(column)} ${row + 1}` :
          `${columnLabel(column)}${row + 1}:${columnLabel(column + range.columns.length - 1)}${row + range.rows.length}`;
        const id = draft.key.id.length > 20 ? draft.key.id.slice(-8) : draft.key.id;
        feedback?.({ ref: { key: draft.key, revision, selection: range }, instance: result.session_instance,
          note: description.trim(), summary: t("workbench.panel.sheet_reference", { id, revision, cell }) });
      }
    } catch {
      if (!stillCurrent()) return;
      message.set({ key: "chat.panel.sheet_editor_read_failed", args: undefined });
      await draft.recover(false);
    }
    finally { busy.set(false); }
  }
  cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
    const event = data as ResourceKey & { session_key: string; revision: string };
    if (topic === "workbench.changed" && active() && event && sameKey({ ...event, session: event.session_key }, draft.key) && event.revision !== draft.document()?.revision) {
      ++update; preview.set(null); void draft.recover(false);
    }
  }));
  const labels = () => ({ unsaved: t("chat.panel.sheet_editor_unsaved"), loading: t("chat.panel.sheet_editor_loading"), saving: report ? t("chat.panel.sheet_editor_unsaved") : t("chat.panel.sheet_editor_saving"), saved: t("chat.panel.sheet_editor_saved"),
    rejected: t("chat.panel.sheet_editor_rejected_edit_or_discard_the_draft"),
    unknown: t("chat.panel.sheet_editor_unconfirmed"), denied: t("chat.panel.sheet_editor_access_denied"), conflict: t("chat.panel.sheet_editor_conflict_remote_version") });
  return <View class="flex-1 min-h-0 gap-2 p-2">
    <View class="flex-row flex-wrap items-center gap-1">
      <PanelAction label={report ? t("chat.panel.sheet_editor_all_documents") : t("chat.panel.sheet_editor_all_sheets")} onPress={props.directory} />
      <If when={props.answerSheets && draft.instance() && draft.current() ? props.answerSheets : null}>{actions =>
        <OriginalMessage actions={actions()} draft={draft} t={t} />}</If>
      <Text>{t("chat.panel.sheet_version", { status: String(draft.discardOnly() ? t("chat.panel.sheet_editor_discard_the_rejected_edit_to_continue") : labels()[draft.status()]), revision: String(draft.remote()?.document.revision ?? draft.document()?.revision ?? "–") })}</Text>
      <PanelAction label={report && draft.status() === "unknown" ? t("chat.panel.sheet_editor_check_and_retry") : t("chat.panel.sheet_editor_refresh")} onPress={() => { preview.set(null); void draft.recover(true); }} />
      <If when={canExport()}>
        <PanelAction label={t("chat.panel.sheet_editor_export_html")} disabled={!ready()} onPress={() => void exportOffice("html")} />
        <PanelAction label={report ? t("chat.panel.export_markdown") : t("chat.panel.sheet_editor_export_csv")} disabled={!ready()} onPress={() => void exportOffice(report ? "markdown" : "csv")} />
      </If>
      <If when={preview()} else={<PanelAction label={t("chat.panel.sheet_editor_html_preview")} disabled={!ready()} onPress={() => void check("preview")} />}>
        <PanelAction label={report ? t("chat.panel.sheet_editor_back_to_editor") : t("chat.panel.sheet_editor_back_to_sheet")} onPress={() => preview.set(null)} />
      </If>
    </View>
    <If when={message()}>{msg => <Text>{msg()}</Text>}</If>
    <If when={canExport() ? unresolved() : null}>{pending => <View class="gap-1">
      <Text>{t("chat.panel.sheet_editor_the_original_export_may_already_exist")}</Text>
      <PanelAction label={t("chat.panel.sheet_editor_end_format_recovery_for_v_revision", { format: String(pending().format.toUpperCase()), revision: String(pending().request.revision) })} disabled={!ready()} onPress={endRecovery} />
    </View>}</If>
    <If when={draft.remote() && draft.status() === "conflict" && !draft.local().length}>
      <PanelAction label={t("chat.panel.catalog_use_version")} onPress={() => draft.resolve(false)} />
    </If>
    <If when={["conflict", "unknown", "rejected"].includes(draft.status()) && (!draft.remote() || draft.local().length > 0)}>
      <Scroll class="max-h-32" scrollbar><Each of={draft.local()}>{(op, index) => <View class="gap-1">
        <Text>{describe(op()).slice(0, 240)}</Text>
        <If when={draft.canRemoveRejected()}><PanelAction label={removeLabel(op())}
          onPress={() => draft.removeRejected(index())} /></If>
      </View>}</Each></Scroll>
      <View class="flex-row flex-wrap gap-1">
        <PanelAction label={t("chat.panel.sheet_editor_copy_draft")} onPress={() => void Clipboard.writeText(JSON.stringify(draft.local()))} />
        <PanelAction label={t("chat.panel.sheet_editor_discard")} onPress={() => draft.resolve(false)} />
        <If when={draft.status() === "conflict"}>
          <PanelAction label={t("chat.panel.sheet_editor_reapply")} disabled={!draft.canReapply()} onPress={() => draft.resolve(true)} />
        </If>
      </View>
    </If>
    <If when={preview()}>{p => <WorkbenchPreview t={props.t} html={p().html} revision={p().revision} />}</If>
    <If when={preview() ? null : draft.document()}>{doc => <View class="flex-1 min-h-0 gap-2">
      <View class="flex-row flex-wrap gap-1">
        <If when={report}><PanelAction label={t("chat.panel.sheet_editor_save_report")} disabled={draft.status() !== "saving" || busy()} onPress={() => void draft.flush()} /></If>
        <PanelAction label={t("chat.panel.sheet_editor_undo")} disabled={!draft.canUndo()} onPress={() => void draft.undo()} />
        <PanelAction label={t("chat.panel.sheet_editor_redo")} disabled={!draft.canRedo()} onPress={() => void draft.redo()} />
        <If when={!draft.editable()}><Text>{t("chat.panel.sheet_editor_read_only")}</Text></If>
      </View>
      <If when={report} else={<View class="flex-1 min-h-0">
      <SheetEditor interact={props.interact} t={props.t} grid={doc().body as Grid} draft={draft} readOnly={!draft.writable() || busy()} />
      <If when={draft.selected()}>{cell => <View class="gap-1">
        <Text>{`${columnLabel((doc().body as Grid).columns.indexOf(cell()[1]))} ${(doc().body as Grid).rows.indexOf(cell()[0]) + 1}`}</Text>
        <PanelInput accessibilityLabel={t("chat.panel.sheet_editor_selection_note")} placeholder={t("chat.panel.sheet_editor_selection_note")} value={note()}
          onFocus={() => noteInput.focus(note())} onBlur={() => { noteInput.blur(); composingNote.set(false); }}
          onCompositionChange={({ composing }) => { composingNote.set(composing); noteInput.composition(composing); }}
          onChange={({ value }) => noteInput.change(value)} />
        <PanelAction label={t("chat.panel.sheet_editor_return_selection_to_chat")} disabled={!ready() || composingNote() || !note().trim()} onPress={() => void check("feedback")} />
      </View>}</If>
      </View>}>
        <OfficeEditor feedback={busy() ? undefined : props.paragraphFeedback} interact={props.interact} sdk={sdk} draft={draft} t={props.t} readOnly={!draft.writable() || busy()} />
      </If>
    </View>}</If>
  </View>;
}
