import { cleanup, Clipboard, signal, Scroll, Text, View } from "nsh";
import { PanelAction, PanelInput, panelInputClass } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { readSheet, sameKey, sheetAvailable, sheetPermission, type Draft, type Grid, type ResourceKey, type SheetMemory } from "./workbenchDraft";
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

function Cell(props: { draft: Draft; row: string; column: string; readOnly: boolean }) {
  const { draft, row, column } = props;
  let compositionBase: string | undefined;
  const input = cellInput(draft.text(row, column), text => {
    if (props.readOnly || !draft.writable()) return;
    draft.stage([{ op: "set_cell", row_id: row, column_id: column, text }], compositionBase);
    void draft.flush();
  });
  cleanup(input.blur);
  return <PanelInput class={`${panelInputClass()} w-32`} accessibilityLabel={`${column} ${row}`}
    value={draft.text(row, column)} disabled={props.readOnly}
    onFocus={() => { input.focus(draft.text(row, column)); draft.select(row, column); }} onBlur={() => { input.blur(); compositionBase = undefined; }}
    onCompositionChange={({ composing }) => {
      if (composing) compositionBase ??= draft.document()?.revision;
      input.composition(composing);
      if (!composing) compositionBase = undefined;
    }} onChange={({ value }) => input.change(value)} />;
}

export function SheetEditor(props: { grid: Grid; draft: Draft; readOnly: boolean }) {
  return <Scroll class="flex-1 min-h-0" scrollbar>
    <Scroll horizontal scrollbar>
      <View class="gap-1">
        <View class="flex-row gap-1"><Text class="w-10" /><Each of={props.grid.columns} key={id => id}>{col => <Text class="w-32">{col()}</Text>}</Each></View>
        <Each of={props.grid.rows} key={id => id}>{row => <View class="flex-row items-center gap-1">
          <Text class="w-10">{row()}</Text>
          <Each of={props.grid.columns} key={id => id}>{col => <Cell draft={props.draft} row={row()} column={col()} readOnly={props.readOnly} />}</Each>
        </View>}</Each>
      </View>
    </Scroll>
  </Scroll>;
}

type Props = { sdk: PanelSdk; session: string; chinese: () => boolean; draft?: Draft;
  open(key: ResourceKey): void; directory(): void; feedback(text: string): void };
