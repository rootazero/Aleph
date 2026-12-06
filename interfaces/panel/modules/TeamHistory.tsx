import { cleanup, List, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { TeamTaskActivity } from "./TeamTaskActivity";

type Task = { id: string; subject: string; status: string; dependencies?: string[] };
type Journal = { task_id: string; summary: string };
type Mode = "plan" | "replay";
type TimelineRow = { key: string; time: number; label: string; detail: string };
type TraceItem = { id: string; [field: string]: unknown };
type Trace = { runs: TraceItem[]; comments: TraceItem[]; events: TraceItem[]; artifacts: TraceItem[] };

function planLayers(tasks: Task[]): Task[][] {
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
  if (pending.size) layers.push([...byId.values()].filter((task) => pending.has(task.id)));
  return layers;
}

function timeline(trace: Trace): TimelineRow[] {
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
  add("run", trace.runs, "started_at", "Run", (row) => row.summary ?? row.error ?? row.status);
  add("comment", trace.comments, "created_at", "Comment", (row) => row.body);
  add("event", trace.events, "timestamp", "Event", (row) => row.event_type);
  add("artifact", trace.artifacts, "created_at", "Artifact", (row) => row.content ?? row.title);
  return rows.sort((a, b) => a.time - b.time);
}

export function TeamHistory(props: { sdk: PanelSdk; teamId: string; mode: Mode; onUnavailable: () => void }) {
  const { sdk, teamId, mode } = props;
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
      rows.set(timeline(result));
    } catch {
      if (current() && read === traceRead) traceError.set("Unable to read task replay.");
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
      const reply = await sdk.invoke("teams.list_tasks", { team_id: teamId }) as { tasks: Task[] };
      if (!current() || read !== boardRead) return;
      if (!Array.isArray(reply?.tasks) || reply.tasks.some((task) => !task || typeof task.id !== "string" ||
        typeof task.subject !== "string" || typeof task.status !== "string" ||
        (task.dependencies !== undefined && (!Array.isArray(task.dependencies) || task.dependencies.some((id) => typeof id !== "string"))))) {
        throw new Error("Invalid task list");
      }
      if (replay) {
        const records = await sdk.invoke("teams.task.journal.list", { team_id: teamId }) as { journals: Journal[] };
        if (!current() || read !== boardRead) return;
        if (!Array.isArray(records?.journals)) throw new Error("Invalid task journals");
        journals.set(records.journals);
      }
      tasks.set(reply.tasks);
      void select(reply.tasks.find((item) => item.id === selectedId) ?? null);
    } catch (error) {
      if (!current() || read !== boardRead) return;
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else boardError.set(replay ? "Unable to read team replay." : "Unable to read team plan.");
    }
  }

  cleanup(sdk.on(`team.${teamId}.task.`, () => { if (current()) void refresh(); }));
  cleanup(sdk.on("connection.", (event) => {
    if (current() && (event.topic === "connection.stale" || event.topic === "connection.warning")) void refresh();
  }));
  void refresh();

  const layers = () => planLayers(tasks() ?? []);
  const names = () => new Map(tasks()?.map((task) => [task.id, task.subject]));

  return <View class="flex-1 min-h-0 gap-2">
    <Button onPress={() => void refresh()}><Text>{replay ? "Refresh replay" : "Refresh plan"}</Text></Button>
    <If when={boardError()}><Text accessibilityLiveRegion="polite">{boardError()}</Text></If>
    <If when={tasks() === null && !boardError()}><Text>{replay ? "Loading replay…" : "Loading plan…"}</Text></If>
    <If when={tasks()?.length === 0}><Text>No tasks</Text></If>
    <If when={replay} else={<If when={selected()} else={<Scroll class="flex-1 min-h-0" scrollbar>
      <View class="flex-row flex-wrap gap-3">
        <Each of={layers()}>{(layer, index) => <View class="min-w-48 gap-2 rounded-(--radius) border border-border p-2">
          <Text class="font-semibold">{`Layer ${index() + 1}`}</Text>
          <Each of={layer()} key={(task) => task.id}>{(task) => <View class="gap-1">
            <Button accessibilityLabel={`Open plan task ${task().subject}`} onPress={() => void select(task())}>
              <Text>{task().subject}</Text><Text class="text-muted-foreground">{task().status.replaceAll("_", " ")}</Text>
            </Button>
            <If when={task().dependencies?.length}>
              <Text class="text-muted-foreground">{task().dependencies?.map((id) => `${names().get(id) ?? id} → ${task().subject}`).join(" · ")}</Text>
            </If>
          </View>}</Each>
        </View>}</Each>
      </View>
    </Scroll>}>
      {(task) => <View class="flex-1 min-h-0 gap-2">
        <Button onPress={() => void select(null)}><Text>Back to plan</Text></Button>
        <Text class="font-semibold">{task().subject}</Text>
        <TeamTaskActivity sdk={sdk} teamId={teamId} taskId={task().id} />
      </View>}
    </If>}>
      <View class="flex-1 min-h-0 gap-2">
        <List each={tasks() ?? []} keyExtractor={(task) => task.id} class="flex-1 min-h-0">
          {(task) => <Button selected={selected()?.id === task().id} accessibilityLabel={`Replay task ${task().subject}`}
            onPress={() => void select(task())}>
            <Text>{task().subject}</Text>
            <If when={journal(task().id)}><Text>Journal recorded</Text></If>
          </Button>}
        </List>
        <If when={selected()}>{(task) => <View class="flex-1 min-h-0 gap-2">
          <If when={journal(task().id)}>{(entry) => <Text>{entry().summary}</Text>}</If>
          <If when={traceError()}>
            <Text accessibilityLiveRegion="polite">{traceError()}</Text>
            <Button onPress={() => void select(task())}><Text>Retry task replay</Text></Button>
          </If>
          <If when={rows() === null && !traceError()}><Text>Loading task replay…</Text></If>
          <If when={rows()?.length === 0}><Text>No recorded activity</Text></If>
          <List each={rows() ?? []} keyExtractor={(row) => row.key} class="flex-1 min-h-0">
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
