import { Canvas, cleanup, computed, signal, Text, token, View, type Signal, type ViewRef } from "nsh";
import { PanelAction } from "../../ui";
import type { Translator } from "../../i18n";
import type { Component, Surface } from "./CatalogView";
import { drawSeries } from "./TradeChart";
import { ContinueAnalysis, type AnswerSheets } from "./AnswerSheets";
import { CompositionInput } from "./WorkspaceComposition";

type AnswerComponent = Extract<Component, { type: "text" | "input" | "table" | "chart" }>;
type ValueRow = { label: string; value: number };
type Series = { id: string; multiplier?: string; rows: ValueRow[] };
type Block = Pick<Surface, "complete" | "layout" | "inputs"> & {
  id: string; catalog_version: 2; fallback: string; components: AnswerComponent[]; series: Series[];
};
type Trial = { text: string; accepted: string };
export type AnswerRow = {
  kind: "answer"; key: string; source_seq?: string;
  answer: { session_instance: string; run_id: string; revision: string; block: Block };
  generation?: number;
  edits?: Signal<Map<string, Trial>>;
};

// History snapshots are independently authorized and may reuse live component IDs.
function retainsControls(previous: AnswerRow, row: AnswerRow) {
  if (previous.key !== row.key || (previous.source_seq !== undefined && previous.source_seq !== row.source_seq)) return false;
  if (row.source_seq === undefined) return true; // Live extensions are checked by AnswerStream.
  const block = row.answer.block;
  const components = new Map(block.components.map(item => [item.id, item]));
  return previous.answer.block.components.every(old => {
    const next = components.get(old.id);
    switch (old.type) {
      case "text": return next?.type === "text";
      case "input": return next?.type === "input" && old.label === next.label &&
        previous.answer.block.inputs[old.id] === block.inputs[old.id];
      case "table": case "chart": return next?.type === old.type && old.reference === next.reference;
    }
  });
}

// Keep drafts on the authorized transcript row, including while it is off screen.
export function withAnswerEdits(row: AnswerRow, previous?: AnswerRow): AnswerRow {
  const replaced = previous && !retainsControls(previous, row);
  const generation = (previous?.generation ?? 0) + (replaced ? 1 : 0);
  const retained = replaced ? undefined : previous?.edits;
  return { ...row, generation, edits: retained ?? signal(new Map<string, Trial>()) };
}

export function answerFactor(value: string) {
  return /^[0-9]+$/.test(value) && Number(value) <= 10000 ? Number(value) : null;
}
export function scaleRows(rows: ValueRow[], factor: number | null): ValueRow[] {
  if (factor === null) return [];
  const result = [];
  for (const row of rows) {
    const value = row.value * factor;
    if (!Number.isSafeInteger(value)) return [];
    result.push({ label: row.label, value: value || 0 });
  }
  return result;
}

const PAGE_SIZE = 8;