export function SheetPane(props: Props) {
  const { sdk, session } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const message = signal("");
  const busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sheetAvailable(sdk, session);
  if (!props.draft) {
    const rows = signal<ResourceKey[]>([]);
    let read = 0;
    const instance = signal("");
    const directory: SheetMemory = sdk.sheetMemory?.(session, "") ?? { staged: [] };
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
        rows.set(result.keys.filter(k => k.kind === "sheet" && k.session === session));
        instance.set(result.session_instance); message.set("");
      } catch { if (active() && request === read) { instance.set(""); rows.set([]); message.set(t("Cannot list sheets", "无法读取表格列表")); } }
    }
    async function add() {
      if (!instance() || busy() || !active() || !sheetPermission(sdk, session, "workbench.create")) return;
      busy.set(true);
      try {
        let create = directory.creation;
        if (create) {
          const receipt = await sdk.invokeOnConnection("workbench.receipt", { key: create.document.key, request_id: create.request_id });
          if (!active() || instance() !== create.session_instance || !sheetPermission(sdk, session, "workbench.create")) return;
          if (receipt) { directory.creation = undefined; retry.set(false); props.open(create.document.key); return; }
        }
        create ??= { session_instance: instance(), document: { key: { session, kind: "sheet", id: newIdempotencyKey() }, revision: "0",
          body: { kind: "sheet", rows: ["1", "2", "3", "4", "5", "6"], columns: ["A", "B", "C", "D"], cells: {} } }, request_id: newIdempotencyKey() };
        directory.creation = create;
        await sdk.invokeOnConnection("workbench.create", create);
        if (active()) { directory.creation = undefined; retry.set(false); props.open(create.document.key); }
      } catch { if (active()) message.set(t("Creation unconfirmed. Retry.", "创建结果待确认，请重试")); }
      finally { retry.set(!!directory.creation); busy.set(false); }
    }
    void list();
    cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
      const event = data as { session_key: string; kind: string };
      if (topic === "workbench.changed" && event?.session_key === session && event.kind === "sheet") void list();
    }));
    return <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-2 p-3">
      <PanelAction label={retry() ? t("Retry creation", "重试创建") : t("New sheet", "新建表格")} disabled={!instance() || busy() || !sheetPermission(sdk, session, "workbench.create")} onPress={() => void add()} />
      <PanelAction label={t("Refresh sheets", "刷新表格")} onPress={() => void list()} />
      <Text>{message()}</Text>
      <Each of={rows()} key={k => k.id}>{k => <PanelAction label={k().id} onPress={() => props.open(k())} />}</Each>
    </View></Scroll>;
  }
  const draft = props.draft;
  const preview = signal<{html: string; revision: string} | null>(null);
  const note = signal("");
  const ready = () => draft.status() === "saved" && !busy();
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
        props.feedback(JSON.stringify({ key: draft.key, revision, selection: { row_id, column_id }, note: note().trim() }));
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
  const labels = { loading: t("Loading", "读取中"), saving: t("Saving", "保存中"), saved: t("Saved", "已保存"),
    rejected: t("Rejected. Edit or discard the draft.", "修改被拒绝，请修正或放弃草稿"),
    replaced: t("Session replaced. Copy or discard the old draft.", "会话已重建，请复制或放弃旧草稿"),
    unknown: t("Unconfirmed", "结果待确认"), denied: t("Access denied", "访问已拒绝"), conflict: t("Conflict · remote version", "冲突 · 对方版本") };
  return <View class="flex-1 min-h-0 gap-2 p-2">
    <View class="flex-row flex-wrap items-center gap-1">
      <PanelAction label={t("All sheets", "全部表格")} onPress={props.directory} />
      <Text>{`${labels[draft.status()]} v${draft.document()?.revision ?? "–"}`}</Text>
      <PanelAction label={t("Refresh", "刷新")} onPress={() => { preview.set(null); void draft.recover(); }} />
      <If when={preview()} else={<PanelAction label={t("HTML preview", "HTML 预览")} disabled={!ready()} onPress={() => void check("preview")} />}>
        <PanelAction label={t("Back to sheet", "返回表格")} onPress={() => preview.set(null)} />
      </If>
    </View>
    <If when={message()}>{msg => <Text>{msg()}</Text>}</If>
    <If when={["conflict", "unknown", "rejected", "replaced"].includes(draft.status())}>
      <Each of={draft.local()}>{op => <Text>{`${op().column_id} ${op().row_id} · ${op().text} → ${draft.document()?.body.cells[op().row_id]?.[op().column_id] ?? ""}`}</Text>}</Each>
      <View class="flex-row flex-wrap gap-1">
        <PanelAction label={t("Copy draft", "复制草稿")} onPress={() => void Clipboard.writeText(JSON.stringify(draft.local()))} />
        <PanelAction label={t("Discard", "放弃")} onPress={() => draft.resolve(false)} />
        <If when={draft.status() === "conflict"}>
          <PanelAction label={t("Reapply", "在新版重做")} disabled={!draft.editable()} onPress={() => draft.resolve(true)} />
        </If>
      </View>
    </If>
    <If when={preview()}>{p => <WorkbenchPreview html={p().html} revision={p().revision} />}</If>
    <If when={preview() ? null : draft.document()}>{doc => <View class="flex-1 min-h-0 gap-2">
      <View class="flex-row flex-wrap gap-1">
        <PanelAction label={t("Undo", "撤销")} disabled={!draft.canUndo()} onPress={() => void draft.undo()} />
        <PanelAction label={t("Redo", "重做")} disabled={!draft.canRedo()} onPress={() => void draft.redo()} />
        <If when={!draft.editable()}><Text>{t("Read only", "只读")}</Text></If>
      </View>
      <SheetEditor grid={doc().body} draft={draft} readOnly={!draft.writable() || busy()} />
      <If when={draft.selected()}>{cell => <View class="gap-1">
        <Text>{`${cell()[1]} ${cell()[0]}`}</Text>
        <PanelInput accessibilityLabel={t("Selection note", "选区说明")} placeholder={t("Selection note", "选区说明")} value={note()} onChange={({value}) => note.set(value)} />
        <PanelAction label={t("Return selection to chat", "将选区带回对话")} disabled={!ready() || !note().trim()} onPress={() => void check("feedback")} />
      </View>}</If>
    </View>}</If>
  </View>;
}
