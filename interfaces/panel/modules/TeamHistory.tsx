import { Canvas, cleanup, List, Scroll, signal, Text, token, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { TeamTaskActivity } from "./TeamTaskActivity";
import { taskStatusLabel, type TeamTask } from "./teamTasks";

type Task = TeamTask;
type Journal = { task_id: string; summary: string; decisions?: string[]; artifacts_ref?: string[]; next_steps?: string[] };
type Mode = "plan" | "replay";
type TimelineRow = { key: string; time: number; label: string; detail: string };
type TraceItem = { id: string; [field: string]: unknown };
type Trace = { runs: TraceItem[]; comments: TraceItem[]; events: TraceItem[]; artifacts: TraceItem[] };

function planLayers(tasks: Task[]) {
  const byId = new Map(tasks.map((task) => [task.id, task]));
  const dependents = new Map<string, Task[]>();
  const pending = new Map<string, number>();
  for (const task of byId.values()) {
    const dependencies = new Set(task.dependencies?.filter((id) => byId.has(id)));
    pending.set(task.id, dependencies.size);
    for (const id of dependencies) {
      const waiting = dependents.get(id) ?? [];
      waiting.push(task);
      dependents.set(id, waiting);
    }
  }
  const layers: Task[][] = [];
  let layer = [...byId.values()].filter((task) => pending.get(task.id) === 0);
  while (layer.length) {
    layers.push(layer);
    const next: Task[] = [];
    for (const task of layer) {
      pending.delete(task.id);
      for (const dependent of dependents.get(task.id) ?? []) {
        const remaining = (pending.get(dependent.id) ?? 1) - 1;
        pending.set(dependent.id, remaining);
        if (remaining === 0) next.push(dependent);
      }
    }
    layer = next;
  }
  const unresolved = [...byId.values()].filter((task) => pending.has(task.id));
  return { layers, unresolved };
}

const COLUMN_WIDTH = 216;
const COLUMN_GAP = 48;
const ROW_HEIGHT = 84;
const HEADER_HEIGHT = 32;

function PlanGraph(props: { layers: Task[][]; chinese: () => boolean; renderNode: (task: () => Task) => JSX.Element }) {
  const { layers } = props;
  const width = layers.length * (COLUMN_WIDTH + COLUMN_GAP) - COLUMN_GAP;
  const height = HEADER_HEIGHT + Math.max(...layers.map((layer) => layer.length)) * ROW_HEIGHT;
  const positions = new Map<string, { x: number; y: number }>();
  layers.forEach((layer, column) => layer.forEach((task, row) => {
    positions.set(task.id, { x: column * (COLUMN_WIDTH + COLUMN_GAP), y: HEADER_HEIGHT + row * ROW_HEIGHT + 26 });
  }));
  const color = token("muted-foreground");
  return <Scroll horizontal scrollbar>
    <View class="relative flex-row" style={{ width, height, columnGap: COLUMN_GAP }}>
      <If when={layers.length > 1 && width <= 4096 && height <= 4096}>
        <Canvas accessibilityElementsHidden style={{ position: "absolute", left: 0, top: 0, width, height, pointerEvents: "none" }}
          draw={(cx) => {
            cx.strokeStyle = color;
            cx.lineWidth = 1.5;
            for (const layer of layers) {
              for (const task of layer) {
                const to = positions.get(task.id)!;
                for (const dependency of new Set(task.dependencies)) {
                  const from = positions.get(dependency);
                  if (!from) continue;
                  const start = from.x + COLUMN_WIDTH;
                  const mid = start + COLUMN_GAP / 2;
                  cx.beginPath();
                  cx.moveTo(start, from.y);
                  cx.lineTo(mid, from.y);
                  cx.lineTo(mid, to.y);
                  cx.lineTo(to.x, to.y);
                  cx.lineTo(to.x - 5, to.y - 3);
                  cx.moveTo(to.x, to.y);
                  cx.lineTo(to.x - 5, to.y + 3);
                  cx.stroke();
                }
              }
            }
          }} />
      </If>
      <Each of={layers}>{(layer, index) => <View style={{ width: COLUMN_WIDTH }}>
        <View style={{ height: HEADER_HEIGHT }}><Text class="font-semibold">
          {props.chinese() ? `第 ${index() + 1} 层` : `Layer ${index() + 1}`}
        </Text></View>
        <Each of={layer()} key={(task) => task.id}>{(task) => <View style={{ height: ROW_HEIGHT }}>{props.renderNode(task)}</View>}</Each>
      </View>}</Each>
    </View>
  </Scroll>;
}

function timeline(trace: Trace, t: (en: string, zh: string) => string): TimelineRow[] {
  const rows: TimelineRow[] = [];
  function add(key: string, items: TraceItem[], timestamp: string, label: string, describe: (item: TraceItem) => unknown) {
    for (const item of items) {
      const stamp = item[timestamp];
      const time = typeof stamp === "number" ? stamp * 1000 : typeof stamp === "string" ? Date.parse(stamp) : 0;
      const detail = describe(item);
      rows.push({ key: `${key}:${item.id}`, time: Number.isFinite(time) ? time : 0,
        label, detail: typeof detail === "string" ? detail : "" });
    }
  }
  add("run", trace.runs, "started_at", t("Run", "运行"), (row) => row.summary ?? row.error ?? row.status);
  add("comment", trace.comments, "created_at", t("Comment", "评论"), (row) => row.body);
  add("event", trace.events, "timestamp", t("Event", "事件"), (row) => row.event_type);
  add("artifact", trace.artifacts, "created_at", t("Artifact", "产物"), (row) => row.content ?? row.title);
  return rows.sort((a, b) => a.time - b.time);
}

export function TeamHistory(props: {
  sdk: PanelSdk; teamId: string; mode: Mode; chinese: () => boolean; wide: () => boolean;
  readTasks: () => Promise<Task[]>; invalidate: () => void; onUnavailable: () => void;
}) {
  const { sdk, teamId, mode } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const replay = mode === "replay";
  const tasks = signal<Task[] | null>(null);
  const journals = signal<Journal[]>([]);
  const selected = signal<Task | null>(null);
  const rows = signal<TimelineRow[] | null>(null);
  const boardError = signal("");
  const traceError = signal("");
  let disposed = false;
  let boardRead = 0;
  let traceRead = 0;
  let selectedId: string | undefined;
  cleanup(() => { disposed = true; });
  const current = () => sdk.active() && !disposed;
  const journal = (id: string) => journals().find((entry) => entry.task_id === id);

  async function select(task: Task | null) {
    const read = ++traceRead;
    selectedId = task?.id;
    selected.set(task);
    rows.set(null);
    traceError.set("");
    if (!task || !replay) return;
    try {
      const result = await sdk.invoke("teams.task.trace", { task_id: task.id }) as Trace;
      if (!current() || read !== traceRead) return;
      if (!result || ![result.runs, result.comments, result.events, result.artifacts].every(Array.isArray)) {
        throw new Error("Invalid task history");
      }
      rows.set(timeline(result, t));
    } catch (error) {
      if (!current() || read !== traceRead) return;
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) {
        selectedId = undefined;
        props.invalidate();
        void refresh();
      } else traceError.set(t("Unable to read task replay.", "无法读取任务回放。"));
    }
  }

  async function refresh() {
    const read = ++boardRead;
    traceRead += 1;
    selected.set(null);
    rows.set(null);
    traceError.set("");
    tasks.set(null);
    journals.set([]);
    boardError.set("");
    try {
      const rows = await props.readTasks();
      if (!current() || read !== boardRead) return;
      if (replay) {
        const records = await sdk.invoke("teams.task.journal.list", { team_id: teamId }) as { journals: Journal[] };
        if (!current() || read !== boardRead) return;
        if (!Array.isArray(records?.journals)) throw new Error("Invalid task journals");
        journals.set(records.journals);
      }
      tasks.set(rows);
      void select(rows.find((item) => item.id === selectedId) ?? null);
    } catch (error) {
      if (!current() || read !== boardRead) return;
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else boardError.set(replay ? t("Unable to read team replay.", "无法读取团队回放。") : t("Unable to read team plan.", "无法读取团队计划。"));
    }
  }

  cleanup(sdk.on(`team.${teamId}.task.`, () => { if (current()) void refresh(); }));
  cleanup(sdk.on("connection.", (event) => {
    if (current() && (event.topic === "connection.stale" || event.topic === "connection.warning")) void refresh();
  }));
  void refresh();

  const graph = () => planLayers(tasks() ?? []);
  const names = () => new Map(tasks()?.map((task) => [task.id, task.subject]));
  const planNode = (task: () => Task) => <View class="gap-1">
    <Button class="items-start bg-background" style={{ height: 52 }}
      accessibilityLabel={t(`Open plan task ${task().subject}`, `打开计划任务 ${task().subject}`)} onPress={() => void select(task())}>
      <Text class="truncate">{task().subject}</Text><Text class="truncate text-muted-foreground">{taskStatusLabel(task().status, props.chinese())}</Text>
    </Button>
    <If when={task().dependencies?.length}>
      <Text class="truncate text-xs text-muted-foreground">{task().dependencies?.map((id) =>
        `${names().get(id) ?? t(`Missing task ${id}`, `缺失任务 ${id}`)} → ${task().subject}`).join(" · ")}</Text>
    </If>
  </View>;

  return <View class="flex-1 min-h-0 gap-2">
    <Button class="self-start" onPress={() => { props.invalidate(); void refresh(); }}>
      <Text>{replay ? t("Refresh replay", "刷新回放") : t("Refresh plan", "刷新计划")}</Text>
    </Button>
    <If when={boardError()}><Text accessibilityLiveRegion="polite">{boardError()}</Text></If>
    <If when={tasks() === null && !boardError()}><Text>{replay ? t("Loading replay…", "正在加载回放…") : t("Loading plan…", "正在加载计划…")}</Text></If>
    <If when={tasks()?.length === 0}><Text>{t("No tasks", "暂无任务")}</Text></If>
    <If when={replay} else={<If when={selected()} else={<Scroll class="flex-1 min-h-0" scrollbar>
      <If when={graph().layers.length}><PlanGraph layers={graph().layers} chinese={props.chinese} renderNode={planNode} /></If>
      <If when={graph().unresolved.length}><View class="gap-2 rounded-(--radius) border border-border p-2">
        <Text class="font-semibold text-amber-600">{t("Dependency cycle or blocked by a cycle", "存在循环依赖或受循环依赖阻塞")}</Text>
        <Each of={graph().unresolved} key={(task) => task.id}>{planNode}</Each>
      </View></If>
    </Scroll>}>
      {(task) => <View class="flex-1 min-h-0 gap-2">
        <Button onPress={() => void select(null)}><Text>{t("Back to plan", "返回计划")}</Text></Button>
        <Text class="font-semibold">{task().subject}</Text>
        <TeamTaskActivity sdk={sdk} chinese={props.chinese} teamId={teamId} taskId={task().id} />
      </View>}
    </If>}>
      <View class={props.wide() ? "flex-1 min-h-0 flex-row gap-2" : "flex-1 min-h-0 gap-2"}>
        <If when={props.wide() || !selected()}>
          <List each={tasks() ?? []} keyExtractor={(task) => task.id}
            class={props.wide() ? "w-56 min-h-0 border-r border-border pr-2" : "flex-1 min-h-0"}>
            {(task) => <Button selected={selected()?.id === task().id} accessibilityLabel={t(`Replay task ${task().subject}`, `回放任务 ${task().subject}`)}
              onPress={() => void select(task())}>
              <Text>{task().subject}</Text>
              <If when={journal(task().id)}><Text>{t("Journal recorded", "已有退出日志")}</Text></If>
            </Button>}
          </List>
        </If>
        <If when={selected()}>{(task) => <View class="flex-1 min-w-0 min-h-0 gap-2">
          <If when={!props.wide()}>
            <Button class="self-start" onPress={() => void select(null)}><Text>{t("Back to replay tasks", "返回回放任务")}</Text></Button>
          </If>
          <List each={rows() ?? []} keyExtractor={(row) => row.key} class="flex-1 min-h-0"
            header={<View class="gap-2 pb-2">
              <Text class="font-semibold">{task().subject}</Text>
              <If when={journal(task().id)}>{(entry) => <View class="gap-1">
                <Text class="text-sm font-semibold">{t("Exit journal", "退出日志")}</Text>
                <Text>{entry().summary}</Text>
                <Each of={[[t("Decisions", "决策"), entry().decisions], [t("Artifacts", "产物"), entry().artifacts_ref],
                  [t("Next steps", "后续步骤"), entry().next_steps]] as const} key={([label]) => label}>{(section) =>
                  <If when={section()[1]?.length}><Text class="text-sm text-muted-foreground">{section()[0]} · {section()[1]?.join(" · ")}</Text></If>
                }</Each>
              </View>}</If>
              <If when={traceError()}>
                <Text accessibilityLiveRegion="polite">{traceError()}</Text>
                <Button onPress={() => void select(task())}><Text>{t("Retry task replay", "重试任务回放")}</Text></Button>
              </If>
              <If when={rows() === null && !traceError()}><Text>{t("Loading task replay…", "正在加载任务回放…")}</Text></If>
              <If when={rows()?.length === 0}><Text>{t("No recorded activity", "暂无活动记录")}</Text></If>
            </View>}>
            {(row) => <View class="gap-1 border-b border-border p-2">
              <Text class="text-muted-foreground">{row().time ? `${row().label} · ${new Date(row().time).toLocaleString()}` : row().label}</Text>
              <Text>{row().detail}</Text>
            </View>}
          </List>
        </View>}</If>
      </View>
    </If>
  </View>;
}
