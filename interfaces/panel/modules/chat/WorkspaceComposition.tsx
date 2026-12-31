import { completeOwner, type LineRange } from "./workspaceReferences";
import { EvidenceView, containsLines } from "./EvidenceView";
import { GridRange, SelectionTrend, type ReadCells, type Trend } from "./GridTrend";
import { cleanup, computed, signal, Text, View, type JSX } from "nsh";
import { SimulationChart, SimulationRisk, type ReadRisk, type RiskQuery } from "./SimulationComposition";
import type { Translator } from "../../i18n";
import { PanelAction, PanelInput } from "../../ui";
import { TradeChart, type Viewport } from "./TradeChart";
import type { CatalogRead, Component, Reference, Surface, catalogDraft } from "./CatalogView";
import { validTime, type TimeRange, canQuote, type Binding, type Range, type Selection } from "./workspaceSelection";

type CurrentSource = CatalogRead["sources"][number] & { binding?: Binding; range?: Range };
export type CatalogControls = {
  lineFeedback?(range: LineRange, summary: string): void;
  evidenceSession?: string; splitAt?(width: number): boolean;
  openSource?(ref: Reference): void;
  sourceAvailable?(ref: Reference): boolean;
  readCells?: ReadCells; sheetVersion?: string;
  timeFeedback?(ref: Reference, selection: TimeRange, selected: () => boolean): (() => void) | undefined;
  readRisk?: ReadRisk; marketVersion?: string;
  interact?(): void; draft: ReturnType<typeof catalogDraft>; onReview(id: string): void; refresh(id: string, revision: string): void;
};
export type CompositionProps = {
  t: Translator; surface: Surface; sources: CurrentSource[]; readOnly: boolean;
} & ({ controls?: never; select(pick: Selection): void; open(source: Binding): void } |
     { controls: CatalogControls; select?: never; open?: never });

type Item = { component: Component; ref?: Reference; source?: CurrentSource };
export function CompositionInput(props: { label: string; value: string; disabled?: boolean; onComposition?(composing: boolean): void; onFocus?(): void; onBlur?(): void; change(value: string): void }) {
  return <View class="gap-1"><Text class="text-foreground">{props.label}</Text>
    <PanelInput accessibilityLabel={props.label} disabled={props.disabled} value={props.value}
      onCompositionChange={({ composing }) => props.onComposition?.(composing)} onFocus={props.onFocus} onBlur={props.onBlur} onChange={({ value }) => props.change(value)} /></View>;
}

export function currentSource<T extends Omit<CurrentSource, "id" | "rows">>(ref: Reference, source?: T): T | undefined {
  const binding = source?.binding;
  if (binding && (binding.session !== ref.key.session || binding.kind !== ref.key.kind ||
    binding.id !== ref.key.id || binding.revision !== ref.revision)) return undefined;
  return ref.available === true && source?.revision === ref.revision && source.key?.session === ref.key.session &&
    source.key.kind === ref.key.kind && source.key.id === ref.key.id ? source : undefined;
}

function supported(component: Component, version: number, ref?: Reference) {
  if (version !== 1 && version !== 2) return false;
  const kind = ref?.key.kind;
  switch (component.type) {
    case "input": case "design_selection": case "text": return true;
    case "button": return component.action?.type === "send_to_chat" || component.action?.type === "save_inputs";
    case "chart": case "table": return kind === "sheet" || kind === "simulation";
    case "embed":
      if (version !== 2) return false;
      switch (component.role) {
        case "grid": case "trend": return kind === "sheet";
        case "diagnostic": case "diff": case "verification": return kind === "evidence";
        case "paragraph": return kind === "document";
        case "price_chart": case "risk_table": return kind === "simulation";
        default: return false;
      }
    default: return false;
  }
}

export function indexComposition(surface: Surface, sources: CurrentSource[]) {
  const items = new Map<string, Item>();
  const byId = new Map(sources.map(source => [source.id, source]));
  const references = new Map<string, { ref: Reference; source?: CurrentSource }>();
  let blocked = false;
  for (const ref of surface.references) {
    let source = currentSource(ref, byId.get(ref.id));
    if (ref.key.kind === "evidence" && (!surface.complete || typeof ref.id !== "string" || !ref.id.trim() ||
      typeof ref.revision !== "string" || !/^[1-9]\d*$/.test(ref.revision) ||
      surface.references.filter(r => r.id === ref.id).length !== 1 || sources.filter(s => s.id === ref.id).length !== 1 ||
      source?.available === false || !completeOwner(source?.owner) || source.owner.session !== ref.key.session ||
      source.owner.message !== ref.key.id)) source = undefined;
    if (!source) blocked = true;
    references.set(ref.id, { ref, source });
  }
  for (const component of surface.components) {
    const link = "reference" in component ? references.get(component.reference) : undefined;
    if (!supported(component, surface.catalog_version, link?.ref)) { blocked = true; continue; }
    items.set(component.id, { component, ...link });
  }
  function canMove(id: string) {
    const item = items.get(id);
    return !!item && (!item.ref || !!item.source);
  }
  return { items, canMove, blocked: blocked || surface.layout.some(item => !items.has(item.id)) };
}

