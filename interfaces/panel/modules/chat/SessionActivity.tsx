import { lifecycle, reduceMotion, Text, View, type JSX } from "nsh";

export type OutcomeRef = { generation: string; run_id: string; seq: string };
export type SessionOutcome = { kind: "completed" | "failed"; result: OutcomeRef };
export type SessionActivity = SessionOutcome | { kind: "running" | "queued" | "waiting" };

export function readOutcome(value: SessionActivity | null | undefined): SessionOutcome | null {
  if (value?.kind !== "completed" && value?.kind !== "failed") return null;
  const ref = value.result;
  return ref && [ref.generation, ref.run_id, ref.seq].every((part) => typeof part === "string" && part.length > 0) ? value : null;
}

const badges = {
  waiting: ["■", "Needs your input", "等待处理"],
  running: ["◌", "Running", "运行中"],
  queued: ["◷", "Queued", "排队中"],
  failed: ["!", "Unread failure", "失败未读"],
  completed: ["✓", "Unread completion", "完成未读"],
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
    <If when={badge()}>{(state) => <Text testID={`session-activity-${props.session}`}
      accessibilityLabel={state()[props.chinese() ? 2 : 1]}
      class={`text-sm font-semibold ${props.activity()?.kind === "failed" ? "text-destructive" : "text-foreground"} ${spins() ? "animate-spin" : ""}`}>
      {state()[0]}
    </Text>}</If>
  </View>;
}
