import { batch, cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import { RESOURCE_NOT_FOUND, RpcError, type ObservationPosition, type PanelSdk } from "../shell/sdk";
import { TeamDetails } from "./TeamDetails";
import { TeamHistory } from "./TeamHistory";
import { TeamTaskActivity } from "./TeamTaskActivity";
import { TeamTaskCreate } from "./TeamTaskCreate";
import { TeamWorkers } from "./TeamWorkers";
import { newIdempotencyKey } from "./chatIdempotency";

const BOARD_CHECK_MS = 10_000;

type Team = { id: string; name: string };
type Task = { id: string; subject: string; status: string };
const PAUSABLE_TASK_STATUSES = new Set(["pending", "blocked", "unsatisfiable"]);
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
  const activeTask = () => tasks()?.find((task) => task.id === activeTaskId()) ?? null;
  const taskMutation = signal<{ taskId: string; method: string; key: string } | null>(null);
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
      tasks.set(null);
      truncated.set(false);
      error.set(null);
    });
    if (!team || observationPosition()?.target !== team.id) rememberObservation(null);
    clearTimeout(checking);
    if (team) void loadBoard();
  }

  function selectTask(taskId: string | null) {
    batch(() => {
      activeTaskId.set(taskId);
      taskMutation.set(null);
      changingTask.set(false);
      taskError.set(null);
    });
  }

  async function changeTaskStatus() {
    const task = activeTask();
    if (!task || !active() || changingTask()) return;
    const method = task.status === "paused" ? "teams.task.resume" :
      PAUSABLE_TASK_STATUSES.has(task.status) ? "teams.task.pause" : null;
    const attempted = taskMutation();
    if (!method || (attempted && attempted.method !== method)) return;
    const request = attempted ?? { taskId: task.id, method, key: newIdempotencyKey() };
    taskMutation.set(request);
    changingTask.set(true);
    taskError.set(null);
    const team = selected();
    const current = () => active() && taskMutation() === request && activeTaskId() === request.taskId;
    try {
      const reply = await sdk.invoke(request.method, {
        task_id: request.taskId, idempotency_key: request.key,
      }) as { status?: unknown };
      if (!current()) return;
      const valid = request.method === "teams.task.pause" ? reply?.status === "paused" :
        reply?.status === "pending" || reply?.status === "waiting_review";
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
        taskError.set("Task status change could not be confirmed.");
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
          const task = activeTask();
          if (!attempted) changingTask.set(false);
          if (attempted && task && !changingTask() &&
              (attempted.method === "teams.task.pause" ? !PAUSABLE_TASK_STATUSES.has(task.status) : task.status !== "paused")) {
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
            <Button class="self-start" onPress={() => void loadTeams()}><Text>Refresh teams</Text></Button>
            <List each={teams() ?? []} keyExtractor={(team) => team.id} class="flex-1"
              empty={<Text class="text-muted-foreground">{error() ?? (teams() ? "No teams" : "Loading teams…")}</Text>}>
              {(team) => <Button onPress={() => open(team())} accessibilityLabel={`Open team ${team().name}`}>
                <Text class="text-foreground">{team().name}</Text>
              </Button>}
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
                    <Button onPress={() => { open(null); void loadTeams(); }}><Text>All teams</Text></Button>
                  </If>
                <Text class="flex-1 text-foreground">{selectedName()}</Text>
                <Button onPress={() => {
                  selectTask(null);
                  history.set(null);
                  showingDetails.set(!showingDetails());
                }}>
                  <Text>{showingDetails() ? "Show tasks" : "Team details"}</Text>
                </Button>
                <Each of={["plan", "replay"] as const}>{(mode) => <Button selected={history() === mode()}
                  accessibilityState={{ selected: history() === mode() }}
                  onPress={() => { showingDetails.set(false); selectTask(null); history.set(history() === mode() ? null : mode()); }}>
                  <Text>{mode() === "plan" ? "Plan DAG" : "Replay"}</Text>
                </Button>}</Each>
                <If when={!showingDetails() && !history() && !activeTask()}>
                  <Button onPress={() => void loadBoard()}><Text>Refresh tasks</Text></Button>
                  <If when={tasks() !== null}>
                    <Button onPress={() => creatingTask.set(true)}><Text>New task</Text></Button>
                  </If>
                </If>
              </View>
              <If when={history()} else={<If when={showingDetails()} else={
                <If when={activeTask()} else={<View class="flex-1 gap-2">
                  <If when={truncated()}><Text class="text-muted-foreground">Showing a limited task list.</Text></If>
                  <List each={tasks() ?? []} keyExtractor={(task) => task.id} class="flex-1"
                    empty={<Text class="text-muted-foreground">{tasks() ? "No tasks" : error() ?? "Loading tasks…"}</Text>}>
                    {(task) => <Button class="justify-between gap-3" onPress={() => selectTask(task().id)}
                      accessibilityLabel={`Open task ${task().subject}`}>
                      <Text class="flex-1 text-foreground">{task().subject}</Text>
                      <Text class="text-muted-foreground">{task().status.replaceAll("_", " ")}</Text>
                    </Button>}
                  </List>
                </View>}>
                  {(task) => <View class="flex-1 gap-2">
                    <View class="flex-row flex-wrap items-center gap-2">
                      <Button onPress={() => selectTask(null)}><Text>Back to tasks</Text></Button>
                      <Text class="flex-1 text-foreground">{task().subject}</Text>
                      <Text class="text-muted-foreground">{task().status.replaceAll("_", " ")}</Text>
                      <If when={task().status === "paused" || PAUSABLE_TASK_STATUSES.has(task().status)}>
                        <Button disabled={changingTask()} onPress={() => void changeTaskStatus()}>
                          <Text>{task().status === "paused" ? "Resume task" : "Pause task"}</Text>
                        </Button>
                      </If>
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
            <TeamTaskCreate sdk={sdk} teamId={team().id} onUnavailable={unavailable}
              onClose={() => { creatingTask.set(false); void loadBoard(); }} />
          </If>
        </View>}
      </If>
    </View>
  );
}
