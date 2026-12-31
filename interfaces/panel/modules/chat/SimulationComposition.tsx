import { cleanup, computed, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelInput } from "../../ui";
import type { Reference } from "./CatalogView";
import { TradeChart, type Line, type TimeWindow, type Viewport } from "./TradeChart";
import { decimal } from "./TradePanel";

type Selection = TimeWindow & { symbol: string };
export type RiskQuery = Selection & { kind: "risk"; component: string; source_revision: string; quantity: string };
export type RiskResult = { count: number; downside: string };
export type ReadRisk = (ref: Reference, query: RiskQuery) => Promise<RiskResult>;

export function SimulationChart(props: { quote?(): void; t: Translator; rows: string[][]; selection?: Selection; select(value?: Selection): void }) {
  const selected = signal("");
  const series = computed(() => props.rows.slice(-50).flatMap(([symbol, timestamp, close]) =>
    symbol && /^\d+$/.test(timestamp) && decimal(close) ? [{ symbol, timestamp, close }] : []));
  const symbols = computed(() => [...new Set(series().map(bar => bar.symbol))]);
  const symbol = () => symbols().includes(selected()) ? selected() : symbols()[0];
  function Chart() {
    const viewport = signal<Viewport>({ end: null, count: 30 });
    const lines = signal<Line[]>([]);
    return <TradeChart t={props.t} series={true} bars={series().filter(bar => bar.symbol === symbol())}
      viewport={viewport()} lines={lines()} limit="" readOnly={true} window={props.selection?.symbol === symbol() ? props.selection : undefined}
      onWindow={value => props.select({ ...value, symbol: symbol() })} onViewport={v => viewport.set(v)}
      onLines={value => lines.set(value)} onPricePreview={() => {}} />;
  }
  return <View class="gap-1">
    <Text class="font-bold text-foreground">{props.t("chat.panel.trade_closes")}</Text>
    <If when={!series().length}><Text class="text-muted-foreground">{props.t("chat.panel.catalog_no_data")}</Text></If>
    <If when={series().length}>
      <View class="flex-row flex-wrap gap-1">
        <Each of={symbols()} key={s => s}>{s => <PanelAction label={s()} onPress={() => {
          if (symbol() !== s()) { props.select(); selected.set(s()); }
        }} />}</Each>
      </View>
      <Text class="text-foreground">{props.t("chat.panel.catalog_symbol", { symbol: symbol() })}</Text>
      <Each of={[symbol()]} key={s => s}>{() => <Chart />}</Each>
      <If when={props.quote && props.selection?.symbol === symbol()}>
        <PanelAction label={props.t("chat.panel.sheet_editor_return_selection_to_chat")} onPress={() => props.quote?.()} />
      </If>
    </If>
  </View>;
}

export function SimulationRisk(props: { t: Translator; component: string; reference: Reference; selection?: Selection; read?: ReadRisk; empty: boolean }) {
  const quantity = signal("");
  const query = computed((): RiskQuery[] => props.read && props.selection && decimal(quantity()) && !props.empty ? [{
    kind: "risk", component: props.component, source_revision: props.reference.revision, ...props.selection, quantity: quantity(),
  }] : []);
  function Result(p: { query: RiskQuery }) {
    const result = signal<RiskResult | null>();
    let active = true;
    cleanup(() => { active = false; });
    void props.read!(props.reference, p.query).then(value => { if (active) result.set(value); }, () => { if (active) result.set(null); });
    return <Text class="text-foreground">{result() === undefined ? props.t("chat.panel.catalog_loading") : !result() ? props.t("chat.panel.trade_risk_failed") :
      props.t("chat.panel.trade_loss", { loss: result()!.downside, count: String(result()!.count) })}</Text>;
  }
  return <View class="gap-1">
    <Text class="text-foreground">{props.t("chat.panel.trade_loss_basis")}</Text>
    <If when={!props.read || props.empty}><Text class="text-muted-foreground">{props.t(props.empty ? "chat.panel.catalog_no_data" : "chat.panel.catalog_hidden")}</Text></If>
    <If when={props.read && !props.empty}>
      <If when={!props.selection}><Text class="text-muted-foreground">{props.t("chat.panel.trade_pick_range")}</Text></If>
      <If when={props.selection}>{s => <Text class="text-foreground">{s().symbol} · {s().start} – {s().end}</Text>}</If>
      <PanelInput accessibilityLabel={props.t("chat.panel.trade_sim_quantity")} placeholder={props.t("chat.panel.trade_sim_quantity")} value={quantity()} onChange={({ value }) => quantity.set(value)} />
      <If when={quantity() && !decimal(quantity())}><Text class="text-muted-foreground">{props.t("chat.panel.trade_positive")}</Text></If>
      <Each of={query()} key={q => JSON.stringify(q)}>{q => <Result query={q()} />}</Each>
    </If>
  </View>;
}
