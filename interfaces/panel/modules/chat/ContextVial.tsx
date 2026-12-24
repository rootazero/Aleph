import type { Translator } from "../../i18n";
import { Canvas, Text, View, horizontalSizeClass, cleanup, effect, Path2D, reduceMotion, signal, token, type CanvasRenderingContext2D, type CanvasSize } from "nsh";
import { contextLabel, type ContextProgress } from "./contextProgress";
import { vialState, type VialState } from "./vialLevel";
import { VIAL_SURFACE_POINTS, createVialMotion, type VialFrame } from "./vialSurface";

// The liquid of the context vial, drawn on a native canvas. The level is the
// measured context occupancy; when it moves the liquid rises or falls on the
// `settle` spring and the surface sloshes, for at most two seconds per change.
// The band the level is in changes how it draws, never only its colour:
//   unknown  — dashed outline, no liquid
//   empty    — solid outline, no liquid
//   normal   — liquid in the theme's primary
//   warning  — the liquid turns towards the destructive colour
//   overflow — a full glass and a drop at the neck

const WIDTH = 16;
const HEIGHT = 24;
const TICKS = [0.25, 0.5, 0.75];

export function ContextVial(props: {
  level: () => number | null;
  progress: () => ContextProgress | null;
  omitted: () => boolean;
  t: Translator;
}) {
  const moving = signal<VialFrame | null>(null);
  const motion = createVialMotion((frame) => moving.set(frame), {
    now: () => performance.now(),
    request: (callback) => requestAnimationFrame(callback),
    cancel: (frame) => cancelAnimationFrame(frame),
  });
  effect(() => motion.update(props.level(), reduceMotion()));
  cleanup(motion.stop);

  const colors = () => ({
    liquid: token("primary"),
    light: token("primary-foreground"),
    alarm: token("destructive"),
    glass: token("muted-foreground"),
  });

  return (
    <View class="shrink-0 flex-row items-center gap-1.5">
      <Canvas class="shrink-0" style={{ width: WIDTH, height: HEIGHT }} accessibilityElementsHidden
        draw={(cx, size) => {
          const frame = moving();
          paint(cx, size, vialState(props.level()), frame?.level ?? props.level(), frame?.offsets ?? null, colors());
        }} />
      <If when={(!props.progress() && !props.omitted()) || horizontalSizeClass() !== "compact"}>
        <Text class="text-sm font-medium text-foreground">{props.t("chat.panel.context")}</Text>
      </If>
      <If when={props.omitted()}>
        <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{props.t("chat.panel.omitted")}</Text>
      </If>
      <If when={props.progress() && (!props.omitted() || horizontalSizeClass() !== "compact")}>
        <Text class={props.progress()?.phase === "failed" ? "text-xs text-destructive" : "text-xs text-foreground"}
          accessibilityLiveRegion="polite">{contextLabel(props.progress(), props.t)}</Text>
      </If>
      <If when={vialState(props.level()) === "overflow"}>
        <Text class="text-xs font-semibold text-destructive" style={{ fontVariant: ["tabular-nums"] }}>{">100%"}</Text>
      </If>
    </View>
  );
}

type VialColors = { liquid: string; light: string; alarm: string; glass: string };

function paint(
  cx: CanvasRenderingContext2D,
  size: CanvasSize,
  state: VialState,
  level: number | null,
  wave: number[] | null,
  colors: VialColors,
) {
  const width = size.width;
  const height = size.height;
  if (width <= 0 || height <= 0) return;
  const neckHeight = Math.max(3, height * 0.16);
  const neckWidth = width * 0.52;
  const glassWidth = width * 0.8;
  const glassX = (width - glassWidth) / 2;
  const glassTop = neckHeight;
  const glassHeight = height - glassTop;
  const glassBottom = glassTop + glassHeight;
  const radius = Math.min(glassWidth * 0.3, 6);

  const glass = new Path2D();
  glass.roundRect(glassX, glassTop, glassWidth, glassHeight, [1.5, 1.5, radius, radius]);
  const neck = new Path2D();
  neck.roundRect((width - neckWidth) / 2, 0, neckWidth, neckHeight + 1, [2, 2, 0, 0]);

  cx.clearRect(0, 0, width, height);
  cx.globalAlpha = 0.12;
  cx.fillStyle = colors.liquid;
  cx.fill(glass);
  cx.globalAlpha = 1;

  // The liquid can be on its way down from above the brim; the glass holds at most full.
  const fill = level === null ? 0 : Math.min(1, Math.max(0, level));
  if (fill > 0) {
    cx.save();
    cx.clip(glass);
    const gradient = cx.createLinearGradient(0, glassTop, 0, glassBottom);
    gradient.addColorStop(0, colors.light);
    gradient.addColorStop(0.65, colors.liquid);
    gradient.addColorStop(1, colors.liquid);
    cx.fillStyle = gradient;
    const liquid = new Path2D();
    liquid.moveTo(glassX, glassBottom);
    for (let index = 0; index < VIAL_SURFACE_POINTS; index += 1) {
      const x = glassX + (glassWidth * index) / (VIAL_SURFACE_POINTS - 1);
      const surface = Math.min(1, Math.max(0, fill + (wave?.[index] ?? 0)));
      liquid.lineTo(x, glassTop + (1 - surface) * glassHeight);
    }
    liquid.lineTo(glassX + glassWidth, glassBottom);
    liquid.closePath();
    cx.fill(liquid);
    if (state === "warning" || state === "overflow") {
      cx.globalAlpha = 0.7;
      cx.fillStyle = colors.alarm;
      cx.fill(liquid);
      cx.globalAlpha = 1;
    }
    cx.restore();
  }

  // Quarter marks on the right wall: a scale to read the level against.
  cx.globalAlpha = 0.45;
  cx.fillStyle = colors.glass;
  for (const tick of TICKS) {
    const y = Math.round(glassTop + (1 - tick) * glassHeight);
    cx.fillRect(glassX + glassWidth - 3, y, 2, 1);
  }
  cx.globalAlpha = 1;

  cx.lineWidth = 1;
  cx.strokeStyle = state === "overflow" ? colors.alarm : colors.glass;
  if (state === "unknown") cx.setLineDash([2, 2]);
  cx.stroke(glass);
  cx.stroke(neck);
  cx.setLineDash([]);

  if (state === "overflow") {
    const drop = new Path2D();
    drop.arc(width / 2, neckHeight / 2, Math.min(2, neckWidth / 3), 0, Math.PI * 2);
    cx.fillStyle = colors.alarm;
    cx.fill(drop);
  }
}
