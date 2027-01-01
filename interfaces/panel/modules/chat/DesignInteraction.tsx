import { signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelStatus } from "../../ui";
import type { Drawing, Interaction } from "./DesignPrototype";

const MAX_TARGETS = 32;
const PAGE_SIZE = 24;

// Rust str::trim uses Unicode White_Space, which differs from JavaScript trim.
export function hasReviewText(value: string | undefined) {
  return /\P{White_Space}/u.test(value ?? "");
}

export function interactionDraft(drawing: Drawing) {
  const rule = drawing.rule;
  return {
    source: drawing.source!, original: rule,
    input: signal(rule?.input ?? ""), action: signal<Interaction["action"] | null>(rule?.action ?? null),
    targets: signal(rule?.targets ?? []), offset: signal(0),
  };
}
export type InteractionDraft = ReturnType<typeof interactionDraft>;
export function sameInteraction(a: Interaction | null | undefined, b: Interaction | null | undefined) {
  return a === b || (!!a && !!b && a.input === b.input && a.action === b.action &&
    a.targets.length === b.targets.length && a.targets.every((id, i) => id === b.targets[i]));
}

export function DesignInteraction(props: {
  t: Translator; drawing: Drawing; draft: InteractionDraft; disabled: boolean;
  cancel(): void; save(rule: Interaction | null): void;
}) {
  const { input, targets, action, offset, original, source } = props.draft;
  const choices = props.drawing.candidates;
  const results = new Set(choices.filter(shape => hasReviewText(shape.text)).map(shape => shape.id));
  const available = choices.length >= 2 && results.size > 0;
  function toggle(id: string) {
    const list = targets();
    if (list.includes(id)) targets.set(list.filter(item => item !== id));
    else if (id !== input() && results.has(id) && list.length < MAX_TARGETS) targets.set([...list, id]);
  }
  function change(): Interaction | null {
    const mode = action(), list = targets();
    if (!mode || !input() || !choices.some(shape => shape.id === input()) || !list.length || list.length > MAX_TARGETS ||
        !list.every(id => id !== input() && results.has(id))) return null;
    const rule = { input: input(), action: mode, targets: list };
    return sameInteraction(original, rule) ? null : rule;
  }
  return <View class="gap-2">
    <Text>{props.t("chat.panel.review_canvas", { id: source.canvas_id, revision: source.revision })}</Text>
    <If when={!available}><PanelStatus message={props.t("chat.panel.review_rule_unavailable")} /></If>
    <If when={available}><View class="gap-2">
      <Text>{props.t("chat.panel.review_rule_help")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={props.t("chat.panel.review_filter_action")} tone={action() === "filter" ? "primary" : "neutral"} onPress={() => action.set("filter")} />
        <PanelAction label={props.t("chat.panel.review_toggle")} tone={action() === "toggle" ? "primary" : "neutral"} onPress={() => action.set("toggle")} />
      </View>
      <If when={choices.length > PAGE_SIZE}><View class="flex-row flex-wrap gap-2">
        <PanelAction label={props.t("chat.panel.review_previous_elements")} disabled={!offset()} onPress={() => offset.set(offset() - PAGE_SIZE)} />
        <Text>{`${offset() + 1}–${Math.min(offset() + PAGE_SIZE, choices.length)} / ${choices.length}`}</Text>
        <PanelAction label={props.t("chat.panel.review_next_elements")} disabled={offset() + PAGE_SIZE >= choices.length} onPress={() => offset.set(offset() + PAGE_SIZE)} />
      </View></If>
      <Each of={choices.slice(offset(), offset() + PAGE_SIZE)}>{shape => <View class="gap-1">
        <Text>{shape().text
          ? props.t("chat.panel.review_shape_text", { id: shape().id, text: shape().text! })
          : props.t("chat.panel.review_shape_position", { id: shape().id, x: String(shape().x), y: String(shape().y) })}</Text>
        <If when={props.drawing.hidden(shape().id)}><Text>{props.t("chat.panel.review_rule_hidden")}</Text></If>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={input() === shape().id
            ? props.t("chat.panel.review_selected_input", { id: shape().id })
            : props.t("chat.panel.review_choose_input", { id: shape().id })}
            disabled={targets().includes(shape().id)} onPress={() => input.set(input() === shape().id ? "" : shape().id)} />
          <PanelAction label={targets().includes(shape().id)
            ? props.t("chat.panel.review_selected_result", { id: shape().id })
            : props.t("chat.panel.review_choose_result", { id: shape().id })}
            disabled={input() === shape().id || !results.has(shape().id) || (targets().length === MAX_TARGETS && !targets().includes(shape().id))}
            onPress={() => toggle(shape().id)} />
        </View>
      </View>}</Each>
      <Text>{`${targets().length} / ${MAX_TARGETS}`}</Text>
      <PanelAction tone="primary" label={props.t("chat.panel.review_save_rule")} disabled={props.disabled || !change()}
        onPress={() => { const rule = change(); if (rule) props.save(rule); }} />
    </View></If>
    <If when={original}><PanelAction label={props.t("chat.panel.review_remove_rule")} disabled={props.disabled} onPress={() => props.save(null)} /></If>
    <PanelAction label={props.t("chat.panel.review_cancel_rule")} onPress={props.cancel} />
  </View>;
}
