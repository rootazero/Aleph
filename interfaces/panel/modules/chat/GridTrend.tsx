import { cleanup, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelInput } from "../../ui";
import type { Reference } from "./CatalogView";
import { TradeChart, type Close, type Viewport } from "./TradeChart";

type Range = { label: string; column: number; first: number; last: number };
type Issue = "trend_invalid" | "trend_limit" | "trend_empty" | "trend_blank" | "trend_number" | "catalog_access";
export type Trend = { issue: Issue } | { bars: Close[] };
export type ReadCells = (ref: Reference, grid: string, range: Range, active: () => boolean) => Promise<Map<string, Trend> | Issue>;

function issueText(t: Translator, issue: Issue | "trend_pending") {
  switch (issue) {
    case "trend_pending": return t("chat.panel.trend_pending");
    case "trend_invalid": return t("chat.panel.trend_invalid");
    case "trend_limit": return t("chat.panel.trend_limit");
    case "trend_empty": return t("chat.panel.trend_empty");
    case "trend_number": return t("chat.panel.trend_number");
    case "trend_blank": return t("chat.panel.trend_blank");
    case "catalog_access": return t("chat.panel.catalog_access");
  }
}

export function trendRange(input: string): Range | Issue {
  const text = input.trim();
  if (!text) return "trend_empty";
  if (/[^A-Za-z0-9:]/.test(text)) return "trend_invalid";
  const match = /^([A-Z]{1,6})([1-9]\d{0,8})(?::\1([1-9]\d{0,8}))?$/.exec(text.toUpperCase());
  if (!match) return "trend_invalid";
  const [, label, start, end = start] = match;
  const column = [...label].reduce((n, c) => n * 26 + c.charCodeAt(0) - 64, 0) - 1;
  const first = Number(start), last = Number(end);
  if (last < first) return "trend_invalid";
  return last - first >= 4096 ? "trend_limit" : { label, column, first, last };
}

function plottable(text: string) {
  const limit = String(Number.MAX_SAFE_INTEGER);
  if (/^[+-]?\d+$/.test(text)) {
    const digits = text.replace(/^[+-]?0*/, "");
    return digits.length < limit.length || (digits.length === limit.length && digits <= limit);
  }
  const match = /^[+-]?(\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.exec(text);
  if (!match) return false;
  const magnitude = Math.abs(Number(text));
  if (!Number.isFinite(magnitude) || magnitude > Number.MAX_SAFE_INTEGER) return false;
  if (magnitude === 0) return !/[1-9]/.test(match[1]);
  if (magnitude < Number.MAX_SAFE_INTEGER) return true;
  // A fractional excess can round down to the limit, even in exponent notation.
  const digits = match[1].replace(".", "").replace(/^0+/, "");
  return !digits.startsWith(limit) || !/[1-9]/.test(digits.slice(limit.length));
}

export function trendValues(range: Range, values: string[]): Trend {
  const bars: Close[] = [];
  for (const value of values) {
    const text = value.trim();
    if (!text) return { issue: "trend_blank" };
    if (!plottable(text)) return { issue: "trend_number" };
    bars.push({ symbol: range.label, timestamp: `${range.label}${range.first + bars.length}`, close: value });
  }
  return { bars };
}

export function GridRange(props: { t: Translator; read: ReadCells; reference: Reference; grid: string;
  interact?(): void; active(): boolean; publish(results?: Map<string, Trend>): void }) {
  const input = signal("");
  const issue = signal<Issue | "trend_pending" | undefined>(undefined);
  let sequence = 0;
  cleanup(() => { ++sequence; props.publish(); });
  async function submit() {
    if (issue() === "trend_pending") return;
    props.interact?.();
    const range = trendRange(input());
    props.publish();
    if (typeof range === "string") return issue.set(range);
    props.publish(new Map());
    issue.set("trend_pending");
    const token = ++sequence;
    const result = await props.read(props.reference, props.grid, range, () => token === sequence && props.active());
    if (token !== sequence) return;
    if (!props.active()) return issue.set(undefined);
    if (typeof result === "string") return issue.set(result);
    issue.set(undefined);
    props.publish(result);
  }
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{props.t("chat.panel.trend_hint")}</Text>
    <PanelInput accessibilityLabel={props.t("chat.panel.trend_range")} value={input()}
      onFocus={props.interact} submitBehavior="submit" onSubmit={() => void submit()}
      onChange={({ value }) => { ++sequence; input.set(value); issue.set(undefined); props.publish(); }} />
    <PanelAction label={props.t("chat.panel.trend_update")} disabled={issue() === "trend_pending"} onPress={() => void submit()} />
    <If when={issue()}>{key => <Text>{issueText(props.t, key())}</Text>}</If>
  </View>;
}

export function SelectionTrend(props: { t: Translator; result: Trend }) {
  const result = props.result;
  if ("issue" in result) return <Text>{issueText(props.t, result.issue)}</Text>;
  const viewport = signal<Viewport>({ end: null, count: 30 });
  return <TradeChart t={props.t} series={true} bars={result.bars} viewport={viewport()} lines={[]} limit="" readOnly={true}
    onViewport={v => viewport.set(v)} onLines={() => {}} onPricePreview={() => {}} />;
}
