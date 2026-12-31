import type { DesignReviewModel } from "aleph/panel";
import { Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelInput } from "../../ui";
import type { DrawingShape } from "./canvasDrawing";
import { preparePreview } from "./designReviewDrawing";

export type Source = { canvas_id: string; revision: string };
export type Interaction = { input: string; action: "filter" | "toggle"; targets: string[] };
type Origin = { source: Source; element_id: string };
export type Composition = { appearance: Origin; layout: Origin; behavior: Source; interaction: Interaction };
export const sameSource = (a: Source, b: Source) => a.canvas_id === b.canvas_id && a.revision === b.revision;
type Preview = { source: Source | null; title?: string; shapes: DrawingShape[] };

export function prototypeDrawing(model: DesignReviewModel, source: Source | null, rule?: Interaction | null) {
  const value = model.preview(source) as Preview;
  if (source ? !value.source || !sameSource(value.source, source) : value.source !== null) throw new Error("Invalid preview");
  const targets = new Set(rule?.targets);
  function render(query: string, expanded: boolean) {
    const ids = rule ? model.visibleTargets(source, query, expanded) as string[] : [];
    if (!Array.isArray(ids)) throw new Error("Invalid prototype");
    const visible = new Set(ids);
    const hidden = (id: string) => targets.has(id) && !visible.has(id);
    const shapes = rule ? value.shapes.filter(shape => !hidden(shape.id)) : value.shapes;
    const elements = new Set<string>(), seen = new Set<string>();
    for (const { id, type, w, h } of shapes) {
      if (seen.has(id)) elements.delete(id);
      else if (/^[A-Za-z0-9_-]{1,64}$/.test(id) && ["text", "note", "geo"].includes(type) && w > 0 && h > 0) elements.add(id);
      seen.add(id);
    }
    return { ...value, shapes, elements, query, expanded, visible, hidden, ...preparePreview(shapes) };
  }
  return { rule, render, ...render("", false) };
}
export type Drawing = ReturnType<typeof prototypeDrawing>;

export function CombinedOrigins(props: { t: Translator; composition: Composition; options: { source: Source }[] }) {
  const label = (source: Source, element: string) => {
    const number = String(props.options.findIndex(option => sameSource(option.source, source)) + 1);
    return `${props.t("chat.panel.review_option", { number })} · v${source.revision} · ${element}`;
  };
  return <View class="gap-1">
    <Text>{props.t("chat.panel.review_combined_readonly")}</Text>
    <Text>{props.t("chat.panel.review_appearance", { origin: label(props.composition.appearance.source, props.composition.appearance.element_id) })}</Text>
    <Text>{props.t("chat.panel.review_position", { origin: label(props.composition.layout.source, props.composition.layout.element_id) })}</Text>
    <Text>{props.t("chat.panel.review_behavior", { origin: label(props.composition.behavior, props.composition.interaction.input) })}</Text>
  </View>;
}

export function PrototypeControls(props: {
  t: Translator; drawing: Drawing; disabled: boolean; update(query: string, expanded: boolean): void;
  composition(active: boolean): void;
}) {
  return <View class="gap-1">
    <Text>{props.t("chat.panel.review_input", { id: props.drawing.rule!.input })}</Text>
    <If when={props.drawing.rule?.action === "filter"}>
      <PanelInput accessibilityLabel={props.t("chat.panel.review_filter")} placeholder={props.t("chat.panel.review_filter")}
        value={props.drawing.query} disabled={props.disabled}
        onChange={({ value }) => props.update(value, false)} onBlur={() => props.composition(false)}
        onCompositionChange={({ composing }) => props.composition(composing)} />
    </If>
    <If when={props.drawing.rule?.action === "toggle"}>
      <PanelAction disabled={props.disabled} label={props.t(props.drawing.expanded ? "chat.panel.review_hide" : "chat.panel.review_show")}
        onPress={() => props.update("", !props.drawing.expanded)} />
    </If>
    <Text>{props.t("chat.panel.review_results", { total: String(props.drawing.visible.size) })}</Text>
  </View>;
}
