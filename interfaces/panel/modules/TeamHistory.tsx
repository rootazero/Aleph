import { messageSignal, type Translator } from "../i18n";
import { batch, Canvas, cleanup, computed, List, Scroll, signal, Text, token, View, type JSX } from "nsh";
import { NavigationRow, PanelAction, PanelEmpty, PanelSection, PanelStatus } from "../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { TeamTaskActivity, TeamTaskJournalView } from "./TeamTaskActivity";
import { formatTeamTaskTimestamp, taskStatusColor, taskStatusLabel, teamTaskTimestamp, type TeamTask, type TeamTaskJournal } from "./teamTasks";

type Task = TeamTask;
type Mode = "plan" | "replay";
type TimelineRow = { key: string; time?: number; label: string; metadata: string; detail: string };
type TraceItem = { id: string; [field: string]: unknown };
type Trace = { runs: TraceItem[]; comments: TraceItem[]; events: TraceItem[]; artifacts: TraceItem[]; journal?: TeamTaskJournal | null };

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
  return { layers, unresolved, byId };
}

const COLUMN_WIDTH = 216;
const COLUMN_GAP = 48;
const ROW_HEIGHT = 84;
const HEADER_HEIGHT = 32;

function PlanGraph(props: { layers: Task[][]; t: Translator; renderNode: (task: () => Task) => JSX.Element }) {
  const { layers } = props;
  const width = layers.length * (COLUMN_WIDTH + COLUMN_GAP) - COLUMN_GAP;
  const height = HEADER_HEIGHT + Math.max(...layers.map((layer) => layer.length)) * ROW_HEIGHT;
  const drawEdges = layers.length > 1 && width <= 4096 && height <= 4096;
  const color = token("muted-foreground");
  return <Scroll horizontal scrollbar>
    <View class="relative flex-row" style={{ width, height, columnGap: COLUMN_GAP }}>
      <If when={drawEdges}>
        <Canvas accessibilityElementsHidden style={{ position: "absolute", left: 0, top: 0, width, height, pointerEvents: "none" }}
          draw={(cx) => {
            const positions = new Map<string, { x: number; y: number }>();
            layers.forEach((layer, column) => layer.forEach((task, row) => {
              positions.set(task.id, { x: column * (COLUMN_WIDTH + COLUMN_GAP), y: HEADER_HEIGHT + row * ROW_HEIGHT + 26 });
            }));
            cx.strokeStyle = color;
            cx.lineWidth = 1.5;
            cx.beginPath();
            for (const layer of layers) {
              for (const task of layer) {
                const to = positions.get(task.id)!;
                for (const dependency of new Set(task.dependencies ?? [])) {
                  const from = positions.get(dependency);
                  if (!from) continue;
                  const start = from.x + COLUMN_WIDTH;
                  const mid = start + COLUMN_GAP / 2;
                  cx.moveTo(start, from.y);
                  cx.lineTo(mid, from.y);
                  cx.lineTo(mid, to.y);
                  cx.lineTo(to.x, to.y);
                  cx.lineTo(to.x - 5, to.y - 3);
                  cx.moveTo(to.x, to.y);
                  cx.lineTo(to.x - 5, to.y + 3);
                }
              }
            }
            cx.stroke();
          }} />
      </If>
      <Each of={layers}>{(layer, index) => <View style={{ width: COLUMN_WIDTH }}>
        <View style={{ height: HEADER_HEIGHT }}><Text class="font-semibold">
          {props.t("teams.panel.history_layer_index", { index: String(index() + 1) })}
        </Text></View>
        <Each of={layer()} key={(task) => task.id}>{(task) => <View style={{ height: ROW_HEIGHT }}>{props.renderNode(task)}</View>}</Each>
      </View>}</Each>
    </View>
  </Scroll>;
}

function timeline(trace: Trace, t: Translator): TimelineRow[] {
  const rows: TimelineRow[] = [];
  function add(key: string, items: TraceItem[], timestamp: string, label: string, actor: string, fields: string[], describe: (item: TraceItem) => unknown) {
    for (const item of items) {
      const detail = describe(item);
      const metadata = [actor, ...fields].map((field) => item[field]).filter((value) => typeof value === "string" && value).join(" · ");
      rows.push({ key: `${key}:${item.id}`, time: teamTaskTimestamp(item[timestamp]), label, metadata,
        detail: typeof detail === "string" ? detail : "" });
    }
  }
  add("run", trace.runs, "started_at", t("teams.panel.history_run"), "agent_id", ["status"], (row) => [row.summary, row.error].filter(Boolean).join("\n"));
  add("comment", trace.comments, "created_at", t("teams.panel.history_comment"), "author", [], (row) => row.body);
  add("event", trace.events, "timestamp", t("teams.panel.history_event"), "agent_id", [], (row) => row.event_type);
  add("artifact", trace.artifacts, "created_at", t("teams.panel.history_artifact"), "agent_id", ["artifact_type", "title"], (row) => row.content);
  return rows.sort((a, b) => (a.time ?? 0) - (b.time ?? 0));
}

