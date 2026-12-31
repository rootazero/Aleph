import { type Translator } from "../../i18n";
import { Canvas, type CanvasRenderingContext2D, cleanup, signal, Text, View } from "nsh";
import { PanelAction } from "../../ui";

export type Bar = { symbol: string; timestamp: string | number; open: string; high: string; low: string; close: string; volume: string };
export type Close = Pick<Bar, "symbol" | "timestamp" | "close">;
export type TimeWindow = { start: string; end: string };
export type Viewport = { end: number | null; count: number };
type Point = { time: string; price: number };
export type Line = { from: Point; to: Point };
type Range = { low: number; high: number };
const height = 240;
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

export function chartWindow<T>(bars: T[], viewport: Viewport) {
  const end = viewport.end ?? bars.length;
  return bars.slice(Math.max(0, end - viewport.count), end);
}
export function pan(length: number, viewport: Viewport, offset: number): Viewport {
  const end = Math.min(length, Math.max(1, (viewport.end ?? length) + offset));
  return { ...viewport, end: end === length ? null : end };
}
function range(bars: (Bar | Close)[], series = false) {
  let low = Infinity, high = -Infinity;
  for (const b of bars) { low = Math.min(low, Number("low" in b ? b.low : b.close)); high = Math.max(high, Number("high" in b ? b.high : b.close)); }
  return paddedRange(low, high, series);
}
function paddedRange(low: number, high: number, series: boolean) {
  const pad = Math.max(1e-8, (high - low || Math.abs(high)) / 8);
  return { low: series ? low - pad : Math.max(0, low - pad), high: high + pad };
}
function seriesRange(values: number[]) {
  let low = Infinity, high = -Infinity;
  for (const value of values) { low = Math.min(low, value); high = Math.max(high, value); }
  return paddedRange(low, high, true);
}
export function drawSeries(cx: Pick<CanvasRenderingContext2D, "beginPath" | "moveTo" | "lineTo" | "fillRect" | "stroke">,
  values: number[], width: number, height: number, scale = seriesRange(values)) {
  if (!values.length) return;
  cx.beginPath();
  values.forEach((value, i) => {
    const x = (i + 0.5) * width / values.length;
    const y = height * (scale.high - value) / (scale.high - scale.low);
    if (i === 0) cx.moveTo(x, y); else cx.lineTo(x, y);
    cx.fillRect(x - 2, y - 2, 4, 4);
  });
  cx.stroke();
}
function at(y: number, scale: Range) {
  return scale.low + (scale.high - scale.low) * (1 - clamp(y / height, 0, 1));
}
export function previewPrice(y: number, scale: Range, preview: (price: string) => void) {
  // Pixel coordinates are approximate. Only an explicit confirmation can use this draft price.
  preview(Math.max(1e-8, at(y, scale)).toFixed(8).replace(/\.?0+$/, ""));
}

