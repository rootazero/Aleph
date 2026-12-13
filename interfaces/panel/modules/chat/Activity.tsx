import { Scroll, signal, Text, token, View, type ViewRef } from "nsh";
import { PanelAction } from "../../ui";

type PlanItem = { number?: number; text: string; status: "pending" | "in_progress" | "completed" };
export type Plan = {
  plan: { objective?: string; items: PlanItem[] } | null;
  planIndices: number[];
  planActive: number | null;
  planCompleted: number;
  planTotal: number;
  planRetry: boolean;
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
  pending: { icon: "○", en: "Pending", zh: "待处理" },
  in_progress: { icon: "◐", en: "In progress", zh: "进行中" },
  completed: { icon: "✓", en: "Completed", zh: "已完成" },
};

function TaskRow(props: { item: PlanItem; number: number; last: boolean; chinese: boolean }) {
  const status = () => planStatus[props.item.status];
  const active = () => props.item.status === "in_progress";
  const tone = () => active() ? "text-primary font-semibold" :
    props.item.status === "completed" ? "text-muted-foreground" : "text-foreground";
  return <View class="flex-row min-w-0 gap-2" accessible
    accessibilityLabel={`${props.chinese ? status().zh : status().en} #${props.number} ${props.item.text}`}>
    <Text class={`font-mono text-sm ${tone()}`}>{`${props.last ? "└" : "├"} ${status().icon} #${props.number}`}</Text>
    <Text class={`flex-1 min-w-0 text-sm ${tone()}`} style={{ numberOfLines: active() ? 2 : undefined }}>{props.item.text}</Text>
  </View>;
}

function Checklist(props: {
  value: Plan;
  chinese: boolean;
  expanded: boolean;
  toggle?: () => void;
  retry: () => void;
}) {
  let disclosure: ViewRef | undefined;
  const toggle = () => {
    disclosure?.focus();
    props.toggle?.();
  };
  const total = () => props.value.planTotal;
  const counts = () => `${props.value.planCompleted}/${total()}`;
  const active = () => props.value.planActive;
  const hidden = () => total() - (active() == null ? 0 : 1);
  const expandLabel = () => props.chinese ? `再显示 ${hidden()} 条任务` : `Show ${hidden()} more ${hidden() === 1 ? "task" : "tasks"}`;
  const indices = () => props.value.planIndices;
  const item = (source: number) => props.value.plan!.items[source];
  const number = (source: number) => item(source).number ?? source + 1;
  const current = () => {
    const source = active();
    return source == null || props.expanded ? null : `#${number(source)} ${item(source).text}`;
  };
  return <View class="min-w-0 gap-1 px-2 pb-1">
    <View class="flex-row items-center gap-1">
      <If when={total() > 0}>
        <Text class="text-sm font-semibold text-foreground">{counts()}</Text>
        <View class="flex-1 min-w-0">
          <If when={current()}>{(title) =>
            <View role="button" focusable onPress={toggle} accessible
              accessibilityLabel={`${props.chinese ? "进行中" : "In progress"} ${title()}`}>
              <Text class="text-sm font-semibold text-primary" style={{ numberOfLines: 1 }}>{`◐ ${title()}`}</Text>
            </View>}
          </If>
        </View>
      </If>
      <If when={props.value.planRetry}>
        <PanelAction tone="quiet" label={props.chinese ? "重试" : "Retry"} onPress={props.retry}
          accessibilityLabel={props.chinese ? "重试同步计划" : "Retry plan sync"} />
      </If>
      <If when={(hidden() > 0 || props.expanded && total() > 0) && !!props.toggle}>
        <PanelAction ref={(node) => { disclosure = node; }} tone="quiet" expanded={props.expanded} onPress={toggle}
          label={props.expanded ? (props.chinese ? "收起" : "Collapse") : `${hidden()} more`}
          accessibilityLabel={props.expanded ? (props.chinese ? "收起任务" : "Collapse tasks") : expandLabel()} />
      </If>
    </View>
    <If when={(props.expanded || !total()) && props.value.plan?.objective}>{(objective) =>
      <Text class="text-sm text-foreground" style={{ numberOfLines: 2 }}>{objective()}</Text>}
    </If>
    <If when={props.expanded && total() > 0}>
      <Scroll class="max-h-28 min-w-0" scrollbar testID="plan-rows">
        <View class="gap-1">
          <Each of={indices()} key={(source) => source}>{(source) =>
            <TaskRow item={item(source())} number={number(source())}
              last={source() === indices()[total() - 1]} chinese={props.chinese} />}
          </Each>
        </View>
      </Scroll>
    </If>
  </View>;
}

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
  chinese(): boolean;
  planExpanded?: () => boolean;
  togglePlan?: () => void;
  retryPlan(): void;
  openChild(key: string): void;
}) {
  const childrenOpen = signal(props.expanded ?? false);
  const width = signal(0);
  const wide = () => width() >= 700 * props.fontFactor();
  const running = () => props.nodes().filter((node) => node.lifecycle === "running").length;
  const childStatus = (node: ChildActivityNode) => [
    node.lifecycle.replaceAll("_", " "),
    node.last_activity?.replaceAll("_", " "),
    `${node.tool_count} ${node.tool_count === 1 ? "tool call" : "tool calls"}`,
  ].filter(Boolean).join(" · ");

  return <If when={!!props.plan() || props.nodes().length > 0}>
    <View class="shrink-0 gap-1 border-t border-border pt-1" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <If when={props.nodes().length > 0}>
        <PanelAction onPress={() => childrenOpen.update((open) => !open)} accessibilityLabel={`${childrenOpen() ? "Hide" : "Show"} subagents`}
          tone="quiet" class="self-start">
          <Text>Subagents · {running()}/{props.nodes().length} running</Text>
        </PanelAction>
      </If>
      <View class={wide() ? "flex-row gap-2" : "gap-1"}>
      <If when={props.plan()}>{(value) =>
        <View class={wide() ? "flex-1 min-w-0" : "min-w-0"}>
          <Checklist value={value()} chinese={props.chinese()} expanded={props.planExpanded?.() ?? true}
            toggle={props.togglePlan} retry={props.retryPlan} />
        </View>}
      </If>
      <If when={childrenOpen() && props.nodes().length > 0}>
        <Scroll class={wide() ? "max-h-40 min-w-0 flex-1" : "max-h-40"} scrollbar>
          <View class="gap-1 px-2 pb-1">
            <Each of={props.nodes()} key={(node) => node.node_id}>
              {(node) => <View class="gap-1" style={{ paddingLeft: 10 * Math.max(0, node().depth - 1) }}>
                <If when={node().child_session} else={<Text class="font-semibold">{node().task}</Text>}>
                  {(key) => <PanelAction onPress={() => props.openChild(key())} disabled={!props.canOpen()}
                    tone="quiet" class="self-start">
                    <Text class="font-semibold">{node().task}</Text>
                  </PanelAction>}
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
