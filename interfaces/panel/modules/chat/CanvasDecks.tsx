import type { Translator } from "../../i18n";
import { signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSection } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { moveDeckSlide } from "./canvasGeometry";

export type CanvasDeck = { id: string; title: string; frame_ids: string[] };
type Frame = { id: string; title?: string };

// Initial content is persisted in the document independently of the UI locale.
const DEFAULT_DECK_TITLE = "New deck";

export function CanvasDecks(props: {
  t: Translator;
  decks(): CanvasDeck[];
  frames(): Frame[];
  ready(): boolean;
  commit(op: unknown): void;
  present(deck: string): void;
}) {
  const selected = signal<string | null>(null);
  const draft = signal("");
  const deck = () => props.decks().find(item => item.id === selected());
  const title = (id: string) => props.frames().find(frame => frame.id === id)?.title || id;
  const save = (value: CanvasDeck) => props.commit({ op: "upsert_deck", deck: value });
  function move(index: number, direction: -1 | 1) {
    const current = deck();
    if (!current) return;
    const ids = moveDeckSlide(current.frame_ids, index, direction);
    if (ids) save({ ...current, frame_ids: ids });
  }
  return <View class="gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <PanelAction disabled={!props.ready()} onPress={() => {
        const value = { id: newIdempotencyKey(), title: DEFAULT_DECK_TITLE, frame_ids: [] };
        selected.set(value.id);
        draft.set(value.title);
        save(value);
      }} label={props.t("chat.panel.canvas_new_deck")} />
      <Each of={props.decks()} key={item => item.id}>{item => <View class="flex-row gap-2">
        <PanelAction disabled={!props.ready()} accessibilityLabel={props.t("chat.panel.canvas_edit_deck", { title: String(item().title) })} onPress={() => {
          selected.set(item().id); draft.set(item().title);
        }} label={item().title} />
        <PanelAction disabled={!props.ready() || !item().frame_ids.some(id => props.frames().some(frame => frame.id === id))}
          accessibilityLabel={props.t("chat.panel.canvas_present_deck", { title: String(item().title) })} onPress={() => props.present(item().id)} label={props.t("chat.panel.canvas_present")} />
      </View>}</Each>
    </View>
    <If when={deck()}>{current => <PanelSection>
      <View class="flex-row flex-wrap gap-2">
        <PanelInput accessibilityLabel={props.t("chat.panel.canvas_deck_title")} value={draft()} onChange={({ value }) => draft.set(value)} />
        <PanelAction disabled={!props.ready() || !draft().trim()} onPress={() => save({ ...current(), title: draft().trim() })} label={props.t("chat.panel.canvas_save_deck_title")} />
        <PanelAction disabled={!props.ready()} onPress={() => props.commit({ op: "delete_deck", id: current().id })} tone="danger" label={props.t("chat.panel.canvas_delete_deck")} />
        <PanelAction onPress={() => selected.set(null)} label={props.t("chat.panel.canvas_close_deck")} />
      </View>
      <Each of={current().frame_ids} key={id => id}>{(id, index) => <View class="flex-row flex-wrap items-center gap-2">
        <Text>{index() + 1}. {title(id())}</Text>
        <PanelAction accessibilityLabel={props.t("chat.panel.canvas_earlier_slide", { title: String(title(id())) })} disabled={!props.ready() || index() === 0} onPress={() => move(index(), -1)} label={props.t("chat.panel.canvas_earlier")} />
        <PanelAction accessibilityLabel={props.t("chat.panel.canvas_later_slide", { title: String(title(id())) })} disabled={!props.ready() || index() === current().frame_ids.length - 1} onPress={() => move(index(), 1)} label={props.t("chat.panel.canvas_later")} />
        <PanelAction accessibilityLabel={props.t("chat.panel.canvas_remove_title", { title: String(title(id())) })} disabled={!props.ready()}
          onPress={() => save({ ...current(), frame_ids: current().frame_ids.filter(frame => frame !== id()) })} label={props.t("chat.panel.canvas_remove_slide")} />
      </View>}</Each>
      <Each of={props.frames().filter(frame => !current().frame_ids.includes(frame.id))} key={frame => frame.id}>{frame =>
        <PanelAction disabled={!props.ready()} accessibilityLabel={props.t("chat.panel.canvas_add_slide", { title: String(frame().title || frame().id) })}
          onPress={() => save({ ...current(), frame_ids: [...current().frame_ids, frame().id] })}><Text>{props.t("chat.panel.canvas_add", { title: frame().title || frame().id })}</Text></PanelAction>
      }</Each>
      <If when={!props.frames().length}><Text class="text-sm text-muted-foreground">{props.t("chat.panel.canvas_deck_hint")}</Text></If>
    </PanelSection>}</If>
  </View>;
}