function AnswerValues(props: { rows: ValueRow[]; t: Translator }) {
  const offset = signal(0);
  const start = () => Math.min(offset(), Math.max(0, Math.floor((props.rows.length - 1) / PAGE_SIZE) * PAGE_SIZE));
  const end = () => Math.min(start() + PAGE_SIZE, props.rows.length);
  return <View class="min-w-0 gap-1">
    <If when={!props.rows.length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_no_data")}</Text></If>
    <Each of={props.rows.slice(start(), end())}>{row => <View class="flex-row flex-wrap justify-between gap-2">
      <Text class="text-foreground">{row().label}</Text><Text class="text-foreground">{String(row().value)}</Text>
    </View>}</Each>
    <If when={props.rows.length > PAGE_SIZE}>
      <Text class="text-xs text-muted-foreground">{props.t("chat.panel.answer_rows", {
        start: String(start() + 1), end: String(end()), total: String(props.rows.length),
      })}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={props.t("chat.panel.answer_previous")} disabled={!start()}
          onPress={() => offset.set(Math.max(0, start() - PAGE_SIZE))} />
        <PanelAction label={props.t("chat.panel.answer_next")} disabled={end() >= props.rows.length}
          onPress={() => { if (end() < props.rows.length) offset.set(end()); }} />
      </View>
    </If>
  </View>;
}

export type OfflineAnswer = { block?: Block; text?: string; incomplete: boolean };

export function offlineBlock(row: AnswerRow) {
  const block = row.answer.block;
  const inputs = Object.fromEntries([
    ...Object.entries(block.inputs),
    ...Array.from(row.edits?.() ?? [], ([id, trial]) => [id, trial.accepted] as const),
  ]);
  return { ...block, inputs };
}

type DisplayRow = AnswerRow | { generation?: undefined; edits?: undefined; answer: { block: Block } };
export function ChatAnswer(props: { row: () => DisplayRow; actions?: AnswerSheets; t: Translator; readOnly?: boolean; onInputFocus?(node: ViewRef): () => void; onInputLayout?(): void }) {
  const composing = signal(false);
  const block = () => props.row().answer.block;
  const initial = (id: string) => Object.hasOwn(block().inputs, id) ? block().inputs[id] : "1";
  const input = (id: string) => props.row().edits?.().get(id)?.text ?? initial(id);
  const layout = computed(() => {
    const components = new Map(block().components.map(item => [item.id, item]));
    const children = new Map<string | undefined, string[]>();
    for (const { id, parent } of block().layout) {
      const siblings = children.get(parent);
      if (siblings) siblings.push(id);
      else children.set(parent, [id]);
    }
    // Keep one keyed list so moving a subtree preserves mounted editors.
    const ordered: AnswerComponent[] = [];
    function visit(parent?: string) {
      for (const id of children.get(parent) ?? []) {
        ordered.push(components.get(id)!);
        visit(id);
      }
    }
    visit();
    const tables = new Set<string>();
    for (const c of ordered) if (c.type === "table") tables.add(c.reference);
    const generation = props.row().generation;
    const display: { key: string; component: AnswerComponent }[] = [];
    const seen = new Set<string>();
    function append(component: AnswerComponent) {
      const id = component.type === "chart" || component.type === "table" ? component.reference : component.id;
      const key = `${generation}/${component.type}/${id}`;
      if (seen.has(key)) return;
      seen.add(key);
      display.push({ key, component });
    }
    // A chart's fallback table shares the explicit table's key and local page.
    for (const component of ordered) {
      append(component);
      if (component.type === "chart" && !tables.has(component.reference)) {
        append({ ...component, type: "table" });
      }
    }
    return display;
  });
  const values = computed(() => new Map(block().series.map(source => [source.id,
    scaleRows(source.rows, source.multiplier ? answerFactor(input(source.multiplier)) : 1)])));
  function Item(p: { component: AnswerComponent }) {
    const c = p.component;
    switch (c.type) {
      case "text": return <Text class="text-foreground">{p.component.type === "text" ? p.component.text : ""}</Text>;
      case "input": {
        if (props.readOnly) return <View class="gap-1">
          <Text class="text-xs text-muted-foreground">{c.label}</Text>
          <Text class="text-foreground">{initial(c.id)}</Text>
        </View>;
        const trial = () => props.row().edits?.().get(c.id);
        const change = (text: string) => {
          const accepted = answerFactor(text) === null ? trial()?.accepted ?? initial(c.id) : text;
          props.row().edits?.update(old => new Map(old).set(c.id, { text, accepted }));
        };
        let editor: ViewRef | undefined;
        let release: (() => void) | undefined;
        cleanup(() => release?.());
        const focus = () => { if (editor) release = props.onInputFocus?.(editor); };
        const finish = () => {
          release?.();
          // Removing an unconfirmed row can dispatch blur after its signal is gone.
          if (!props.row()) return;
          const current = trial();
          if (current && current.text !== current.accepted) change(current.accepted);
        };
        return <View class="gap-1" ref={node => { editor = node; }} onLayout={props.onInputLayout}>
          <CompositionInput label={c.label} value={input(c.id)} onComposition={value => composing.set(value)} change={change} onFocus={focus} onBlur={finish} />
          <If when={input(c.id) !== "" && answerFactor(input(c.id)) === null}>
            <Text class="text-xs text-destructive">{props.t("chat.panel.answer_factor")}</Text>
          </If>
        </View>;
      }
      case "table": {
        const selection = () => {
          const row = props.row();
          if (!props.actions || props.readOnly || !("source_seq" in row) || !row.source_seq || !block().complete ||
              composing() || !values().get(c.reference)?.length) return [];
          const owner = props.actions.owner();
          const series = block().series.find(s => s.id === c.reference);
          if (!owner || !series) return [];
          const id = series.multiplier;
          return [{ owner, row, factor: id ? answerFactor(input(id)) : null, original: id ? initial(id) : "" }];
        };
        return <>
          <AnswerValues rows={values().get(c.reference) ?? []} t={props.t} />
          <Each of={selection()} key={s => JSON.stringify([s.owner, s.row.source_seq, s.row.answer.revision, s.factor])}>{s =>
            <ContinueAnalysis actions={props.actions!} row={s().row} series={c.reference} factor={s().factor} original={s().original} t={props.t} />}
          </Each>
        </>;
      }
      case "chart": {
        const rows = () => values().get(c.reference) ?? [];
        return <View class="min-w-0 gap-1">
          <If when={rows().length > 0}>
            <Canvas accessibilityLabel={props.t("chat.panel.trade_series")} style={{ width: "100%", height: 144 }}
              draw={(cx, { width, height }) => {
                cx.clearRect(0, 0, width, height);
                cx.fillStyle = cx.strokeStyle = token("foreground"); cx.lineWidth = 2;
                drawSeries(cx, rows().map(row => row.value), width, height);
              }} />
          </If>
        </View>;
      }
    }
  }
  return <View class="min-w-0 gap-3 py-2">
    <Each of={layout()} key={item => item.key}>{item => <Item component={item().component} />}</Each>
  </View>;
}
