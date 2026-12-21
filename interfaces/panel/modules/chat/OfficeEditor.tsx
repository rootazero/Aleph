import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelInput, panelInputClass } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { SheetEditor, cellInput } from "./SheetEditor";
import { readSheet, type Block, type Draft, type ResourceKey } from "./workbenchDraft";

type Props = { sdk: PanelSdk; draft: Draft; chinese: boolean; readOnly: boolean };
type Prose = Exclude<Block, { kind: "grid" }>;
function ProseInput(props: { block: Prose; label: string; draft: Draft; readOnly: boolean }) {
  const { draft } = props;
  const value = () => {
    const block = props.block;
    for (const op of draft.local().reverse()) {
      if (op.op === "put_block" && op.block.id === block.id && op.block.kind !== "grid" && draft.status() !== "replaced")
        return op.block.kind === "list" ? op.block.items.join("\n") : op.block.text;
    }
    return block.kind === "list" ? block.items.join("\n") : block.text;
  };
  let base: string | undefined;
  const input = cellInput(value(), text => {
    const block = props.block;
    draft.stage([{ op: "put_block", block: block.kind === "list" ? { ...block, items: text.split("\n") } : { ...block, text } }], base);
  });
  cleanup(input.blur);
  return <PanelInput class={`${panelInputClass()} ${props.block.kind === "title" ? "font-bold text-lg" : ""}`}
    accessibilityLabel={props.label} placeholder={props.label} value={value()} disabled={props.readOnly} multiline={props.block.kind !== "title"}
    onFocus={() => input.focus(value())} onBlur={() => { input.blur(); base = undefined; }}
    onCompositionChange={({composing}) => {
      if (composing) base = draft.document()?.revision;
      input.composition(composing);
      if (!composing) base = undefined;
    }} onChange={({value}) => input.change(value)} />;
}

export function OfficeEditor(props: Props) {
  const { draft, sdk } = props;
  const t = (en: string, zh: string) => props.chinese ? zh : en;
  const blocks = () => {
    const body = draft.document()?.body;
    return body?.kind === "document" ? body.blocks : [];
  };
  const choices = signal<ResourceKey[]>([]);
  const choice = signal<{ source: ResourceKey; revision: string } | null>(null);
  const message = signal("");
  const cannotAdd = () => props.readOnly || draft.status() === "rejected";
  let request = 0;
  cleanup(() => { ++request; });
  async function choose(source?: ResourceKey) {
    if (cannotAdd()) return;
    const token = ++request;
    message.set("");
    try {
      if (source) {
        const result = await readSheet(sdk, source, "editor");
        if (token !== request || !draft.current() || cannotAdd()) return;
        if (result.session_instance !== draft.instance()) throw new Error("Session changed");
        choice.set({ source, revision: result.document.revision });
      } else {
        const session = draft.key.session;
        const result = await sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as {session_instance: string; keys: ResourceKey[]};
        if (token !== request || !draft.current() || cannotAdd()) return;
        if (result.session_instance !== draft.instance()) throw new Error("Session changed");
        choices.set(result.keys.filter(k => k.kind === "sheet" && k.session === session));
        if (!choices().length) message.set(t("No sheets", "暂无表格"));
      }
    } catch { if (token === request) message.set(t("Cannot read sheet", "无法读取表格")); }
  }
  function add(kind: Block["kind"]) {
    if (cannotAdd()) return;
    const id = newIdempotencyKey();
    const block: Block = kind === "grid" ? { kind, id, grid: { rows: ["1", "2", "3"], columns: ["A", "B", "C"], cells: {} } }
      : kind === "list" ? { kind, id, items: [""] } : { kind, id, text: "" };
    if (draft.stage([{ op: "put_block", block }])) void draft.flush();
  }
  function insert() {
    const selected = choice();
    if (!selected || cannotAdd()) return;
    if (!draft.stage([{ op: "copy_grid", ...selected, block_id: newIdempotencyKey() }])) return;
    ++request;
    choice.set(null); choices.set([]);
    void draft.flush();
  }
  return <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-3">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction label={t("Title", "标题")} disabled={cannotAdd()} onPress={() => add("title")} />
      <PanelAction label={t("Paragraph", "段落")} disabled={cannotAdd()} onPress={() => add("paragraph")} />
      <PanelAction label={t("List", "列表")} disabled={cannotAdd()} onPress={() => add("list")} />
      <PanelAction label={t("New table", "新建表格")} disabled={cannotAdd()} onPress={() => add("grid")} />
      <PanelAction label={t("From sheet", "从已有表格插入")} disabled={cannotAdd()} onPress={() => void choose()} />
    </View>
    <Each of={choices()} key={key => key.id}>{key => <PanelAction label={key().id} disabled={cannotAdd()} onPress={() => void choose(key())} />}</Each>
    <If when={choice()}>{item => <PanelAction label={`${t("Insert independent copy", "插入独立副本")} · ${item().source.id} v${item().revision}`} disabled={cannotAdd()} onPress={insert} />}</If>
    <If when={draft.status() === "rejected"}><Text>{t("Correct or remove the rejected edit before adding a block. To replace a copy, choose Cancel copy.",
      "请先修正或移除被拒绝的操作，再新增内容。如需替换副本，请先点「取消此次复制」。")}</Text></If>
    <If when={message()}><Text>{message()}</Text></If>
    <If when={draft.blocked() === "size"}><Text>{t("Edit or undo exceeds the connection limit. Nothing sent.", "编辑或撤销超出连接限额，未发送。")}</Text></If>
    <Each of={blocks()} key={block => block.id}>{block => <View class="gap-1">
      <If when={block().kind === "grid"} else={<ProseInput block={block() as Prose} draft={draft} readOnly={props.readOnly}
        label={block().kind === "title" ? t("Title", "标题") : block().kind === "list" ? t("List · one item per line", "列表 · 每行一项") : t("Paragraph", "段落")} />}>
        <View class="h-72"><SheetEditor grid={{ ...(block() as Extract<Block, {kind:"grid"}>).grid, kind:"sheet" }} draft={draft.grid(block().id)} readOnly={props.readOnly} chinese={props.chinese} /></View>
      </If>
    </View>}</Each>
  </View></Scroll>;
}
