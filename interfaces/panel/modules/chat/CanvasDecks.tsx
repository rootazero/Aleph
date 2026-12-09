import { signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSection } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { moveDeckSlide } from "./canvasGeometry";

export type CanvasDeck = { id: string; title: string; frame_ids: string[] };
type Frame = { id: string; title?: string };

export function CanvasDecks(props: {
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
        const value = { id: newIdempotencyKey(), title: "New deck", frame_ids: [] };
        selected.set(value.id);
        draft.set(value.title);
        save(value);
      }} label="New deck" />
      <Each of={props.decks()} key={item => item.id}>{item => <View class="flex-row gap-2">
        <PanelAction disabled={!props.ready()} accessibilityLabel={`Edit deck ${item().title}`} onPress={() => {
          selected.set(item().id); draft.set(item().title);
        }} label={item().title} />
        <PanelAction disabled={!props.ready() || !item().frame_ids.some(id => props.frames().some(frame => frame.id === id))}
          accessibilityLabel={`Present deck ${item().title}`} onPress={() => props.present(item().id)} label="Present" />
      </View>}</Each>
    </View>
    <If when={deck()}>{current => <PanelSection>
      <View class="flex-row flex-wrap gap-2">
        <PanelInput accessibilityLabel="Deck title" value={draft()} onChange={({ value }) => draft.set(value)} />
        <PanelAction disabled={!props.ready() || !draft().trim()} onPress={() => save({ ...current(), title: draft().trim() })} label="Save deck title" />
        <PanelAction disabled={!props.ready()} onPress={() => props.commit({ op: "delete_deck", id: current().id })} tone="danger" label="Delete deck" />
        <PanelAction onPress={() => selected.set(null)} label="Close deck editor" />
      </View>
      <Each of={current().frame_ids} key={id => id}>{(id, index) => <View class="flex-row flex-wrap items-center gap-2">
        <Text>{index() + 1}. {title(id())}</Text>
        <PanelAction accessibilityLabel={`Move slide ${title(id())} earlier`} disabled={!props.ready() || index() === 0} onPress={() => move(index(), -1)} label="Earlier" />
        <PanelAction accessibilityLabel={`Move slide ${title(id())} later`} disabled={!props.ready() || index() === current().frame_ids.length - 1} onPress={() => move(index(), 1)} label="Later" />
        <PanelAction accessibilityLabel={`Remove slide ${title(id())}`} disabled={!props.ready()}
          onPress={() => save({ ...current(), frame_ids: current().frame_ids.filter(frame => frame !== id()) })} label="Remove slide" />
      </View>}</Each>
      <Each of={props.frames().filter(frame => !current().frame_ids.includes(frame.id))} key={frame => frame.id}>{frame =>
        <PanelAction disabled={!props.ready()} accessibilityLabel={`Add slide ${frame().title || frame().id}`}
          onPress={() => save({ ...current(), frame_ids: [...current().frame_ids, frame().id] })}><Text>Add {frame().title || frame().id}</Text></PanelAction>
      }</Each>
      <If when={!props.frames().length}><Text class="text-sm text-muted-foreground">Add slide frames to build a deck.</Text></If>
    </PanelSection>}</If>
  </View>;
}
