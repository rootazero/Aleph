import { Canvas, cleanup, effect, reduceMotion, signal, token, type CanvasRenderingContext2D, type CanvasSize } from "nsh";

const SIZE = 20;

type OrbState = "idle" | "recording" | "busy";

export function VoiceOrb(props: { reducedMotion: boolean; state?: OrbState }) {
  const phase = signal(0);
  let frame: number | undefined;
  const stop = () => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
  };
  const animate = () => {
    if (frame !== undefined || props.reducedMotion || props.state !== "idle") return;
    frame = requestAnimationFrame((time) => {
      frame = undefined;
      phase.set(time / 900);
      animate();
    });
  };
  effect(() => {
    props.reducedMotion;
    props.state;
    stop();
    if (!props.reducedMotion && props.state === "idle") animate();
  });
  cleanup(stop);
  return <Canvas class="shrink-0" style={{ width: SIZE, height: SIZE }} accessibilityElementsHidden
    draw={(cx, size) => paint(cx, size, props.state ?? "idle", phase(), reduceMotion())} />;
}

function paint(cx: CanvasRenderingContext2D, size: CanvasSize, state: OrbState, phase: number, reduced: boolean) {
  const { width, height } = size;
  if (width <= 0 || height <= 0) return;
  cx.clearRect(0, 0, width, height);
  const color = token(state === "recording" ? "destructive" : "primary");
  cx.fillStyle = color;
  cx.strokeStyle = color;
  cx.lineWidth = 1.6;
  const x = width / 2;
  const y = height / 2;
  if (state === "recording") {
    cx.beginPath();
    cx.arc(x, y, 5.5, 0, Math.PI * 2);
    cx.fill();
  } else if (state === "busy") {
    cx.beginPath();
    cx.arc(x, y, 6, 0, Math.PI * 1.45);
    cx.stroke();
  } else {
    const sway = reduced ? 0 : Math.sin(phase) * 1.2;
    cx.globalAlpha = 0.18;
    cx.beginPath();
    cx.arc(x, y, 8 + sway * 0.3, 0, Math.PI * 2);
    cx.fill();
    cx.globalAlpha = 1;
    cx.beginPath();
    cx.arc(x + sway, y, 5.4, 0, Math.PI * 2);
    cx.fill();
  }
}
