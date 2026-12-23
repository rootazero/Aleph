import type { Translator } from "../../i18n";
import { Canvas, cleanup, effect, lifecycle, Path2D, reduceMotion, signal, Text, token, View, type JSX } from "nsh";

// Animate one glyph mask in the compositor, without repainting the transcript.
// The band spans half the label. A short plateau keeps the light on each stroke.
const shine = (x: number) => `linear-gradient(90deg, rgba(0,0,0,0.64) ${x - 25}%, black ${x - 5}%, black ${x + 5}%, rgba(0,0,0,0.64) ${x + 25}%)`;
const leading = shine(-25);
const trailing = shine(125);
const SWEEP_MS = 1714;
const CYCLE_MS = 2000;

export function ReplyStatus(props: { foreground: () => boolean; label: string }) {
  const sweeping = signal(false);
  const active = () => props.foreground() && lifecycle() === "active" && !reduceMotion();
  effect(() => {
    if (!active()) return;
    const sweep = () => {
      sweeping.set(true);
      timer = setTimeout(() => {
        sweeping.set(false);
        timer = setTimeout(sweep, CYCLE_MS - SWEEP_MS);
      }, SWEEP_MS);
    };
    let timer = setTimeout(sweep, 60);
    cleanup(() => { clearTimeout(timer); sweeping.set(false); });
  });
  return <View testID="chat-reply-status" style={active() ? {
    maskImage: sweeping() ? trailing : leading,
    transitionProperty: "mask-image", transitionTimingFunction: "linear",
    transitionDuration: sweeping() ? SWEEP_MS : 0,
  } : {}}>
    <Text class="text-xs text-foreground" accessibilityLiveRegion="polite">{props.label}</Text>
  </View>;
}

export type OutcomeRef = { generation: string; run_id: string; seq: string };
export type SessionOutcome = { kind: "completed" | "failed"; result: OutcomeRef };
export type SessionActivity = SessionOutcome | { kind: "running" | "queued" | "waiting" };

export function readOutcome(value: SessionActivity | null | undefined): SessionOutcome | null {
  if (value?.kind !== "completed" && value?.kind !== "failed") return null;
  const ref = value.result;
  return ref && [ref.generation, ref.run_id, ref.seq].every((part) => typeof part === "string" && part.length > 0) ? value : null;
}

// Fixed 16 px paths keep the state legible across system fonts.
const badges = {
  waiting: ["M4 4h8v8H4z", (t: Translator) => t("conversations.panel.needs_your_input")],
  running: ["M14 8a6 6 0 1 1-6-6", (t: Translator) => t("conversations.panel.running")],
  queued: ["M14 8a6 6 0 1 1-12 0a6 6 0 1 1 12 0M8 4.5V8l2.5 1.5", (t: Translator) => t("conversations.panel.queued")],
  failed: ["M8 2.5v7M8 13v.2", (t: Translator) => t("conversations.panel.unread_failure")],
  completed: ["M2.5 8.5l3.5 3.4L13.5 4", (t: Translator) => t("conversations.panel.unread_completion")],
} as const;

export function SessionActivityBadge(props: {
  activity: () => SessionActivity | null;
  t: Translator;
  foreground: () => boolean;
  session: string;
}): JSX.Element {
  const badge = () => {
    const value = props.activity();
    if (!value) return null;
    const kind = value.kind;
    if (kind === "waiting" || kind === "running" || kind === "queued") return badges[kind];
    return readOutcome(value) ? badges[kind] : null;
  };
  const spins = () => props.activity()?.kind === "running" && !reduceMotion() && lifecycle() === "active" && props.foreground();
  return <View class="h-5 w-5 shrink-0 items-center justify-center">
    <If when={badge()}>{(state) => <Canvas testID={`session-activity-${props.session}`}
      accessibilityLabel={state()[1](props.t)}
      class={spins() ? "animate-spin" : ""} style={{ width: 16, height: 16, animationDuration: 950 }}
      draw={(cx) => {
        cx.clearRect(0, 0, 16, 16);
        const kind = props.activity()?.kind;
        const path = new Path2D(state()[0]);
        cx.fillStyle = cx.strokeStyle = token(kind === "failed" ? "destructive" : "foreground");
        cx.lineCap = cx.lineJoin = "round";
        cx.lineWidth = kind === "failed" ? 2.2 : 1.7;
        if (kind === "waiting") cx.fill(path);
        else cx.stroke(path);
      }} />}</If>
  </View>;
}
