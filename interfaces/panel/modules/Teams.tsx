import { batch, cleanup, computed, horizontalSizeClass, List, Scroll, signal, Text, View, type GestureResponderEvent, type ViewRef } from "nsh";
import { Dialog } from "nsh/base";
import { NavigationRow, PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelInput, PanelTabs } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
import { RESOURCE_NOT_FOUND, RpcError, type ObservationPosition, type PanelSdk } from "../shell/sdk";
import { TeamDetails } from "./TeamDetails";
import { TeamHistory } from "./TeamHistory";
import { TeamTaskActivity } from "./TeamTaskActivity";
import { TeamTaskCreate } from "./TeamTaskCreate";
import { TeamWorkers } from "./TeamWorkers";
import { newIdempotencyKey } from "./chatIdempotency";

const BOARD_CHECK_MS = 10_000;

type Team = { id: string; name: string };
type Task = { id: string; subject: string; status: string; owner?: string | null };

const TASK_ACTIONS = {
  start: { method: "teams.update_task", status: "in_progress", label: "Start task", zh: "开始任务" },
  complete: { method: "teams.update_task", status: "completed", label: "Complete task", zh: "完成任务" },
  fail: { method: "teams.update_task", status: "failed", label: "Fail task", zh: "标记失败" },
  cancel: { method: "teams.update_task", status: "cancelled", label: "Cancel task", zh: "取消任务" },
  pause: { method: "teams.task.pause", status: "paused", label: "Pause task", zh: "暂停任务" },
  resume: { method: "teams.task.resume", status: "pending", label: "Resume task", zh: "恢复任务" },
  skip: { method: "teams.task.skip", status: "skipped", label: "Skip task", zh: "跳过任务" },
  retry: { method: "teams.task.retry", status: "pending", label: "Retry task", zh: "重试任务" },
  approve: { method: "teams.workflow.approve_step", status: "completed", label: "Approve task", zh: "批准任务" },
  reject: { method: "teams.workflow.reject_step", status: "failed", label: "Reject task", zh: "驳回任务" },
} as const;

type TaskAction = keyof typeof TASK_ACTIONS;
const CONFIRM_DROP = new Set<TaskAction>(["complete", "fail", "cancel", "skip", "reject"]);

const ACTIONS_BY_STATUS: Readonly<Record<string, readonly TaskAction[]>> = {
  pending: ["start", "pause", "skip", "cancel"],
  blocked: ["pause", "skip", "cancel"],
  unsatisfiable: ["pause", "skip", "cancel"],
  in_progress: ["complete", "fail", "cancel"],
  waiting_review: ["approve", "reject", "skip", "cancel"],
  paused: ["resume", "cancel"],
  failed: ["retry"],
};

function taskActions(status: string): readonly TaskAction[] {
  return Object.hasOwn(ACTIONS_BY_STATUS, status) ? ACTIONS_BY_STATUS[status] : [];
}

const BOARD_COLUMNS = [
  "pending", "blocked", "in_progress", "waiting_review", "paused", "completed", "skipped", "failed", "cancelled",
];

const STATUS_LABELS: Readonly<Record<string, string>> = {
  pending: "待处理", blocked: "受阻", unsatisfiable: "依赖无法满足", in_progress: "进行中",
  waiting_review: "待审核", paused: "已暂停", completed: "已完成", failed: "失败",
  skipped: "已跳过", cancelled: "已取消",
};
type Observation =
  | { status: "snapshot"; cursor: string; tasks: Task[]; truncated: boolean }
  | { status: "unchanged"; cursor: string }
  | { status: "resync_required" | "unavailable" };

