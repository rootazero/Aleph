import { Scroll, signal, Text, View } from "nsh";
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

export function Activity(props: {
  plan(): Plan | null;
  nodes(): ChildActivityNode[];
  canOpen(): boolean;
  openChild(key: string): void;
}) {
  const expanded = signal<"plan" | "children" | null>(null);
  const toggle = (section: "plan" | "children") => expanded.set(expanded() === section ? null : section);
  const items = () => props.plan()?.items ?? [];
  const done = () => items().filter((item) => item.status === "completed").length;
  const running = () => props.nodes().filter((node) => node.lifecycle === "running").length;
  const hasPlan = () => !!props.plan()?.objective || items().length > 0;
  const childStatus = (node: ChildActivityNode) => [
    node.lifecycle.replaceAll("_", " "),
    node.last_activity?.replaceAll("_", " "),
    `${node.tool_count} ${node.tool_count === 1 ? "tool call" : "tool calls"}`,
  ].filter(Boolean).join(" · ");

  return <If when={hasPlan() || props.nodes().length > 0}>
    <View class="gap-1 border-t border-border pt-1">
      <View class="flex-row flex-wrap gap-2">
        <If when={hasPlan()}>
          <Button onPress={() => toggle("plan")} accessibilityLabel={`${expanded() === "plan" ? "Hide" : "Show"} plan`}
            class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
            <Text>Plan · {done()}/{items().length} completed</Text>
          </Button>
        </If>
        <If when={props.nodes().length > 0}>
          <Button onPress={() => toggle("children")} accessibilityLabel={`${expanded() === "children" ? "Hide" : "Show"} subagents`}
            class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
            <Text>Subagents · {running()}/{props.nodes().length} running</Text>
          </Button>
        </If>
      </View>
      <If when={expanded() === "plan" && hasPlan()}>
        <Scroll class="max-h-40" scrollbar>
          <View class="gap-1 px-2 pb-1">
            <If when={props.plan()?.objective}>{(objective) => <Text class="font-semibold">{objective()}</Text>}</If>
            <Each of={items().map((item, index) => ({ ...item, index }))} key={(item) => item.index}>
              {(item) => <Text>{planStatus[item().status]} · {item().text}</Text>}
            </Each>
          </View>
        </Scroll>
      </If>
      <If when={expanded() === "children" && props.nodes().length > 0}>
        <Scroll class="max-h-40" scrollbar>
          <View class="gap-1 px-2 pb-1">
            <Each of={props.nodes()} key={(node) => node.node_id}>
              {(node) => <View class="gap-1" style={{ paddingLeft: 10 * Math.max(0, node().depth - 1) }}>
                <If when={node().child_session} else={<Text class="font-semibold">{node().task}</Text>}>
                  {(key) => <Button onPress={() => props.openChild(key())} disabled={!props.canOpen()}
                    class="self-start rounded px-1 hover:bg-muted focus-visible:bg-muted">
                    <Text class="font-semibold">{node().task}</Text>
                  </Button>}
                </If>
                <Text class="text-muted-foreground">{childStatus(node())}</Text>
                <If when={node().result_preview}>{(preview) => <Text>{preview()}</Text>}</If>
              </View>}
            </Each>
          </View>
        </Scroll>
      </If>
    </View>
  </If>;
}
