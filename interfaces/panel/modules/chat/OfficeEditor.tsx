import { messageSignal, type Translator } from "../../i18n";
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelInput, panelInputClass } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { SheetEditor, cellInput } from "./SheetEditor";
import { readSheet, type Block, type Draft, type ResourceKey } from "./workbenchDraft";
import type { SourceFeedback } from "./workspaceSelection";

type Props = { feedback?: SourceFeedback; interact?(): void; sdk: PanelSdk; draft: Draft; t: Translator; readOnly: boolean };
type Prose = Exclude<Block, { kind: "grid" }>;
function ProseInput(props: { interact?(): void; block: Prose; label: string; draft: Draft; readOnly: boolean }) {
  const { draft } = props;
  const value = () => {
    const block = props.block;
    for (const op of draft.visibleEdits().reverse()) {
      if (op.op === "put_block" && op.block.id === block.id && op.block.kind !== "grid")
        return op.block.kind === "list" ? op.block.items.join("\n") : op.block.text;
    }
    return block.kind === "list" ? block.items.join("\n") : block.text;
  };
  let base: string | undefined;
  const input = cellInput(value(), text => {
    const block = props.block;
    draft.stage([{ op: "put_block", block: block.kind === "list" ? { ...block, items: text.split("\n") } : { ...block, text } }], base);
  }, draft.composing.set);
  cleanup(input.blur);
  return <PanelInput class={`${panelInputClass()} ${props.block.kind === "title" ? "font-bold text-lg" : ""}`}
    accessibilityLabel={props.label} placeholder={props.label} value={value()} disabled={props.readOnly} multiline={props.block.kind !== "title"}
    onFocus={() => { props.interact?.(); input.focus(value()); }} onBlur={() => { input.blur(); base = undefined; }}
    onCompositionChange={({composing}) => {
      if (composing) base = draft.document()?.revision;
      input.composition(composing);
      if (!composing) base = undefined;
    }} onChange={({value}) => input.change(value)} />;
}

export function OfficeEditor(props: Props) {
  const { draft, sdk } = props;
  const { t } = props;
  const blocks = () => {
    const body = draft.document()?.body;
    return body?.kind === "document" ? body.blocks : [];
  };
  const paragraphNumbers = computed(() => {
    const numbers = new Map<string, string>();
    let number = 0;
    for (const block of blocks()) {
      if (block.kind === "paragraph") numbers.set(block.id, String(++number));
    }
    return numbers;
  });
  function paragraph(block: Block) {
    const doc = draft.document(), feedback = props.feedback;
    if (!feedback || !doc || block.kind !== "paragraph" || !block.id.trim() || !block.text.trim()) return;
    const ready = () => draft.current() && draft.document() === doc && draft.status() === "saved" && !draft.composing();
    const number = paragraphNumbers().get(block.id);
    if (!number || !ready()) return;
    return {
      label: t("chat.panel.return_numbered_paragraph", { number }),
      send: () => feedback({ key: draft.key, revision: doc.revision, selection: { type: "paragraph", block: block.id } },
        `${t("chat.panel.feedback_paragraph", { number })} · v${doc.revision}`, ready),
    };
  }
  const choices = signal<ResourceKey[]>([]);
  const choice = signal<{ source: ResourceKey; revision: string } | null>(null);
  const message = messageSignal(props.t);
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
        if (!choices().length) message.set({ key: "chat.panel.office_editor_no_sheets", args: undefined });
      }
    } catch { if (token === request) message.set({ key: "chat.panel.office_editor_cannot_read_sheet", args: undefined }); }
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
  return <Scroll class="flex-1 min-h-0" scrollbar onScroll={({ offset }) => { if (offset.y) props.interact?.(); }}><View class="gap-3">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction label={t("chat.panel.office_editor_title")} disabled={cannotAdd()} onPress={() => add("title")} />
      <PanelAction label={t("chat.panel.office_editor_paragraph")} disabled={cannotAdd()} onPress={() => add("paragraph")} />
      <PanelAction label={t("chat.panel.office_editor_list")} disabled={cannotAdd()} onPress={() => add("list")} />
      <PanelAction label={t("chat.panel.office_editor_new_table")} disabled={cannotAdd()} onPress={() => add("grid")} />
      <PanelAction label={t("chat.panel.office_editor_from_sheet")} disabled={cannotAdd()} onPress={() => void choose()} />
    </View>
    <Each of={choices()} key={key => key.id}>{key => <PanelAction label={key().id} disabled={cannotAdd()} onPress={() => void choose(key())} />}</Each>
    <If when={choice()}>{item => <PanelAction label={t("chat.panel.insert_copy_version", { id: String(item().source.id), revision: String(item().revision) })} disabled={cannotAdd()} onPress={insert} />}</If>
    <If when={draft.status() === "rejected"}><Text>{t("chat.panel.office_editor_correct_or_remove_the_rejected_edit")}</Text></If>
    <If when={message()}><Text>{message()}</Text></If>
    <If when={draft.blocked() === "size"}><Text>{t("chat.panel.sheet_editor_edit_or_undo_exceeds_the_connection")}</Text></If>
    <Each of={blocks()} key={block => block.id}>{block => <View class="gap-1">
      <If when={block().kind === "grid"} else={<ProseInput interact={props.interact} block={block() as Prose} draft={draft} readOnly={props.readOnly}
        label={block().kind === "title" ? t("chat.panel.office_editor_title") : block().kind === "list" ? t("chat.panel.office_editor_list_one_item_per_line") : t("chat.panel.office_editor_paragraph")} />}>
        <View class="h-72"><SheetEditor interact={props.interact} grid={{ ...(block() as Extract<Block, {kind:"grid"}>).grid, kind:"sheet" }} draft={draft.grid(block().id)} readOnly={props.readOnly} t={props.t} /></View>
      </If>
      <If when={paragraph(block())}>{quote => <PanelAction label={t("chat.panel.return_paragraph")}
        accessibilityLabel={quote().label} onPress={() => quote().send()} />}</If>
    </View>}</Each>
  </View></Scroll>;
}
