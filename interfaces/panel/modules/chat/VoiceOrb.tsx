import { Canvas, cleanup, effect, Path2D, signal, token, type CanvasRenderingContext2D, type CanvasSize } from "nsh";

const SIZE = 20;
const TAU = Math.PI * 2;
const MICROPHONE = "M8 2a2 2 0 0 0-2 2v4a2 2 0 0 0 4 0V4a2 2 0 0 0-2-2z";
const MICROPHONE_STAND = "M4 8a4 4 0 1 0 8 0m-4 4v2m-2 0h4";

type OrbState = "idle" | "recording" | "busy";

export function VoiceOrb(props: { reducedMotion: boolean; state?: OrbState }) {
  const time = signal(0);
  let frame: number | undefined;
  let sampledAt = 0;
  const stop = () => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
  };
  const animate = (now: number) => {
    if (now - sampledAt >= 30) {
      sampledAt = now;
      time.set(now);
    }
    frame = requestAnimationFrame(animate);
  };
  effect(() => {
    stop();
    if (!props.reducedMotion && props.state !== "recording") frame = requestAnimationFrame(animate);
  });
  cleanup(stop);
  return <Canvas class="shrink-0" style={{ width: SIZE, height: SIZE }} accessibilityElementsHidden
    draw={(cx, size) => paint(cx, size, props.state ?? "idle", props.reducedMotion ? 0 : time())} />;
}

function paint(cx: CanvasRenderingContext2D, { width, height }: CanvasSize, state: OrbState, ms: number) {
  if (width <= 0 || height <= 0) return;
  cx.clearRect(0, 0, width, height);
  const x = width / 2;
  const y = height / 2;
  const radius = Math.min(x, y) - 0.5;
  cx.save();
  if (state === "recording") {
    cx.scale(width / 16, height / 16);
    cx.fillStyle = cx.strokeStyle = token("destructive");
    cx.lineWidth = 1.35;
    cx.lineCap = "round";
    cx.fill(new Path2D(MICROPHONE));
    cx.stroke(new Path2D(MICROPHONE_STAND));
  } else if (state === "busy") {
    cx.strokeStyle = token("primary");
    cx.lineWidth = 1.6;
    cx.lineCap = "round";
    const angle = ms / 950 * TAU;
    cx.beginPath();
    cx.arc(x, y, radius * 0.67, angle, angle + TAU * 0.72);
    cx.stroke();
  } else {
    // The Tauri mini orb has a circular mask, a seven-second flow and a moving sheen.
    const angle = ms / 7000 * TAU;
    const flow = cx.createConicGradient(angle, x, y);
    const primary = token("primary");
    flow.addColorStop(0, primary);
    flow.addColorStop(1 / 3, "oklch(0.69 0.138 10)");
    flow.addColorStop(2 / 3, "oklch(0.73 0.108 255)");
    flow.addColorStop(1, primary);
    const circle = new Path2D();
    circle.arc(x, y, radius, 0, TAU);
    cx.fillStyle = flow;
    cx.fill(circle);
    const drift = (1 - Math.cos(ms / 4400 * TAU)) / 2;
    const hx = x - radius * (0.45 - drift * 0.2);
    const hy = y - radius * (0.45 + drift * 0.14);
    const sheen = cx.createRadialGradient(hx, hy, 0, hx, hy, radius * 1.25);
    sheen.addColorStop(0, "#ffffffbe");
    sheen.addColorStop(1, "#ffffff00");
    cx.fillStyle = sheen;
    cx.fill(circle);
  }
  cx.restore();
}