export function Teams(props: { sdk: PanelSdk; chinese: () => boolean; scopedTeam?: Team }) {
  const sdk = props.sdk;
  const teams = signal<Team[] | null>(null);
  const selected = signal<Team | null>(null);
  const selectedName = signal("");
  const showingDetails = signal(false);
  const history = signal<"plan" | "replay" | null>(null);
  const creatingTask = signal(false);
  const directoryPage = signal<"overview" | "workers">("overview");
  const activeTaskId = signal<string | null>(null);
  const tasks = signal<Task[] | null>(null);
  const search = signal("");
  const statusFilter = signal<string | null>(null);
  const tr = (en: string, zh: string) => props.chinese() ? zh : en;
  const statusLabel = (status: string) => tr(status.replaceAll("_", " "),
    Object.hasOwn(STATUS_LABELS, status) ? STATUS_LABELS[status] : status);
  const visibleTasks = computed(() => {
    const query = search().trim().toLowerCase();
    const status = statusFilter();
    return (tasks() ?? []).filter((task) => (!status || task.status === status)
      && (!query || task.subject.toLowerCase().includes(query) || task.owner?.toLowerCase().includes(query)));
  });
  const taskColumns = computed(() => {
    const columns = new Map<string, Task[]>(BOARD_COLUMNS.map((status) => [status, []]));
    for (const task of visibleTasks()) {
      const status = task.status === "unsatisfiable" ? "blocked" : task.status;
      const column = columns.get(status);
      if (column) column.push(task);
      else columns.set(status, [task]);
    }
    return [...columns];
  });
  const emptyTasks = () => tasks()?.length
    ? tr("No matching tasks", "没有匹配的任务")
    : tasks() ? tr("No tasks", "暂无任务") : error() ?? tr("Loading tasks…", "正在加载任务…");

  const columnRefs = new Map<string, ViewRef>();
  const dragging = signal<string | null>(null);
  const dropConfirmation = signal<{ task: Task; action: TaskAction; dragged: boolean } | null>(null);
  const rejectionReason = signal("");
  function confirmTaskChange(task: Task, action: TaskAction, dragged: boolean) {
    rejectionReason.set(retriedRejection(task.id)?.comment ?? "");
    dropConfirmation.set({ task, action, dragged });
  }
  let boardRef: ViewRef;
  let drag: { task: Task; team: Team | null; x: number; y: number } | null = null;

  function clearDrag() {
    drag = null;
    dragging.set(null);
  }

  async function releaseTask(event: GestureResponderEvent) {
    const started = drag;
    const board = boardRef;
    const { pageX: x, pageY: y } = event;
    dragging.set(null);
    if (!started || !board || Math.hypot(x - started.x, y - started.y) < 8) {
      clearDrag();
      return;
    }
    const contains = (rect: Awaited<ReturnType<ViewRef["measure"]>>) => rect &&
      x >= rect.pagePosition.x && x < rect.pagePosition.x + rect.bounds.size.width &&
      y >= rect.pagePosition.y && y < rect.pagePosition.y + rect.bounds.size.height;
    const current = () => drag === started && boardRef === board && sdk.active() &&
      horizontalSizeClass() !== "compact" && selected() === started.team && !activeTaskId() && !changingTask();
    try {
      if (!contains(await board.measure()) || !current()) return;
      const columns = taskColumns();
      const matches = await Promise.all(taskActions(started.task.status).map(async (action) => {
        const status = TASK_ACTIONS[action].status;
        if (!columns.some(([columnStatus]) => columnStatus === status)) return;
        const column = columnRefs.get(status);
        return column && contains(await column.measure()) && columnRefs.get(status) === column ? action : undefined;
      }));
      if (!current() || taskColumns() !== columns) return;
      const task = tasks()?.find((row) => row.id === started.task.id);
      const action = matches.find((match) => match !== undefined);
      if (!action || task?.status !== started.task.status) return;
      if (CONFIRM_DROP.has(action)) confirmTaskChange(task, action, true);
      else void changeTaskStatus(task, action);
    } catch {
      // A column can unmount while the host measures its bounds.
    } finally {
      if (drag === started) clearDrag();
    }
  }

  function taskRow(task: () => Task, wide = false) {
    const row = <NavigationRow label={`Open task ${task().subject}`} onPress={() => selectTask(task().id)}>
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-sm text-foreground">{task().subject}</Text>
        <Text class="text-sm text-muted-foreground">{statusLabel(task().status)}</Text>
      </View>
    </NavigationRow>;
    if (!wide) return row;
    return <View class={`flex-row items-center rounded-(--radius) ${dragging() === task().id ? "bg-muted" : ""}`}>
      <View class="min-w-0 flex-1">{row}</View>
      <If when={taskActions(task().status).length > 0}>
        <View accessible accessibilityLabel={tr(`Drag task ${task().subject}`, `拖动任务 ${task().subject}`)}
          class="shrink-0 rounded px-2 py-2 hover:bg-muted"
          onStartShouldSetResponder={() => !changingTask() && !dropConfirmation()}
          onResponderGrant={(event) => {
            drag = { task: task(), team: selected(), x: event.pageX, y: event.pageY };
            dragging.set(task().id);
            return true;
          }}
          onResponderRelease={(event) => { void releaseTask(event); }}
          onResponderTerminate={clearDrag}>
          <Text class="text-sm text-muted-foreground">⠿</Text>
        </View>
      </If>
    </View>;
  }
  const activeTask = () => tasks()?.find((task) => task.id === activeTaskId()) ?? null;
  const taskMutation = signal<{ taskId: string; action: TaskAction; key: string; comment?: string } | null>(null);
  function retriedRejection(taskId: string) {
    const attempt = taskMutation();
    return attempt?.taskId === taskId && attempt.action === "reject" ? attempt : null;
  }
  const changingTask = signal(false);
  const taskError = signal<string | null>(null);
  const truncated = signal(false);
  const error = signal<string | null>(null);
  let directoryGeneration = 0;
  let boardGeneration = 0;
  let reading = false;
  let pending = false;
  let checking: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  let localPosition: ObservationPosition | null = null;
  const active = () => !disposed && sdk.active();
  const observationPosition = () => props.scopedTeam ? localPosition : sdk.observationPosition();
  const rememberObservation = (position: ObservationPosition | null) => {
    if (props.scopedTeam) localPosition = position;
    else sdk.rememberObservation(position);
  };

  function open(team: Team | null) {
    if (selected()?.id === team?.id) return;
    batch(() => {
      selected.set(team);
      selectedName.set(team?.name ?? "");
      showingDetails.set(false);
      history.set(null);
      creatingTask.set(false);
      selectTask(null);
      search.set("");
      statusFilter.set(null);
      tasks.set(null);
      truncated.set(false);
      error.set(null);
    });
    if (!team || observationPosition()?.target !== team.id) rememberObservation(null);
    clearTimeout(checking);
    if (team) void loadBoard();
  }

  function selectTask(taskId: string | null) {
    clearDrag();
    dropConfirmation.set(null);
    batch(() => {
      activeTaskId.set(taskId);
      taskMutation.set(null);
      changingTask.set(false);
      taskError.set(null);
    });
  }

  async function changeTaskStatus(task: Task, action: TaskAction, comment?: string) {
    const currentTask = tasks()?.find((row) => row.id === task.id);
    if (currentTask?.status !== task.status || !active() || changingTask() || !taskActions(task.status).includes(action)) return;
    const attempted = taskMutation();
    const request = attempted?.taskId === task.id && attempted.action === action
      ? attempted : { taskId: task.id, action, key: newIdempotencyKey(), comment };
    taskMutation.set(request);
    changingTask.set(true);
    taskError.set(null);
    const team = selected();
    const current = () => active() && selected() === team && taskMutation() === request;
    try {
      const { method, status } = TASK_ACTIONS[action];
      const params = {
        task_id: request.taskId, idempotency_key: request.key,
        ...(request.comment ? { comment: request.comment } : {}),
      };
      const reply = await sdk.invoke(method, method === "teams.update_task" ? { ...params, status } : params) as {
        status?: unknown;
        task?: { id?: unknown; status?: unknown };
      };
      if (!current()) return;
      const valid = method === "teams.update_task"
        ? reply?.task?.id === request.taskId && reply.task.status === status
        : reply?.status === status || (action === "resume" && reply?.status === "waiting_review");
      if (!valid) throw new Error("Invalid task status response.");
      taskMutation.set(null);
      boardGeneration += 1;
      rememberObservation(null);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        boardGeneration += 1;
        rememberObservation(null);
        batch(() => {
          selectTask(null);
          tasks.set(null);
        });
      } else {
        changingTask.set(false);
        taskError.set(tr("Task status change could not be confirmed.", "无法确认任务状态是否已更改。"));
      }
    } finally {
      if (active() && selected() === team) void loadBoard();
    }
  }

  function unavailable() {
    directoryGeneration += 1;
    batch(() => {
      open(null);
      teams.set(null);
      error.set("This team is no longer available.");
    });
  }

  async function loadTeams() {
    const generation = ++directoryGeneration;
    const current = () => active() && generation === directoryGeneration;
    try {
      const reply = await sdk.invoke("teams.list") as { teams?: Team[] };
      if (!current()) return;
      if (!Array.isArray(reply?.teams)) throw new Error("Unable to read teams.");
      teams.set(reply.teams);
      error.set(null);
      const remembered = sdk.observationPosition();
      if (remembered) {
        const team = reply.teams.find((item) => item.id === remembered.target);
        if (team) open(team);
        else sdk.rememberObservation(null);
      }
    } catch {
      if (!current()) return;
      teams.set(null);
      error.set("Unable to read teams.");
    }
  }

  async function loadBoard() {
    const team = selected();
    if (!team || !active()) return;
    clearTimeout(checking);
    if (reading) {
      pending = true;
      return;
    }
    reading = true;
    const generation = boardGeneration;
    const current = () => active() && selected() === team && generation === boardGeneration;
    const position = observationPosition();
    const cursor = position?.target === team.id ? position.cursor : null;
    const read = async (after: string | null) => {
      const reply = await sdk.invoke("teams.list_tasks", {
        team_id: team.id,
        observation: after ? { cursor: after } : {},
      }) as { observation?: Observation };
      return reply?.observation;
    };
    try {
      let board = await read(cursor);
      if (!current()) return;
      if (cursor && (board?.status === "resync_required" || (board?.status === "unchanged" && tasks() === null))) {
        rememberObservation(null);
        tasks.set(null);
        board = await read(null);
        if (!current()) return;
      }
      if (board?.status !== "snapshot" && board?.status !== "unchanged") {
        throw new Error("Task observation is unavailable.");
      }
      if (typeof board.cursor !== "string" || !board.cursor ||
          (board.status === "snapshot" ? !Array.isArray(board.tasks) : tasks() === null)) {
        throw new Error("Unable to read task status.");
      }
      rememberObservation({ target: team.id, cursor: board.cursor });
      batch(() => {
        if (board.status === "snapshot") {
          tasks.set(board.tasks);
          truncated.set(board.truncated);
          if (activeTaskId() && !activeTask()) selectTask(null);
          const attempted = taskMutation();
          const task = attempted && board.tasks.find((row) => row.id === attempted.taskId);
          if (!attempted || !task) changingTask.set(false);
          if (attempted && task && !changingTask() && !taskActions(task.status).includes(attempted.action)) {
            taskMutation.set(null);
            taskError.set(null);
          }
        }
        error.set(null);
      });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        unavailable();
        return;
      }
      sdk.rememberObservation(null);
      batch(() => {
        tasks.set(null);
        truncated.set(false);
        error.set("Unable to read task status.");
      });
    } finally {
      reading = false;
      if (pending) {
        pending = false;
        if (active()) void loadBoard();
      } else if (current()) {
        checking = setTimeout(() => void loadBoard(), BOARD_CHECK_MS);
      }
    }
  }

  const stopTeamEvents = sdk.on("team.", (event) => {
    const team = selected();
    if (team && event.topic.startsWith(`team.${team.id}.task.`)) void loadBoard();
  });
  const stopConnectionEvents = sdk.on("connection.", (event) => {
    if (event.topic === "connection.stale" || event.topic === "connection.warning") void loadBoard();
  });
  cleanup(() => {
    disposed = true;
    clearTimeout(checking);
    stopConnectionEvents();
    stopTeamEvents();
  });
  if (props.scopedTeam) open(props.scopedTeam);
  else void loadTeams();

  return (
    <View class={PANEL_PAGE_BODY}>
      <If when={selected()} else={
        <>
          <PanelTabs label={props.chinese() ? "团队页面" : "Team pages"} selected={directoryPage()} select={directoryPage.set} items={[
            { key: "overview", label: props.chinese() ? "概览" : "Overview" },
            { key: "workers", label: props.chinese() ? "ACP 执行器" : "ACP Workers" },
          ]} />
          <If when={directoryPage() === "workers"} else={
          <View class="flex-1 gap-2">
            <PanelAction class="self-start" onPress={() => void loadTeams()}><Text>Refresh teams</Text></PanelAction>
            <List each={teams() ?? []} keyExtractor={(team) => team.id} class="flex-1"
              empty={<Text class="text-muted-foreground">{error() ?? (teams() ? "No teams" : "Loading teams…")}</Text>}>
              {(team) => <PanelAction onPress={() => open(team())} accessibilityLabel={`Open team ${team().name}`}>
                <Text class="text-foreground">{team().name}</Text>
              </PanelAction>}
            </List>
          </View>
        }>
            <TeamWorkers sdk={sdk} />
          </If>
        </>
      }>
        {(team) => <View class="flex-1 gap-3">
          <If when={creatingTask()} else={
            <View class="flex-1 gap-3">
              <View class="flex-row flex-wrap items-center gap-2">
                  <If when={!props.scopedTeam}>
                    <PanelAction onPress={() => { open(null); void loadTeams(); }}><Text>All teams</Text></PanelAction>
                  </If>
                <Text class="flex-1 text-foreground">{selectedName()}</Text>
                <PanelAction onPress={() => {
                  selectTask(null);
                  history.set(null);
                  showingDetails.set(!showingDetails());
                }}>
                  <Text>{showingDetails() ? "Show tasks" : "Team details"}</Text>
                </PanelAction>
                <Each of={["plan", "replay"] as const}>{(mode) => <PanelAction selected={history() === mode()}
                  accessibilityState={{ selected: history() === mode() }}
                  onPress={() => { showingDetails.set(false); selectTask(null); history.set(history() === mode() ? null : mode()); }}>
                  <Text>{mode() === "plan" ? "Plan DAG" : "Replay"}</Text>
                </PanelAction>}</Each>
                <If when={!showingDetails() && !history() && !activeTask()}>
                  <PanelAction onPress={() => void loadBoard()}><Text>Refresh tasks</Text></PanelAction>
                  <If when={tasks() !== null}>
                    <PanelAction onPress={() => creatingTask.set(true)}><Text>New task</Text></PanelAction>
                  </If>
                </If>
              </View>
              <If when={dropConfirmation()}>{(drop) => {
                const cancel = () => dropConfirmation.set(null);
                return <Dialog open role="alertdialog"
                  accessibilityLabel={drop().dragged ? tr("Review task move", "检查任务移动") : tr("Reject task", "驳回任务")}
                  onOpenChange={({ open }) => { if (!open) cancel(); }}>
                  <View class={`${PANEL_CARD} max-w-sm gap-3 p-4`}>
                    <Text class="font-medium text-foreground">{tr(TASK_ACTIONS[drop().action].label, TASK_ACTIONS[drop().action].zh)}</Text>
                    <Text>{drop().task.subject}</Text>
                    <If when={drop().action === "reject"}>
                      <PanelInput accessibilityLabel={tr("Rejection reason", "驳回理由")}
                        placeholder={tr("Reason (optional)", "理由（可选）")} value={rejectionReason()}
                        readonly={retriedRejection(drop().task.id) !== null} multiline
                        onChange={({ value }) => rejectionReason.set(value)} />
                    </If>
                    <View class="flex-row justify-end gap-2">
                      <PanelAction tone="quiet" onPress={cancel}><Text>{drop().dragged ? tr("Cancel task move", "取消移动任务") : tr("Cancel", "取消")}</Text></PanelAction>
                      <PanelAction tone={drop().action === "reject" ? "danger" : "primary"} onPress={() => {
                        const { task, action } = drop();
                        const reason = action === "reject" ? rejectionReason().trim() : undefined;
                        cancel();
                        void changeTaskStatus(task, action, reason);
                      }}><Text class={drop().action === "reject" ? "text-destructive" : undefined}>{drop().dragged ? tr("Confirm task move", "确认移动任务") : tr("Confirm rejection", "确认驳回")}</Text></PanelAction>
                    </View>
                  </View>
                </Dialog>;
              }}</If>
              <If when={history()} else={<If when={showingDetails()} else={
                <If when={activeTask()} else={<View class="flex-1 gap-2">
                  <If when={tasks() !== null}>
                    <View class="flex-row flex-wrap items-center gap-2">
                      <PanelInput class="min-w-40 flex-1" value={search()}
                        accessibilityLabel={tr("Search tasks", "搜索任务")}
                        placeholder={tr("Search by title or owner", "按标题或负责人搜索")}
                        onChange={({ value }) => search.set(value)} />
                      <SettingsSelect label={tr("Task status filter", "任务状态筛选")}
                        value={statusFilter() ?? "all"} disabled={false}
                        items={[{ value: "all", title: tr("All statuses", "所有状态") },
                          ...Object.keys(STATUS_LABELS).map((status) => ({ value: status, title: statusLabel(status) }))]}
                        onChange={(value) => statusFilter.set(value === "all" ? null : value)} />
                    </View>
                  </If>
                  <If when={truncated()}><Text class="text-muted-foreground">{tr("Showing a limited task list.", "仅显示部分任务。")}</Text></If>
                  <If when={taskError()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
                  <If when={horizontalSizeClass() !== "compact" && visibleTasks().length > 0} else={
                    <List each={visibleTasks()} keyExtractor={(task) => task.id} class="flex-1"
                      empty={<Text class="text-muted-foreground">{emptyTasks()}</Text>}>
                      {(task) => taskRow(task)}
                    </List>
                  }>
                    <Scroll ref={(ref) => { boardRef = ref; }} horizontal scrollbar class="flex-1">
                      <View class="h-full flex-row gap-2 pb-2">
                        <Each of={taskColumns()} key={([status]) => status}>
                          {(column) => <View testID={`task-column-${column()[0]}`}
                            ref={(ref) => { columnRefs.set(column()[0], ref); }} class={`${PANEL_CARD} w-48 gap-2 p-2`}>
                            <Text class="font-semibold text-foreground">{`${statusLabel(column()[0])} · ${column()[1].length}`}</Text>
                            <If when={column()[1].length > 0}>
                              <List each={column()[1]} keyExtractor={(task) => task.id} class="flex-1">
                                {(task) => taskRow(task, true)}
                              </List>
                            </If>
                          </View>}
                        </Each>
                      </View>
                    </Scroll>
                  </If>
                </View>}>
                  {(task) => <View class="flex-1 gap-2">
                    <View class="shrink-0 flex-row items-center gap-2">
                      <PanelAction onPress={() => selectTask(null)}><Text>Back to tasks</Text></PanelAction>
                      <Text class="min-w-0 flex-1 truncate text-foreground">{task().subject}</Text>
                      <Text class="text-muted-foreground">{statusLabel(task().status)}</Text>
                    </View>
                    <View class="shrink-0 flex-row flex-wrap items-center gap-2">
                      <Each of={taskActions(task().status)} key={(action) => action}>{(action) =>
                        <PanelAction disabled={changingTask()} onPress={() => {
                          if (action() === "reject") confirmTaskChange(task(), action(), false);
                          else void changeTaskStatus(task(), action());
                        }}>
                          <Text>{tr(TASK_ACTIONS[action()].label, TASK_ACTIONS[action()].zh)}</Text>
                        </PanelAction>
                      }</Each>
                    </View>
                    <If when={taskError()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
                    <TeamTaskActivity sdk={sdk} teamId={team().id} taskId={task().id} />
                  </View>}
                </If>
              }>
                <TeamDetails sdk={sdk} teamId={team().id} onUnavailable={unavailable} onName={(name) => {
                  const teamId = team().id;
                  if (selected()?.id !== teamId) return;
                  selectedName.set(name);
                  teams.set(teams()?.map((row) => row.id === teamId ? { ...row, name } : row) ?? null);
                }} />
              </If>}>
                {(mode) => <Each of={[mode()]} key={(value) => value}>{(value) =>
                  <TeamHistory sdk={sdk} teamId={team().id} mode={value()} onUnavailable={unavailable} />
                }</Each>}
              </If>
            </View>
          }>
            <TeamTaskCreate sdk={sdk} teamId={team().id} chinese={props.chinese} onUnavailable={unavailable}
              onClose={() => { creatingTask.set(false); void loadBoard(); }} />
          </If>
        </View>}
      </If>
    </View>
  );
}
