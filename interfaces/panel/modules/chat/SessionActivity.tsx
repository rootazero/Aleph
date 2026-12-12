import { Canvas, lifecycle, Path2D, reduceMotion, token, View, type JSX } from "nsh";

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
  waiting: ["M4 4h8v8H4z", "Needs your input", "等待处理"],
  running: ["M14 8a6 6 0 1 1-6-6", "Running", "运行中"],
  queued: ["M14 8a6 6 0 1 1-12 0a6 6 0 1 1 12 0M8 4.5V8l2.5 1.5", "Queued", "排队中"],
  failed: ["M8 2.5v7M8 13v.2", "Unread failure", "失败未读"],
  completed: ["M2.5 8.5l3.5 3.4L13.5 4", "Unread completion", "完成未读"],
} as const;

export function SessionActivityBadge(props: {
  activity: () => SessionActivity | null;
  chinese: () => boolean;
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
      accessibilityLabel={state()[props.chinese() ? 2 : 1]}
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