function uniqueDiff(surface: Surface, reference: string) {
  return surface.components.filter(c => c.type === "embed" && c.role === "diff" && c.reference === reference).length === 1;
}

export function currentLines(read: CatalogRead, range: LineRange) {
  const surface = read.document.body;
  if (surface.kind !== "surface" || !uniqueDiff(surface, range.reference)) return false;
  const index = indexComposition(surface, read.sources);
  const item = Array.from(index.items.values()).find(({ component: c }) =>
    c.type === "embed" && c.role === "diff" && c.reference === range.reference);
  return !!item?.source && !index.blocked && containsLines(item.source, range);
}

function SourceView(props: { t: Translator; reference: Reference; source?: CurrentSource; chart: boolean; readOnly: boolean; refresh?(id: string, revision: string): void }) {
  const ref = () => props.reference;
  const rows = () => props.source?.rows ?? [];
  const next = signal("");
  const selected = signal("");
  const series = computed(() => rows().flatMap((row, i) => {
    const value = row.at(-1);
    if (!value?.trim() || !Number.isFinite(Number(value)) || Math.abs(Number(value)) > Number.MAX_SAFE_INTEGER) return [];
    return [{ symbol: ref().key.kind === "simulation" ? row[0] : ref().key.id, timestamp: ref().key.kind === "simulation" ? row[1] : i + 1,
      close: value }];
  }));
  const symbols = computed(() => [...new Set(series().map(bar => bar.symbol))]);
  const symbol = computed(() => symbols().includes(selected()) ? selected() : symbols()[0]);
  function Chart() {
    const viewport = signal<Viewport>({ end: null, count: 30 });
    return <TradeChart t={props.t} series={true} bars={series().filter(bar => bar.symbol === symbol())} viewport={viewport()} lines={[]} limit="" readOnly={true}
      onViewport={v => viewport.set(v)} onLines={() => {}} onPricePreview={() => {}} />;
  }
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{props.t("chat.panel.catalog_version", { id: String(ref().key.id), revision: String(ref().revision) })}</Text>
    <If when={!ref().available}>
      <Text class="text-foreground">{props.t("chat.panel.catalog_hidden")}</Text>
      <If when={!props.readOnly && !!props.refresh}>
        <PanelInput accessibilityLabel={props.t("chat.panel.catalog_revision")} placeholder={props.t("chat.panel.catalog_enter_version")} value={next()} onChange={({value}) => next.set(value)} />
        <PanelAction label={props.t("chat.panel.catalog_use_version")} disabled={!/^[1-9]\d*$/.test(next())} onPress={() => props.refresh?.(ref().id, next())} />
      </If>
    </If>
    <If when={ref().available && !rows().length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_no_data")}</Text></If>
    <If when={rows().length > 0}>
      <Text class="text-xs text-muted-foreground">{props.t(ref().key.kind === "document" ? "chat.panel.catalog_paragraph_limit" : "chat.panel.catalog_limit")}</Text>
      <If when={props.chart}>
        <Text class="text-xs text-muted-foreground">{series().length ? props.t("chat.panel.catalog_last") : props.t("chat.panel.catalog_empty_chart")}</Text>
        <If when={ref().key.kind === "simulation" && series().length > 0}>
          <Text class="text-foreground">{props.t("chat.panel.catalog_symbol", { symbol: String(symbol()) })}</Text>
          <View class="flex-row flex-wrap gap-1">
            <Each of={symbols()} key={s => s}>{s => <PanelAction label={s()} onPress={() => selected.set(s())} />}</Each>
          </View>
        </If>
        <If when={series().length > 0}>
          <Each of={[JSON.stringify([ref().key, ref().revision, symbol()])]} key={id => id}>{() => <Chart />}</Each>
        </If>
      </If>
      <If when={!props.chart}>
        <Each of={rows()}>{row => <View class="flex-row border-b border-border gap-1">
          <Each of={row()}>{cell => <Text class="flex-1 text-xs text-foreground">{cell()}</Text>}</Each>
        </View>}</Each>
      </If>
    </If>
  </View>;
}

export function WorkspaceComposition(props: CompositionProps): JSX.Element {
  const index = computed(() => indexComposition(props.surface, props.sources));
  type MarketSelection = Pick<RiskQuery, "symbol" | "start" | "end">;
  const trends = signal(new Map<string, { grid: string; results: Map<string, Trend> }>());
  const windows = signal(new Map<string, MarketSelection>());
  const draft = () => props.controls?.draft;
  const layout = () => draft()?.layout() ?? props.surface.layout;
  const inputs = () => draft()?.inputs() ?? props.surface.inputs;
  const composing = signal(false);
  const locked = () => props.readOnly || !props.surface.complete || !draft() || draft()?.busy() === true;
  const movable = (id: string) => !locked() && index().canMove(id);
  function move(item: Surface["layout"][number], index: number) {
    if (movable(item.id) && index >= 0 && index < layout().length) draft()?.stage({ op: "move_component", ...item, index });
  }
  const canReview = () => !locked() && !draft()?.dirty() && !index().blocked;
  function ItemView(p: { item: Item }) {
    const c = p.item.component;
    const label = () => "label" in p.item.component ? p.item.component.label : "";
    const current = () => index().items.get(c.id);
    const active = () => !locked() && current()?.component.type === c.type;
    switch (c.type) {
      case "text": return <Text class="text-foreground">{p.item.component.type === "text" ? p.item.component.text : ""}</Text>;
      case "input": return <CompositionInput label={label()} disabled={locked()} value={Object.hasOwn(inputs(), c.id) ? inputs()[c.id] : ""}
        onComposition={composing.set} onBlur={() => composing.set(false)} onFocus={props.controls?.interact} change={value => { if (active()) draft()?.input(c.id, value); }} />;
      case "design_selection": return <View class="flex-row flex-wrap gap-1">
        <Each of={p.item.component.type === "design_selection" ? p.item.component.options : []}>{option => <PanelAction label={(inputs()[c.id] === option() ? "✓ " : "") + option()}
          disabled={locked()} onPress={() => { if (active()) draft()?.input(c.id, option()); }} />}</Each></View>;
      case "button": return <PanelAction label={props.t("chat.panel.catalog_review", { label: label() })}
        disabled={!canReview()} onPress={() => { if (active() && canReview()) props.controls?.onReview(c.id); }} />;
      case "table": case "chart": case "embed": {
        const binding = () => props.open && current()?.source?.binding;
        function selection(): Selection | undefined {
          const source = binding(), range = current()?.source?.range;
          if (!source || !range || props.readOnly || !props.surface.complete) return;
          const pick = { source, component: c.id, range };
          return canQuote(pick, source) ? pick : undefined;
        }
        function SourceActions() {
          return <If when={binding() && props.surface.complete}><View class="flex-row flex-wrap gap-1">
            <PanelAction label={props.t("chat.panel.catalog_open_source")} onPress={() => { const b = binding(); if (b && props.surface.complete) props.open?.(b); }} />
            <If when={selection()}><PanelAction label={props.t("chat.panel.catalog_select_range")}
              onPress={() => { const pick = selection(); if (pick) props.select?.(pick); }} /></If>
          </View></If>;
        }
        if (c.type === "embed" && (c.role === "diff" || c.role === "diagnostic" || c.role === "verification")) {
          const role = c.role;
          return <EvidenceView t={props.t} role={role} splitAt={width => props.controls?.splitAt?.(width) ?? false}
            reference={c.reference} feedback={!composing() && canReview() && uniqueDiff(props.surface, c.reference) ? props.controls?.lineFeedback : undefined}
            source={props.controls?.evidenceSession === p.item.ref?.key.session ? p.item.source : undefined} />;
        }
        if (c.type === "embed" && (c.role === "price_chart" || c.role === "risk_table")) {
          const ref = p.item.ref!;
          const id = JSON.stringify([props.controls?.marketVersion, ref.id, ref.key, ref.revision]);
          function select(value?: MarketSelection) {
            const next = new Map(windows());
            if (value) next.set(id, value); else next.delete(id);
            windows.set(next);
          }
          function quoteWindow() {
            const selected = windows().get(id), feedback = props.controls?.timeFeedback;
            if (!feedback || !selected || ref.key.kind !== "simulation") return;
            const range = { type: "time" as const, ...selected };
            if (validTime(range)) return feedback(ref, range, () => windows().get(id) === selected);
          }
          if (c.role === "price_chart") cleanup(() => select());
          return <View class="gap-1">
            <Text class="text-xs text-muted-foreground">{props.t("chat.panel.catalog_version", { id: ref.key.id, revision: ref.revision })}</Text>
            <If when={!p.item.source || !props.surface.complete}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_hidden")}</Text></If>
            <If when={p.item.source && props.surface.complete}>{() => c.role === "price_chart" ?
              <SimulationChart quote={quoteWindow()} t={props.t} rows={p.item.source!.rows ?? []} selection={windows().get(id)} select={select} /> :
              <SimulationRisk t={props.t} component={c.id} reference={ref} selection={windows().get(id)} read={props.controls?.readRisk} empty={!p.item.source!.rows?.length} />}</If>
            <SourceActions />
          </View>;
        }
        if (c.type === "embed" && c.role === "trend") {
          return <If when={p.item.source && props.controls?.readCells && props.surface.complete ? trends().get(c.reference)?.results.get(c.id) : undefined}
            else={<Text class="text-muted-foreground">{props.t(p.item.source && props.controls?.readCells ? "chat.panel.trend_hint" : "chat.panel.catalog_hidden")}</Text>}>
            {result => <SelectionTrend t={props.t} result={result()} />}
          </If>;
        }
        const report = c.type === "embed" && (c.role === "grid" || c.role === "paragraph");
        const ref = p.item.ref!;
        let mounted = true;
        cleanup(() => { mounted = false; });
        const openable = () => mounted && report && props.surface.complete && !!current()?.source &&
          !composing() && !draft()?.dirty() && !locked() && props.controls?.sourceAvailable?.(ref);
        const selectable = () => c.type === "embed" && c.role === "grid" && props.surface.complete && p.item.source &&
          props.surface.components.some(t => t.type === "embed" && t.role === "trend" && t.reference === c.reference) ? props.controls?.readCells : undefined;
        const publish = (results?: Map<string, Trend>) => {
          trends.update(old => {
            if (!results && old.get(c.reference)?.grid !== c.id) return old;
            const next = new Map(old);
            if (results) next.set(c.reference, { grid: c.id, results }); else next.delete(c.reference);
            return next;
          });
        };
        return <View class="gap-1">
          <If when={selectable()}>{read => <GridRange t={props.t} read={read()} reference={p.item.ref!} grid={c.id}
            interact={props.controls?.interact} active={() => trends().get(c.reference)?.grid === c.id} publish={publish} />}</If>
          <If when={p.item.source || c.type !== "embed" || (report && !ref.available)}>
            <SourceView t={props.t} reference={p.item.ref!} source={p.item.source} readOnly={locked() || (c.type === "embed" && (!report || composing() || !!draft()?.dirty()))}
              chart={c.type === "chart"} refresh={props.controls?.refresh} />
          </If>
          <If when={!p.item.source && c.type === "embed" && (!report || ref.available)}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_hidden")}</Text></If>
          <If when={report && props.surface.complete && p.item.source && props.controls?.openSource}>
            <If when={props.controls?.sourceAvailable?.(ref)} else={<Text class="text-muted-foreground">{props.t("chat.panel.catalog_source_unavailable")}</Text>}>
              <PanelAction label={props.t("chat.panel.catalog_open_source")} disabled={!openable()}
                onPress={() => { if (openable()) props.controls?.openSource?.(ref); }} />
            </If>
          </If>
          <SourceActions />
        </View>;
      }
    }
  }
  function identity(item: Item) {
    const c = item.component;
    const sheet = c.type === "embed" && (c.role === "grid" || c.role === "trend");
    const market = c.type === "embed" && (c.role === "price_chart" || c.role === "risk_table");
    return JSON.stringify([c.id, c.type, c.type === "embed" ? c.role : undefined,
      item.ref?.id, item.ref?.key, item.ref?.revision, item.ref?.available, item.source?.binding, props.readOnly,
      sheet ? [props.controls?.sheetVersion, !!props.controls?.readCells, !!item.source, props.surface.complete] : undefined,
      market ? [props.controls?.marketVersion, !!item.source, props.surface.complete] : undefined]);
  }
  return <View class="gap-3">
    <Text class="font-bold text-foreground">{props.surface.surface_kind === "form" ? props.t("chat.panel.catalog_form") : props.t("chat.panel.catalog_dashboard")}{props.surface.complete ? "" : props.t("chat.panel.catalog_generating")}</Text>
    <If when={!layout().length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_empty")}</Text></If>
    <Each of={layout()} key={x => x.id}>{(item, position) => <View class="gap-1">
      <View class="flex-row flex-wrap items-center gap-2"><Text class="flex-1 text-xs text-muted-foreground">{item().parent ? item().parent + " / " : ""}{item().id}</Text>
        <If when={movable(item().id)}><PanelAction label={props.t("chat.panel.catalog_up")} disabled={position() === 0} onPress={() => move(item(), position() - 1)} />
          <PanelAction label={props.t("chat.panel.catalog_down")} disabled={position() === layout().length - 1} onPress={() => move(item(), position() + 1)} /></If>
      </View>
      <If when={!index().items.has(item().id)}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_hidden")}</Text></If>
      <Each of={index().items.has(item().id) ? [index().items.get(item().id)!] : []} key={identity}>{entry => <ItemView item={entry()} />}</Each>
    </View>}</Each>
  </View>;
}
