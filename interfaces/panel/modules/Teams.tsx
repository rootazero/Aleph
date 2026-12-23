import type { Density } from "../shell/prefs";
import { batch, cleanup, effect, horizontalSizeClass, signal, Text, View } from "nsh";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { PaneFrame, PanelAction, PanelDialog, PanelInput, PanelSelect, PanelStatus, PANEL_PAGE_BODY } from "../ui";
import { RESOURCE_NOT_FOUND, RpcError, type ObservationPosition, type PanelSdk } from "../shell/sdk";
import { TeamBoard } from "./TeamBoard";
import { TeamDetails } from "./TeamDetails";
import { TeamDirectory } from "./TeamDirectory";
import { TeamHistory } from "./TeamHistory";
import { TeamNavigation, teamPageTitle, type TeamPage, type TeamSummary } from "./TeamNavigation";
import { TeamTaskActivity } from "./TeamTaskActivity";
import { TeamTaskCreate } from "./TeamTaskCreate";
import { TeamWorkers } from "./TeamWorkers";
import { newIdempotencyKey } from "./chatIdempotency";
import { createTeamTaskReader, needsGrounding, performTaskAction, TASK_ACTIONS, taskActions, taskStatusLabel, type ReviewGrounding, type TaskAction, type TeamTask } from "./teamTasks";

const BOARD_CHECK_MS = 10_000;
const teamWorkPage = (page: TeamPage) => page === "kanban" || page === "plan" || page === "replay";

type Observation =
  | { status: "snapshot"; cursor: string; tasks: TeamTask[]; truncated: boolean }
  | { status: "unchanged"; cursor: string }
  | { status: "resync_required" | "unavailable" };

type TaskWrite = { task: TeamTask; action: TaskAction; key: string; comment: string; grounding?: ReviewGrounding; phase: "confirm" | "pending" | "failed" };

