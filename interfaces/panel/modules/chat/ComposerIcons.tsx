import { Canvas, colorScheme, Path2D, token, type CanvasRenderingContext2D, type CanvasSize } from "nsh";

const TAU = Math.PI * 2;
const MICROPHONE = "M8 2a2 2 0 0 0-2 2v4a2 2 0 0 0 4 0V4a2 2 0 0 0-2-2z";
const MICROPHONE_STAND = "M4 8a4 4 0 1 0 8 0m-4 4v2m-2 0h4";

const SEND = "M16.72 8.97 Q18 6.35 19.28 8.97 L26.98 24.73 C27.75 26.34 26.43 27.45 24.98 26.72 L18.82 23.58 Q18 23.18 17.18 23.58 L11.02 26.72 C9.57 27.45 8.25 26.34 9.02 24.73 Z";

export function SendArrow() {
  return <Canvas testID="chat-send-arrow" class="size-9 shrink-0" accessibilityElementsHidden
    draw={(cx, { width, height }) => {
      const dark = colorScheme() === "dark";
      cx.clearRect(0, 0, width, height);
      cx.save();
      cx.scale(width / 36, height / 36);
      const face = cx.createLinearGradient(0, 0, 0, 36);
      face.addColorStop(0, dark ? "#ffffff" : "#494b50");
      face.addColorStop(0.55, dark ? "#f1f2f5" : "#202226");
      face.addColorStop(1, dark ? "#d6d8df" : "#2a2b30");
      const circle = new Path2D();
      circle.arc(18, 18, 18, 0, TAU);
      cx.fillStyle = face;
      cx.fill(circle);
      cx.fillStyle = dark ? "#191a1d" : "#ffffff";
      cx.fill(new Path2D(SEND));
      cx.restore();
    }} />;
}

type OrbState = "idle" | "recording" | "busy";

export function VoiceOrb(props: { reducedMotion: boolean; state?: OrbState; size?: number }) {
  const rotates = () => !props.reducedMotion && props.state !== "recording";
  return <Canvas testID="chat-voice-orb" class={rotates() ? "shrink-0 animate-spin" : "shrink-0"}
    style={{ width: props.size ?? 20, height: props.size ?? 20, animationDuration: props.state === "busy" ? 950 : 7000 }}
    accessibilityElementsHidden draw={(cx, size) => paint(cx, size, props.state ?? "idle")} />;
}

function paint(cx: CanvasRenderingContext2D, { width, height }: CanvasSize, state: OrbState) {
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
    cx.beginPath();
    cx.arc(x, y, radius * 0.67, 0, TAU * 0.72);
    cx.stroke();
  } else {
    const flow = cx.createConicGradient(0, x, y);
    const primary = token("primary");
    flow.addColorStop(0, primary);
    flow.addColorStop(1 / 3, "oklch(0.69 0.138 10)");
    flow.addColorStop(2 / 3, "oklch(0.73 0.108 255)");
    flow.addColorStop(1, primary);
    const circle = new Path2D();
    circle.arc(x, y, radius, 0, TAU);
    cx.fillStyle = flow;
    cx.fill(circle);
    const hx = x - radius * 0.45;
    const hy = y - radius * 0.52;
    const sheen = cx.createRadialGradient(hx, hy, 0, hx, hy, radius * 1.25);
    sheen.addColorStop(0, "#ffffffbe");
    sheen.addColorStop(1, "#ffffff00");
    cx.fillStyle = sheen;
    cx.fill(circle);
  }
  cx.restore();
}