export function TradeChart(props: {
  t: Translator;
  bars: (Bar | Close)[]; viewport: Viewport; lines: Line[]; limit: string; readOnly: boolean; series?: boolean;
  onWindow?(window: TimeWindow): void; window?: TimeWindow;
  onViewport(next: Viewport): void; onLines(lines: Line[]): void; onPricePreview(price: string): void;
}) {
  const width = signal(320);
  const tool = signal<"pan" | "line" | "limit" | "inspect" | "range">("inspect");
  const cursor = signal<Point | null>(null);
  const drawing = signal<Line | null>(null);
  const selecting = signal<TimeWindow | undefined>(undefined);
  const visible = () => chartWindow(props.bars, props.viewport);
  const focused = () => visible().find(bar => String(bar.timestamp) === cursor()?.time) ?? visible().at(-1);
  let start: { x: number; y: number; point: Point; viewport: Viewport; bars: (Bar | Close)[]; scale: Range; length: number } | undefined;
  function cancelGesture() { start = undefined; drawing.set(null); selecting.set(undefined); }
  cleanup(cancelGesture);
  function point(x: number, y: number, bars: (Bar | Close)[], scale: Range): Point {
    return { time: String(bars[clamp(Math.floor(x * bars.length / width()), 0, bars.length - 1)].timestamp), price: at(y, scale) };
  }
  function move(x: number, y: number) {
    if (!start) return;
    const next = point(x, y, start.bars, start.scale);
    if (tool() === "pan") {
      props.onViewport(pan(start.length, start.viewport, Math.round((start.x - x) * start.bars.length / width())));
    } else if (tool() === "limit" && !props.readOnly) previewPrice(y, start.scale, props.onPricePreview);
    else if (tool() === "line") drawing.set({ from: start.point, to: next });
    else if (tool() === "range") {
      const a = start.point.time, b = next.time;
      selecting.set(x < start.x ? { start: b, end: a } : { start: a, end: b });
    } else cursor.set(next);
  }
  function trimWindow(edge: keyof TimeWindow) {
    const window = props.window;
    if (!window || window.start === window.end) return;
    const index = props.bars.findIndex(bar => String(bar.timestamp) === window[edge]);
    const next = props.bars[index + (edge === "start" ? 1 : -1)];
    if (index >= 0 && next) props.onWindow?.({ ...window, [edge]: String(next.timestamp) });
  }
  function description(bar: Bar | Close) {
    return props.series || !("open" in bar) ? bar.close : props.t("chat.panel.trade_bar", {
      open: bar.open, high: bar.high, low: bar.low, close: bar.close, volume: bar.volume,
    });
  }
  const zoom = (factor: number) => props.onViewport({ ...props.viewport, count: clamp(Math.round(props.viewport.count * factor), 2, 240) });
  return <View class="gap-1">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction label={props.t("chat.panel.trade_history")} onPress={() => props.onViewport(pan(props.bars.length, props.viewport, -1))} />
      <PanelAction label={props.t("chat.panel.trade_latest")} onPress={() => props.onViewport({ ...props.viewport, end: null })} />
      <PanelAction label={props.t("chat.panel.trade_zoom_in")} disabled={props.viewport.count <= 2} onPress={() => zoom(0.5)} /><PanelAction label={props.t("chat.panel.trade_zoom_out")} onPress={() => zoom(2)} />
      <PanelAction label={props.t("chat.panel.trade_pan")} onPress={() => tool.set("pan")} />
      <PanelAction label={props.t("chat.panel.trade_crosshair")} onPress={() => tool.set("inspect")} />
      <If when={props.onWindow}>
        <PanelAction label={props.t("chat.panel.trade_range")} onPress={() => tool.set("range")} />
        <PanelAction label={props.t("chat.panel.trade_visible")} onPress={() => {
          const bars = visible();
          if (bars.length) props.onWindow?.({ start: String(bars[0].timestamp), end: String(bars.at(-1)!.timestamp) });
        }} />
        <If when={props.window}>{window => <View class="flex-row flex-wrap gap-1">
          <PanelAction label={props.t("chat.panel.trade_trim_start")} disabled={window().start === window().end} onPress={() => trimWindow("start")} />
          <PanelAction label={props.t("chat.panel.trade_trim_end")} disabled={window().start === window().end} onPress={() => trimWindow("end")} />
        </View>}</If>
      </If>
      <If when={!props.series || props.onWindow}>
        <PanelAction label={props.t("chat.panel.trade_draw")} onPress={() => tool.set("line")} />
        <PanelAction label={props.t("chat.panel.trade_clear")} disabled={!props.lines.length} onPress={() => props.onLines([])} />
      </If>
      <If when={!props.series}><PanelAction label={props.t("chat.panel.trade_drag")} disabled={props.readOnly} onPress={() => tool.set("limit")} /></If>
    </View>
    <Text class="text-xs text-muted-foreground">{props.viewport.end === null ? props.t("chat.panel.trade_follow") : props.t("chat.panel.trade_historical")} · {{ range: props.t("chat.panel.trade_range"), pan: props.t("chat.panel.trade_pan"), inspect: props.t("chat.panel.trade_crosshair"), line: props.t("chat.panel.trade_draw"), limit: props.t("chat.panel.trade_drag") }[tool()]}</Text>
    <Canvas accessibilityLabel={props.series && !props.onWindow ? props.t("chat.panel.trade_series") : props.t("chat.panel.trade_chart")} style={{ height, width: "100%" }}
      onLayout={({ bounds }) => width.set(Math.max(1, bounds.size.width))}
      onStartShouldSetResponder={() => true} onResponderGrant={({ locationX: x, locationY: y }) => {
        const bars = visible();
        if (!bars.length) return false;
        const scale = range(bars, props.series);
        start = { x, y, bars, point: point(x, y, bars, scale), scale, viewport: props.viewport, length: props.bars.length };
        // A grab must not reprice an existing order draft through rounded screen coordinates.
        if (tool() !== "limit" || !props.limit) move(x, y);
        return true;
      }} onResponderMove={e => move(e.locationX, e.locationY)}
      onResponderRelease={e => {
        if (tool() !== "limit" || start?.y !== e.locationY) move(e.locationX, e.locationY);
        const window = selecting();
        if (window) props.onWindow?.(window);
        const line = drawing();
        if (line) props.onLines([...props.lines, line]);
        cancelGesture();
      }} onResponderTerminate={cancelGesture}
      draw={cx => {
        const bars = visible(), w = width();
        cx.fillStyle = "#122238"; cx.fillRect(0, 0, w, height);
        if (!bars.length) return;
        const scale = range(bars, props.series), step = w / bars.length;
        const y = (price: number) => height * (scale.high - price) / (scale.high - scale.low);
        const x = (p: Point) => (bars.findIndex(b => String(b.timestamp) === p.time) + 0.5) * step;
        cx.fillStyle = "#263d55";
        for (let row = 1; row < 6; row++) cx.fillRect(0, row * 40, w, 1);
        const window = selecting() ?? props.window;
        if (window) {
          const inside = (time: string, bound: string) => time.length === bound.length ? time <= bound : time.length < bound.length;
          cx.fillStyle = "#264969";
          bars.forEach((bar, i) => {
            const time = String(bar.timestamp);
            if (inside(window.start, time) && inside(time, window.end)) cx.fillRect(i * step, 0, step, height);
          });
        }
        if (props.series) {
          cx.strokeStyle = "#47daba"; cx.fillStyle = "#47daba"; cx.lineWidth = 2;
          drawSeries(cx, bars.map(bar => Number(bar.close)), w, height, scale);
        } else bars.forEach((b, index) => {
          if (!("open" in b)) return;
          const center = (index + 0.5) * step, size = Math.min(32, step * 0.65);
          const open = y(Number(b.open)), close = y(Number(b.close));
          cx.fillStyle = close <= open ? "#47daba" : "#ff896b";
          cx.fillRect(center - 1, y(Number(b.high)), 2, Math.max(1, y(Number(b.low)) - y(Number(b.high))));
          cx.fillRect(center - size / 2, Math.min(open, close), size, Math.max(2, Math.abs(open - close)));
        });
        const drawLine = ({ from, to }: Line) => {
          if (x(from) < 0 || x(to) < 0) return;
          cx.strokeStyle = "#ffd467"; cx.lineWidth = 2; cx.beginPath(); cx.moveTo(x(from), y(from.price)); cx.lineTo(x(to), y(to.price)); cx.stroke();
        };
        props.lines.forEach(drawLine);
        const line = drawing(); if (line) drawLine(line);
        const p = cursor();
        if (p && x(p) >= 0) { cx.fillStyle = "#cddfed"; cx.fillRect(x(p), 0, 1, height); cx.fillRect(0, y(p.price), w, 1); }
        const limit = Number(props.limit);
        if (limit > 0 && Number.isFinite(limit)) { cx.fillStyle = "#ff00ff"; cx.fillRect(0, Math.round(y(limit)) - 3, w, 6); }
      }} />
    <If when={cursor()}>{p => <Text class="text-xs text-muted-foreground">{props.series ? props.t("chat.panel.trade_cursor_value") : props.t("chat.panel.trade_cursor_price")} ≈ {p().price.toFixed(8)}</Text>}</If>
    <If when={focused()}>{bar => <Text class="text-xs text-foreground">{bar().timestamp} · {description(bar())}</Text>}</If>
  </View>;
}
