import { Scroll, signal, Text, token, View } from "nsh";
import { Button } from "nsh/base";

export type Plan = {
  objective?: string;
  items: { text: string; status: "pending" | "in_progress" | "completed" }[];
};

export type ChildActivityNode = {
  node_id: string;
  child_session?: string;
  depth: number;
  task: string;
  lifecycle: "running" | "completed" | "failed" | "cancelled" | "timed_out";
  last_activity: string | null;
  tool_count: number;
  result_preview?: string;
};

const planStatus = {
  pending: "Pending",
  in_progress: "In progress",
  completed: "Completed",
};

const planRole = { pending: "tr-tool-pending", in_progress: "tr-tool-running", completed: "tr-tool-ok" } as const;
const agentRole = {
  running: planRole.in_progress,
  completed: planRole.completed,
  failed: "tr-tool-err",
  cancelled: planRole.pending,
  timed_out: "tr-tool-err",
} as const;
const statusColor = (role: (typeof agentRole)[keyof typeof agentRole]) => token(role) || token("muted-foreground");

export function Activity(props: {
  plan(): Plan | null;
  nodes(): ChildActivityNode[];
  canOpen(): boolean;
  fontFactor(): number;
  expanded?: boolean;
  openChild(key: string): void;
}) {
  const planOpen = signal(props.expanded ?? false);
  const childrenOpen = signal(props.expanded ?? false);
  const width = signal(0);
  const wide = () => width() >= 700 * props.fontFactor();
  const items = () => props.plan()?.items ?? [];
  const done = () => items().filter((item) => item.status === "completed").length;
  const running = () => props.nodes().filter((node) => node.lifecycle === "running").length;
  const hasPlan = () => !!props.plan()?.objective || items().length > 0;
  const currentTask = () => items().find((item) => item.status === "in_progress")?.text;
  const childStatus = (node: ChildActivityNode) => [
    node.lifecycle.replaceAll("_", " "),
    node.last_activity?.replaceAll("_", " "),
    `${node.tool_count} ${node.tool_count === 1 ? "tool call" : "tool calls"}`,
  ].filter(Boolean).join(" · ");

  return <If when={hasPlan() || props.nodes().length > 0}>
    <View class="shrink-0 gap-1 border-t border-border pt-1" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <View class="flex-row flex-wrap gap-2">
        <If when={hasPlan()}>
          <Button onPress={() => planOpen.update((open) => !open)} accessibilityLabel={`${planOpen() ? "Hide" : "Show"} plan`}
            class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
            <Text>Plan · {done()}/{items().length} completed</Text>
          </Button>
        </If>
        <If when={props.nodes().length > 0}>
          <Button onPress={() => childrenOpen.update((open) => !open)} accessibilityLabel={`${childrenOpen() ? "Hide" : "Show"} subagents`}
            class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
            <Text>Subagents · {running()}/{props.nodes().length} running</Text>
          </Button>
        </If>
      </View>
      <If when={!planOpen() && currentTask()}>
        <Text class="px-2" style={{ color: statusColor(planRole.in_progress) }}>{currentTask()}</Text>
      </If>
      <View class={wide() ? "flex-row gap-2" : "gap-1"}>
      <If when={planOpen() && hasPlan()}>
        <Scroll class={wide() ? "max-h-40 min-w-0 flex-1" : "max-h-40"} scrollbar>
          <View class="gap-1 px-2 pb-1">
            <If when={props.plan()?.objective}>{(objective) => <Text class="font-semibold">{objective()}</Text>}</If>
            <Each of={items().map((item, index) => ({ ...item, index }))} key={(item) => item.index}>
              {(item) => <Text style={{ color: statusColor(planRole[item().status]) }}>{planStatus[item().status]} · {item().text}</Text>}
            </Each>
          </View>
        </Scroll>
      </If>
      <If when={childrenOpen() && props.nodes().length > 0}>
        <Scroll class={wide() ? "max-h-40 min-w-0 flex-1" : "max-h-40"} scrollbar>
          <View class="gap-1 px-2 pb-1">
            <Each of={props.nodes()} key={(node) => node.node_id}>
              {(node) => <View class="gap-1" style={{ paddingLeft: 10 * Math.max(0, node().depth - 1) }}>
                <If when={node().child_session} else={<Text class="font-semibold">{node().task}</Text>}>
                  {(key) => <Button onPress={() => props.openChild(key())} disabled={!props.canOpen()}
                    class="self-start rounded px-1 hover:bg-muted focus-visible:bg-muted">
                    <Text class="font-semibold">{node().task}</Text>
                  </Button>}
                </If>
                <Text style={{ color: statusColor(agentRole[node().lifecycle]) }}>{childStatus(node())}</Text>
                <If when={node().result_preview}>{(preview) => <Text>{preview()}</Text>}</If>
              </View>}
            </Each>
          </View>
        </Scroll>
      </If>
      </View>
    </View>
  </If>;
}