export function Teams(props: {
  density?: () => Density;
  sdk: PanelSdk;
  chinese: () => boolean;
  scopedTeam?: TeamSummary;
  setSidebarContent?: SetWorkbenchSidebarContent;
  visible?: boolean;
  onTasks?: (tasks: TeamTask[] | null) => void;
  runId?: string;
  taskId?: string;
  taskRequest?: { id: string } | null;
}) {
  const sdk = props.sdk;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const teams = signal<TeamSummary[] | null>(null);
  const selected = signal<TeamSummary | null>(null);
  const scopedName = signal(props.scopedTeam?.name ?? "");
  const selectedName = () => props.scopedTeam ? scopedName() : teams()?.find(({ id }) => id === selected()?.id)?.name ?? selected()?.name ?? "";
  const page = signal<TeamPage>(props.scopedTeam ? "kanban" : "overview");
  const expandedId = signal<string | null>(null);
  const navigationOpen = signal(false);
  const width = signal<number | null>(null);
  const boardWide = () => horizontalSizeClass() !== "compact" && (width() ?? (props.scopedTeam ? 0 : 640)) >= 640;
  const wide = () => !props.scopedTeam && boardWide();
  const creatingTask = signal(false);
  const activeTaskId = signal<string | null>(null);
  const compactTasks = signal<TeamTask[] | null>(null);
  const fullTasks = signal<TeamTask[] | null>(null);
  const taskReader = createTeamTaskReader(sdk);
  const fullMode = signal(false);
  const fullError = signal(false);
  const missingTask = signal(false);
  const tasks = () => fullMode() ? fullTasks() : compactTasks();
  const activeTask = () => tasks()?.find((task) => task.id === activeTaskId()) ?? null;
  const taskWrite = signal<TaskWrite | null>(null);
  const busy = () => taskWrite()?.phase === "pending";
  const truncated = signal(false);
  const directoryError = signal<string | null>(null);
  const directoryLoading = signal(false);
  const boardError = signal<string | null>(null);
  let directoryGeneration = 0;
  let boardGeneration = 0;
  let fullGeneration = 0;
  let createdTeamId: string | undefined;
  let reading = false;
  let pendingRead = false;
  let checking: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  let localPosition: ObservationPosition | null = null;
  const active = () => !disposed && sdk.active();
  const observationPosition = () => props.scopedTeam ? localPosition : sdk.observationPosition();
  const rememberObservation = (position: ObservationPosition | null) => {
    if (props.scopedTeam) localPosition = position;
    else sdk.rememberObservation(position);
  };

  function open(team: TeamSummary | null) {
    const previous = selected();
    if (previous?.id === team?.id) return;
    if (previous) taskReader.invalidate(previous.id);
    boardGeneration += 1;
    fullGeneration += 1;
    clearTimeout(checking);
    batch(() => {
      selected.set(team);
      creatingTask.set(false);
      activeTaskId.set(null);
      taskWrite.set(null);
      compactTasks.set(null);
      fullTasks.set(null);
      fullMode.set(false);
      fullError.set(false);
      truncated.set(false);
      boardError.set(null);
    });
    if (!team || observationPosition()?.target !== team.id) rememberObservation(null);
    if (page() === "kanban") void loadBoard();
  }

  function showPage(next: TeamPage) {
    if (page() !== next) {
      creatingTask.set(false);
      activeTaskId.set(null);
      if (!busy()) taskWrite.set(null);
      clearTimeout(checking);
      batch(() => {
        page.set(next);
        const first = teamWorkPage(next) && !selected() ? teams()?.[0] : undefined;
        if (first) open(first);
        else if (next === "kanban") {
          void loadBoard();
          if (fullMode()) void loadFullBoard();
        }
      });
    }
    navigationOpen.set(false);
  }

  function openBoard(team: TeamSummary) {
    open(team);
    showPage("kanban");
  }

  function renameTeam(id: string, name: string) {
    const rows = teams();
    if (rows) teams.set(rows.map((row) => row.id === id ? { ...row, name } : row));
    else if (selected()?.id === id) scopedName.set(name);
  }

  function unavailable(id = selected()?.id) {
    const message = t("This team is no longer available.", "此团队已不可用。");
    if (id) taskReader.invalidate(id);
    if (id === selected()?.id) {
      open(null);
      if (!props.scopedTeam) showPage("overview");
      boardError.set(message);
    }
    if (expandedId() === id) expandedId.set(null);
    if (!props.scopedTeam) {
      directoryGeneration += 1;
      directoryLoading.set(false);
      teams.set(teams()?.filter((team) => team.id !== id) ?? null);
      directoryError.set(message);
    }
  }

  async function loadTeams(createdId?: string) {
    if (createdId) createdTeamId = createdId;
    const generation = ++directoryGeneration;
    const current = () => active() && generation === directoryGeneration;
    directoryLoading.set(true);
    directoryError.set(null);
    try {
      const reply = await sdk.invoke("teams.list") as { teams?: TeamSummary[] };
      if (!current()) return;
      if (!Array.isArray(reply?.teams)) throw new Error("Unable to read teams.");
      const rows = reply.teams;
      const chosen = selected();
      const remembered = sdk.observationPosition();
      const created = createdTeamId ? rows.find(({ id }) => id === createdTeamId) : undefined;
      createdTeamId = undefined;
      batch(() => {
        teams.set(rows);
        if (chosen && !rows.some(({ id }) => id === chosen.id)) unavailable(chosen.id);
        if (expandedId() && !rows.some(({ id }) => id === expandedId())) expandedId.set(null);
        if (created) {
          open(created);
          expandedId.set(created.id);
          showPage("overview");
        } else if (!chosen) {
          const restored = remembered && rows.find(({ id }) => id === remembered.target);
          if (!restored && remembered) rememberObservation(null);
          if (restored && page() === "overview") openBoard(restored);
          else if (restored) open(restored);
          else if (teamWorkPage(page()) && rows[0]) open(rows[0]);
        }
      });
    } catch {
      if (current()) directoryError.set(t("Unable to read teams.", "无法读取团队。"));
    } finally {
      if (current()) directoryLoading.set(false);
    }
  }

  function reconcileTasks() {
    if (activeTaskId() && !activeTask()) activeTaskId.set(null);
    const attempted = taskWrite();
    if (attempted?.phase === "failed" && !tasks()?.some((task) => task.id === attempted.task.id &&
        taskActions(task).includes(attempted.action))) taskWrite.set(null);
  }

  async function loadBoard() {
    const team = selected();
    if (!team || !active() || (page() !== "kanban" && !props.onTasks)) return;
    clearTimeout(checking);
    if (reading) {
      pendingRead = true;
      return;
    }
    reading = true;
    const generation = boardGeneration;
    const current = () => active() && selected() === team && generation === boardGeneration;
    const position = observationPosition();
    const cursor = position?.target === team.id ? position.cursor : null;
    const read = async (after: string | null) => {
      const reply = await sdk.invoke("teams.list_tasks", {
        team_id: team.id, observation: after ? { cursor: after } : {},
      }) as { observation?: Observation };
      return reply?.observation;
    };
    try {
      let board = await read(cursor);
      if (!current()) return;
      if (cursor && (board?.status === "resync_required" || (board?.status === "unchanged" && compactTasks() === null))) {
        rememberObservation(null);
        compactTasks.set(null);
        board = await read(null);
        if (!current()) return;
      }
      if ((board?.status !== "snapshot" && board?.status !== "unchanged") || typeof board.cursor !== "string" || !board.cursor ||
          (board.status === "snapshot" ? !Array.isArray(board.tasks) : compactTasks() === null)) {
        throw new Error("Task observation is unavailable.");
      }
      rememberObservation({ target: team.id, cursor: board.cursor });
      batch(() => {
        if (board.status === "snapshot") {
          compactTasks.set(board.tasks);
          truncated.set(board.truncated);
          if (!fullMode()) reconcileTasks();
        }
        boardError.set(null);
      });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        unavailable(team.id);
        return;
      }
      rememberObservation(null);
      batch(() => {
        compactTasks.set(null);
        truncated.set(false);
        boardError.set(t("Unable to read task status.", "无法读取任务状态。"));
      });
    } finally {
      reading = false;
      if (pendingRead) {
        pendingRead = false;
        void loadBoard();
      } else if (current() && page() === "kanban" && props.visible !== false) {
        checking = setTimeout(() => void loadBoard(), BOARD_CHECK_MS);
      }
    }
  }

  async function loadFullBoard() {
    const team = selected();
    if (!team || !active() || !fullMode()) return;
    const generation = ++fullGeneration;
    const current = () => active() && selected() === team && fullMode() && generation === fullGeneration;
    fullError.set(false);
    try {
      const rows = await taskReader.read(team.id);
      if (!current()) return;
      fullTasks.set(rows);
      reconcileTasks();
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) unavailable(team.id);
      else fullError.set(true);
    }
  }

  function refreshTasks() {
    const team = selected();
    if (team) taskReader.invalidate(team.id);
    void loadBoard();
    if (fullMode()) void loadFullBoard();
  }

  async function writeTask(request: TaskWrite) {
    const team = selected();
    if (!team || !active() || busy() || !tasks()?.some((task) => task.id === request.task.id &&
        taskActions(task).includes(request.action))) return;
    const attempt: TaskWrite = { ...request, phase: "pending" };
    taskWrite.set(attempt);
    const current = () => active() && selected() === team && taskWrite() === attempt;
    try {
      await performTaskAction(sdk, attempt.task.id, attempt.action, attempt.key, attempt.comment.trim(), attempt.grounding && {
        kind: attempt.grounding.kind, source: attempt.grounding.source.trim(), value: attempt.grounding.value.trim(),
      });
      if (!current()) return;
      taskWrite.set(null);
      boardGeneration += 1;
      rememberObservation(null);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        if (activeTaskId() === attempt.task.id) activeTaskId.set(null);
        taskWrite.set(null);
        boardGeneration += 1;
        rememberObservation(null);
      } else taskWrite.set({ ...attempt, phase: "failed" });
    } finally {
      if (active() && selected() === team) refreshTasks();
    }
  }

  function requestAction(id: string, action: TaskAction) {
    const task = tasks()?.find((row) => row.id === id);
    if (!task || busy() || !taskActions(task).includes(action)) return;
    const previous = taskWrite();
    if (previous?.phase === "failed" && previous.task.id === id && previous.action === action) {
      void writeTask(previous);
      return;
    }
    const request: TaskWrite = { task, action, key: newIdempotencyKey(), comment: "", phase: "confirm",
      ...(action === "approve" && needsGrounding(task) ? { grounding: { kind: "", source: "", value: "" } } : {}),
    };
    if (TASK_ACTIONS[action].confirm) taskWrite.set(request);
    else void writeTask(request);
  }

  const stopTeamEvents = sdk.on("team.", (event) => {
    if (event.topic === "team.changed" && !props.scopedTeam) void loadTeams();
    if (event.topic === "team.changed" && props.scopedTeam && (event.data as { team_id?: string })?.team_id === props.scopedTeam.id) {
      ++boardGeneration;
      ++fullGeneration;
      activeTaskId.set(null);
      taskWrite.set(null);
      compactTasks.set(null);
      fullTasks.set(null);
      rememberObservation(null);
      refreshTasks();
    }
    const team = selected();
    if (team && event.topic.startsWith(`team.${team.id}.task.`)) refreshTasks();
    const expanded = expandedId();
    if (expanded && expanded !== team?.id && event.topic.startsWith(`team.${expanded}.task.`)) taskReader.invalidate(expanded);
  });
  const stopConnectionEvents = sdk.on("connection.", (event) => {
    if (event.topic === "connection.stale" || event.topic === "connection.warning") refreshTasks();
  });
  cleanup(() => {
    disposed = true;
    clearTimeout(checking);
    stopConnectionEvents();
    stopTeamEvents();
  });
  if (props.scopedTeam) open(props.scopedTeam);
  else void loadTeams();
  if (props.scopedTeam) {
    effect(() => { props.onTasks?.(compactTasks()); });
    let handledTask: { id: string } | string | null = null;
    effect(() => {
      const request = props.taskRequest ?? props.taskId ?? props.runId;
      const id = props.taskId ?? props.taskRequest?.id;
      if (!request) { missingTask.set(false); handledTask = null; return; }
      if (request === handledTask || !tasks()) return;
      const match = tasks()?.find(task => (!id || task.id === id) && (!props.runId || task.run_id === props.runId));
      if (!match && fullMode()) {
        activeTaskId.set(null);
        missingTask.set(true);
      } else if (!match && (props.runId || truncated())) {
        activeTaskId.set(null);
        fullMode.set(true);
        void loadFullBoard();
      } else if (match) {
        missingTask.set(false);
        handledTask = request;
        showPage("kanban");
        activeTaskId.set(match.id);
      }
    });
    let wasVisible = props.visible !== false;
    effect(() => {
      const visible = props.visible !== false;
      if (visible && !wasVisible) void loadBoard();
      if (!visible) clearTimeout(checking);
      wasVisible = visible;
    });
  }

  const taskConfirmation = () => taskWrite()?.phase === "confirm" ? taskWrite() : null;
  const taskFailure = () => taskWrite()?.phase === "failed" ? taskWrite() : null;
  const actionLabel = (action: TaskAction) => TASK_ACTIONS[action][props.chinese() ? "zh" : "en"];
  const showDetails = (teamId: string) => { expandedId.set(teamId); showPage("overview"); };

  const sidebar = () => !props.scopedTeam && horizontalSizeClass() !== "compact" && props.setSidebarContent;
  const navigation = (embedded = false) => <TeamNavigation density={props.density} teams={teams()} teamId={selected()?.id} teamName={selectedName()} page={page()}
    chinese={props.chinese} wide={wide()} embedded={embedded} scoped={!!props.scopedTeam} onPage={showPage}
    onTeam={(team) => {
      open(team);
      if (page() === "overview" || page() === "workers") showPage("kanban");
      else navigationOpen.set(false);
    }} />;
  effect(() => {
    const publish = sidebar();
    if (!publish) return;
    publish(() => navigation(true));
    return () => publish(null);
  });

  return <If when={props.visible !== false}><View class={!sidebar() && wide() ? "min-h-0 flex-1 flex-row" : "min-h-0 flex-1"}
    testID="teams-workspace" onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <If when={!sidebar() && (wide() || navigationOpen())}>{navigation()}</If>
    <If when={!sidebar() && !wide() && navigationOpen()}>
      <PanelAction class="m-2 self-start" onPress={() => navigationOpen.set(false)}>
        <Text>{t(`Back to ${teamPageTitle(page(), false)}`, `返回${teamPageTitle(page(), true)}`)}</Text>
      </PanelAction>
    </If>
    <If when={sidebar() || wide() || !navigationOpen()}>
      <PaneFrame role="page" class={PANEL_PAGE_BODY} testID="team-workspace-content">
        <View class="shrink-0 flex-row flex-wrap items-center gap-2">
          <If when={!sidebar() && !wide()}><PanelAction testID="team-pages-button" onPress={() => navigationOpen.set(true)}><Text>{t("Team pages", "团队页面")}</Text></PanelAction></If>
          <Text class="min-w-0 flex-1 truncate text-lg font-semibold text-foreground">
            {teamPageTitle(page(), props.chinese())}
            {selectedName() && (props.scopedTeam || page() !== "overview" && page() !== "workers") ? ` · ${selectedName()}` : ""}
          </Text>
        </View>
        <If when={page() === "overview" && !props.scopedTeam}>
          <TeamDirectory sdk={sdk} teams={teams()} chinese={props.chinese} expandedId={expandedId()} error={directoryError()} loading={directoryLoading()}
            onToggle={(team) => expandedId.set(expandedId() === team.id ? null : team.id)} onOpen={openBoard} onName={renameTeam}
            onUnavailable={unavailable} onRefresh={(id) => { void loadTeams(id); }} readTasks={taskReader.read} />
        </If>
        <If when={page() === "workers"}><TeamWorkers sdk={sdk} chinese={props.chinese} /></If>
        <If when={page() !== "workers" && (page() !== "overview" || !!props.scopedTeam)}>
          <If when={selected()} else={<PanelStatus error={!!(boardError() ?? directoryError())}
            message={boardError() ?? directoryError() ?? (directoryLoading() ? t("Loading teams…", "正在加载团队…")
              : teams()?.length === 0 ? t("There are no teams to open.", "暂无可打开的团队。") : t("Choose a team to continue.", "请选择团队。"))} />}>
            {(team) => <Each of={[team()]} key={(row) => row.id}>{(row) => <View class="min-h-0 flex-1 gap-3">
              <If when={page() === "overview"}>
                <TeamDetails sdk={sdk} teamId={row().id} chinese={props.chinese} onUnavailable={() => unavailable(row().id)}
                  onName={(name) => renameTeam(row().id, name)} onChanged={refreshTasks} />
              </If>
              <If when={page() === "plan" || page() === "replay"}>
                <Each of={[page() as "plan" | "replay"]} key={(mode) => mode}>{(mode) =>
                  <TeamHistory sdk={sdk} teamId={row().id} mode={mode()} chinese={props.chinese} wide={wide}
                    readTasks={() => taskReader.read(row().id)} invalidate={() => taskReader.invalidate(row().id)}
                    onUnavailable={() => unavailable(row().id)} />
                }</Each>
              </If>
              <If when={page() === "kanban"}>
                <If when={creatingTask()} else={<>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <PanelAction onPress={() => showDetails(row().id)}><Text>{t("Team details", "团队详情")}</Text></PanelAction>
                    <PanelAction onPress={refreshTasks}><Text>{t("Refresh tasks", "刷新任务")}</Text></PanelAction>
                    <If when={tasks() !== null && row().status !== "disbanded"}>
                      <PanelAction onPress={() => { creatingTask.set(true); activeTaskId.set(null); }}><Text>{t("New task", "新建任务")}</Text></PanelAction>
                    </If>
                  </View>
                  <If when={busy() ? taskWrite() : null}>{(pending) => <PanelStatus
                    message={t(`Updating task status · ${pending().task.subject}`, `正在更新任务状态 · ${pending().task.subject}`)} />
                  }</If>
                  <If when={taskFailure()}>{(failed) => <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-destructive">{t("Task status change could not be confirmed.", "无法确认任务状态已变更。")}</Text>
                    <PanelAction onPress={() => void writeTask(failed())}><Text>{t("Retry task change", "重试任务变更")}</Text></PanelAction>
                  </View>}</If>
                  <If when={truncated() || fullMode()}><View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-muted-foreground">{fullMode() ? t("Full task list", "完整任务列表") : t("Showing a limited task list.", "当前显示部分任务。")}</Text>
                    <PanelAction onPress={() => { fullMode.set(!fullMode()); if (fullMode()) void loadFullBoard(); else reconcileTasks(); }}>
                      <Text>{fullMode() ? t("Show recent tasks", "显示最近任务") : t("Load all tasks", "加载全部任务")}</Text>
                    </PanelAction>
                  </View></If>
                  <If when={missingTask()}><PanelStatus error message={t("Requested task is no longer available.", "所选任务已不可用。")} /></If>
                  <If when={fullError()}><Text class="text-destructive">{t("Unable to read the full task list.", "无法读取完整任务列表。")}</Text></If>
                  <If when={tasks() === null && !fullError()}><Text class="text-muted-foreground">
                    {boardError() ?? t("Loading tasks…", "正在加载任务…")}
                  </Text></If>
                  <View class={boardWide() ? "min-h-0 flex-1 flex-row gap-2" : "min-h-0 flex-1 gap-2"}>
                    <If when={tasks() !== null && (boardWide() || !activeTask())}>
                      <TeamBoard tasks={tasks() ?? []} chinese={props.chinese} wide={boardWide()} busy={busy()}
                        onOpen={activeTaskId.set} onAction={requestAction} />
                    </If>
                    <If when={activeTask()}>{(task) => <PaneFrame role="detail" detailEdge={boardWide() ? "left" : "none"}
                      label={t("Task details", "任务详情")} class={boardWide() ? "w-72 gap-2 pl-2" : "flex-1 gap-2"}>
                      <View class="flex-row flex-wrap items-center gap-2">
                        <PanelAction onPress={() => activeTaskId.set(null)}><Text>{t("Back to tasks", "返回任务")}</Text></PanelAction>
                        <Text class="text-muted-foreground">{taskStatusLabel(task().status, props.chinese())}</Text>
                      </View>
                      <Text class="text-base font-semibold text-foreground">{task().subject}</Text>
                      <If when={task().run_id}><Text class="text-xs text-muted-foreground">{task().run_id} · {task().step_id}</Text></If>
                      <If when={task().result}>{(result) => <Text class="text-sm text-foreground">{result()}</Text>}</If>
                      <View class="flex-row flex-wrap gap-1">
                        <Each of={taskActions(task())} key={(action) => action}>{(action) => <PanelAction disabled={busy()}
                          onPress={() => requestAction(task().id, action())}><Text>{actionLabel(action())}</Text></PanelAction>}</Each>
                      </View>
                      <Each of={[task().id]} key={(id) => id}>{(id) => <TeamTaskActivity sdk={sdk} chinese={props.chinese} teamId={row().id} taskId={id()} />}</Each>
                    </PaneFrame>}</If>
                  </View>
                </>}>
                  <TeamTaskCreate sdk={sdk} teamId={row().id} chinese={props.chinese} onUnavailable={() => unavailable(row().id)}
                    onClose={() => { creatingTask.set(false); refreshTasks(); }} />
                </If>
              </If>
            </View>}</Each>}
          </If>
        </If>
      </PaneFrame>
    </If>
    <If when={taskConfirmation()}>{(request) => <PanelDialog title={actionLabel(request().action)}
      cancel={{ label: t("Keep task status", "保留任务状态"), run: () => { if (taskWrite()?.phase === "confirm") taskWrite.set(null); } }}
      confirm={{
        label: actionLabel(request().action), testID: "confirm-task-action",
        tone: request().action === "reject" ? "danger" : "primary",
        disabled: !!request().grounding &&
          !(request().grounding?.kind && request().grounding?.source.trim() && request().grounding?.value.trim()),
        run: () => writeTask(request()),
      }}>
      <Text class="text-foreground">{request().task.subject}</Text>
      <If when={request().action === "reject" || request().action === "approve"}>
        <PanelInput accessibilityLabel={t("Review comment", "审核意见")} value={request().comment}
          placeholder={t("Comment (optional)", "意见（可选）")} onChange={({ value }) => taskWrite.set({ ...request(), comment: value })} multiline />
      </If>
      <If when={request().grounding}>{(evidence) => <View class="gap-2">
        <Text>{t("Approval requires a measured result.", "批准前需填写实测结果。")}</Text>
        <PanelSelect label={t("Evidence type", "证据类型")} placeholder={t("Select evidence type", "选择证据类型")}
          value={evidence().kind || null} disabled={false} items={[
            { value: "exit_code", title: t("Exit code", "退出码") },
            { value: "numeric", title: t("Numeric measurement", "数值测量") },
            { value: "line_count", title: t("Line count", "行数") },
          ]} onChange={(kind) => taskWrite.set({ ...request(), grounding: { ...evidence(), kind: kind ?? "" } })} />
        <PanelInput accessibilityLabel={t("Evidence source", "证据来源")} placeholder={t("Command or data source", "命令或数据来源")}
          value={evidence().source} onChange={({ value }) => taskWrite.set({ ...request(), grounding: { ...evidence(), source: value } })} />
        <PanelInput accessibilityLabel={t("Measured result", "实测结果")} placeholder={t("Measured result", "实测结果")}
          value={evidence().value} onChange={({ value }) => taskWrite.set({ ...request(), grounding: { ...evidence(), value } })} />
      </View>}</If>
    </PanelDialog>}</If>
  </View></If>;
}
