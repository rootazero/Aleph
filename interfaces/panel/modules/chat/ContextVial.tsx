import { Canvas, cleanup, effect, Path2D, reduceMotion, signal, token, type CanvasRenderingContext2D, type CanvasSize } from "nsh";
import { VIAL_SURFACE_POINTS, createVialSurface } from "./vialSurface";

// The liquid of the context vial, drawn on a native canvas. The level is the
// measured context occupancy; the surface sloshes when that level moves, for
// at most two seconds per change.

const SLOSH_SECONDS = 2;
const SLOSH_THRESHOLD = 0.005;
const STILL_SURFACE = new Array<number>(VIAL_SURFACE_POINTS).fill(0);

const WIDTH = 16;
const HEIGHT = 24;

export function ContextVial(props: { level: () => number | null }) {
  const surface = createVialSurface();
  const wave = signal(STILL_SURFACE);
  let frame: number | undefined;
  let previous: number | null = null;
  let elapsed = 0;
  let timestamp = 0;

  const stop = () => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
  };

  effect(() => {
    const level = props.level();
    const before = previous;
    previous = level;
    stop();
    surface.reset();
    elapsed = 0;
    timestamp = 0;
    wave.set(STILL_SURFACE);
    if (level === null || before === null) return;
    const delta = level - before;
    if (Math.abs(delta) < SLOSH_THRESHOLD) return;
    // A reduced-motion session sees the level change without the slosh.
    if (reduceMotion()) return;
    surface.disturb(delta * 5);
    const tick = (now: number) => {
      frame = undefined;
      const seconds = timestamp === 0 ? 0 : (now - timestamp) / 1000;
      timestamp = now;
      elapsed += seconds;
      surface.advance(seconds);
      if (elapsed >= SLOSH_SECONDS || surface.isSettled()) {
        wave.set(STILL_SURFACE);
        return;
      }
      wave.set(surface.offsets());
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
  });

  cleanup(stop);

  const colors = () => ({
    liquid: token("primary"),
    light: token("primary-foreground"),
    glass: token("muted-foreground"),
  });

  return (
    <Canvas class="shrink-0" style={{ width: WIDTH, height: HEIGHT }} accessibilityElementsHidden
      draw={(cx, size) => paint(cx, size, props.level(), wave(), colors())} />
  );
}

type VialColors = { liquid: string; light: string; glass: string };

function paint(cx: CanvasRenderingContext2D, size: CanvasSize, level: number | null, wave: number[], colors: VialColors) {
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

  if (level !== null && level > 0) {
    cx.save();
    cx.clip(glass);
    const gradient = cx.createLinearGradient(0, glassTop, 0, glassBottom);
    gradient.addColorStop(0, colors.light);
    gradient.addColorStop(0.65, colors.liquid);
    gradient.addColorStop(1, colors.liquid);
    cx.fillStyle = gradient;
    cx.beginPath();
    cx.moveTo(glassX, glassBottom);
    for (let index = 0; index < VIAL_SURFACE_POINTS; index += 1) {
      const x = glassX + (glassWidth * index) / (VIAL_SURFACE_POINTS - 1);
      const surface = Math.min(1, Math.max(0, level + wave[index]));
      cx.lineTo(x, glassTop + (1 - surface) * glassHeight);
    }
    cx.lineTo(glassX + glassWidth, glassBottom);
    cx.closePath();
    cx.fill();
    cx.restore();
  }

  cx.lineWidth = 1;
  cx.strokeStyle = colors.glass;
  if (level === null) cx.setLineDash([2, 2]);
  cx.stroke(glass);
  cx.stroke(neck);
  cx.setLineDash([]);
}