export function TeamHistory(props: {
  sdk: PanelSdk; teamId: string; mode: Mode; t: Translator; wide: () => boolean;
  readTasks: () => Promise<Task[]>; invalidate: () => void; onUnavailable: () => void;
}) {
  const { sdk, teamId, mode } = props;
  const replay = mode === "replay";
  const tasks = signal<Task[] | null>(null);
  const journalIds = signal<Set<string>>(new Set());
  const selected = signal<Task | null>(null);
  const trace = signal<{ rows: TimelineRow[]; journal: TeamTaskJournal | null } | null>(null);
  const boardError = messageSignal(props.t);
  const refreshing = signal(false);
  const traceError = messageSignal(props.t);
  let disposed = false;
  let boardRead = 0;
  let traceRead = 0;
  cleanup(() => { disposed = true; });
  const current = () => sdk.active() && !disposed;

  async function select(task: Task | null, keepTrace = false) {
    const read = ++traceRead;
    batch(() => {
      selected.set(task);
      if (!keepTrace || !task) trace.set(null);
      traceError.set("");
    });
    if (!task || !replay) return;
    try {
      const result = await sdk.invoke("teams.task.trace", { task_id: task.id }) as Trace;
      if (!current() || read !== traceRead) return;
      if (!result || ![result.runs, result.comments, result.events, result.artifacts].every(Array.isArray)) {
        throw new Error("Invalid task history");
      }
      trace.set({ rows: timeline(result, props.t), journal: result.journal?.task_id === task.id ? result.journal : null });
    } catch (error) {
      if (!current() || read !== traceRead) return;
      trace.set(null);
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) {
        void select(null);
        props.invalidate();
        void refresh();
      } else traceError.set({ key: "teams.panel.history_unable_to_read_task_replay", args: undefined });
    }
  }

  async function refresh() {
    const read = ++boardRead;
    traceRead += 1;
    refreshing.set(true);
    boardError.set("");
    try {
      const rows = await props.readTasks();
      if (!current() || read !== boardRead) return;
      if (replay) {
        const records = await sdk.invoke("teams.task.journal.list", { team_id: teamId }) as { journals: Pick<TeamTaskJournal, "task_id">[] };
        if (!current() || read !== boardRead) return;
        if (!Array.isArray(records?.journals)) throw new Error("Invalid task journals");
        journalIds.set(new Set(records.journals.map((entry) => entry.task_id)));
      }
      batch(() => {
        tasks.set(rows);
        const id = selected()?.id;
        void select(rows.find((item) => item.id === id) ?? null, true);
      });
    } catch (error) {
      if (!current() || read !== boardRead) return;
      batch(() => {
        void select(null);
        tasks.set(null);
        journalIds.set(new Set());
        if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) props.onUnavailable();
        else boardError.set(replay ? { key: "teams.panel.history_unable_to_read_team_replay", args: undefined } : { key: "teams.panel.history_unable_to_read_team_plan", args: undefined });
      });
    } finally {
      if (current() && read === boardRead) refreshing.set(false);
    }
  }

  cleanup(sdk.on(`team.${teamId}.task.`, () => { if (current()) void refresh(); }));
  cleanup(sdk.on("connection.", (event) => {
    if (current() && (event.topic === "connection.stale" || event.topic === "connection.warning")) void refresh();
  }));
  void refresh();

  const graph = computed(() => planLayers(tasks() ?? []));
  const dependencyName = (id: string) => graph().byId.get(id)?.subject ?? props.t("teams.panel.history_missing_task_id", { id: String(id) });
  const replayTaskStatus = (task: Task) => `${taskStatusLabel(task.status, props.t)} · ${task.owner || props.t("teams.panel.directory_unassigned")}`;
  const planNode = (task: () => Task) => <View class="gap-1">
    {/* A fixed height: the plan graph lays its edges out from the node size. */}
    <PanelAction class="h-[52px] flex-col items-start justify-start bg-background"
      accessibilityLabel={props.t("teams.panel.history_open_plan_task_subject", { subject: String(task().subject) })} onPress={() => void select(task())}>
      <Text class="truncate text-sm text-foreground">{task().subject}</Text>
      <View class="flex-row items-center gap-2">
        <View class={`h-2 w-2 shrink-0 rounded-full ${taskStatusColor(task().status)}`} />
        <Text class="truncate text-sm text-muted-foreground">{taskStatusLabel(task().status, props.t)}</Text>
      </View>
    </PanelAction>
    <If when={task().dependencies?.length}>
      <Text class="truncate text-xs text-muted-foreground">{task().dependencies?.map((id) =>
        `${dependencyName(id)} → ${task().subject}`).join(" · ")}</Text>
    </If>
  </View>;

  return <View class="flex-1 min-h-0 gap-2">
    <PanelAction class="self-start" disabled={refreshing()} onPress={() => { props.invalidate(); void refresh(); }}
      label={replay ? props.t("teams.panel.history_refresh_replay") : props.t("teams.panel.history_refresh_plan")} />
    <If when={refreshing() && tasks() !== null}>
      <PanelStatus message={replay ? props.t("teams.panel.history_refreshing_replay") : props.t("teams.panel.history_refreshing_plan")} />
    </If>
    <If when={boardError()}>{(message) => <PanelStatus error message={message()} />}</If>
    <If when={tasks() === null && !boardError()}><PanelStatus message={replay ? props.t("teams.panel.history_loading_replay") : props.t("teams.panel.history_loading_plan")} /></If>
    <If when={tasks()?.length === 0}><PanelEmpty text={props.t("teams.panel.board_no_tasks")} /></If>
    <If when={replay} else={<If when={selected()} else={<Scroll class="flex-1 min-h-0" scrollbar>
      <If when={graph().layers.length}><PlanGraph layers={graph().layers} t={props.t} renderNode={planNode} /></If>
      <If when={graph().unresolved.length}><PanelSection>
        <Text class="text-sm font-semibold text-amber-600">{props.t("teams.panel.history_dependency_cycle_or_blocked_by_a_cycle")}</Text>
        <Each of={graph().unresolved} key={(task) => task.id}>{planNode}</Each>
      </PanelSection></If>
    </Scroll>}>
      {(task) => <View class="flex-1 min-h-0 gap-2">
        <PanelAction class="self-start" onPress={() => void select(null)} label={props.t("teams.panel.history_back_to_plan")} />
        <Text class="text-sm font-semibold text-foreground">{task().subject}</Text>
        <TeamTaskActivity sdk={sdk} t={props.t} teamId={teamId} taskId={task().id}
          header={<If when={task().dependencies?.length}>
            <View class="gap-1 border-b border-border pb-2">
              <Text class="font-semibold">{props.t("teams.panel.history_prerequisites")}</Text>
              <Each of={[...new Set(task().dependencies ?? [])]} key={(id) => id}>{(id) => <Text>{dependencyName(id())}</Text>}</Each>
            </View>
          </If>} />
      </View>}
    </If>}>
      <View class="shrink-0 gap-1">
        <Text class="font-semibold">{props.t("teams.panel.history_audit_trail")}</Text>
        <Text class="text-sm text-muted-foreground">{props.t("teams.panel.history_review_task_runs_comments_events_artifacts_and")}</Text>
        <If when={!selected() && !!tasks()?.length}><Text class="text-sm text-muted-foreground">
          {props.t("teams.panel.history_select_a_task_to_view_its_replay")}
        </Text></If>
      </View>
      <View class={props.wide() ? "flex-1 min-h-0 flex-row gap-2" : "flex-1 min-h-0 gap-2"}>
        <If when={props.wide() || !selected()}>
          <List each={tasks() ?? []} keyExtractor={(task) => task.id}
            class={props.wide() ? "w-56 min-h-0 border-r border-border pr-2" : "flex-1 min-h-0"}>
            {(task) => <NavigationRow selected={selected()?.id === task().id} label={props.t("teams.panel.history_replay_task_subject", { subject: String(task().subject) })}
              accessibilityDescription={replayTaskStatus(task())}
              onPress={() => void select(task())}>
              <View class="min-w-0 flex-1 gap-0.5">
                <Text class="text-sm text-foreground">{task().subject}</Text>
                <Text class="text-sm text-muted-foreground">{replayTaskStatus(task())}</Text>
                <If when={journalIds().has(task().id)}><Text class="text-sm text-muted-foreground">{props.t("teams.panel.history_journal_recorded")}</Text></If>
              </View>
            </NavigationRow>}
          </List>
        </If>
        <If when={selected()}>{(task) => <View class="flex-1 min-w-0 min-h-0 gap-2">
          <If when={!props.wide()}>
            <PanelAction class="self-start" onPress={() => void select(null)} label={props.t("teams.panel.history_back_to_replay_tasks")} />
          </If>
          <List each={trace()?.rows ?? []} keyExtractor={(row) => row.key} class="flex-1 min-h-0"
            header={<View class="gap-2 pb-2">
              <Text class="text-sm font-semibold text-foreground">{task().subject}</Text>
              <Text testID="replay-task-status" class="text-sm text-muted-foreground">{replayTaskStatus(task())}</Text>
              <If when={trace()?.journal}>{(entry) => <TeamTaskJournalView journal={entry()} t={props.t} />}</If>
              <If when={traceError()}>
                <PanelStatus error message={traceError()} />
                <PanelAction class="self-start" onPress={() => void select(task())} label={props.t("teams.panel.history_retry_task_replay")} />
              </If>
              <If when={trace() === null && !traceError()}><PanelStatus message={props.t("teams.panel.history_loading_task_replay")} /></If>
              <If when={trace()?.rows.length === 0}><PanelEmpty text={props.t("teams.panel.history_no_recorded_activity")} /></If>
            </View>}>
            {(row) => <View class="gap-1 border-b border-border p-2">
              <Text class="text-muted-foreground">{[row().label, formatTeamTaskTimestamp(row().time, props.t)].filter(Boolean).join(" · ")}</Text>
              <If when={row().metadata}><Text class="text-sm text-muted-foreground">{row().metadata}</Text></If>
              <If when={row().detail}><Text>{row().detail}</Text></If>
            </View>}
          </List>
        </View>}</If>
      </View>
    </If>
  </View>;
}
