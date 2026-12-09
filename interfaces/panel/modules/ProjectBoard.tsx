import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { NavigationRow, PanelAction, PanelEmpty, PanelRow, PanelSection, PanelStatus } from "../ui";

type Goal = { session_id: string; objective: string; status: string };
type Loop = { session_id: string; prompt: string; status: string };
type Team = { id: string; name: string };
type Task = { id: string; subject: string; status: string };
type Board = { goals: Goal[]; loops: Loop[]; teams: Team[] };
type TeamBoard = { status: "snapshot"; tasks: Task[]; truncated: boolean };

export function ProjectBoard(props: { sdk: PanelSdk; projectId: string; chinese: () => boolean; onUnavailable: () => void }) {
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const board = signal<Board | null>(null);
  const team = signal<Team | null>(null);
  const tasks = signal<TeamBoard | null>(null);
  const loading = signal(false);
  const loadingTeam = signal(false);
  const error = signal(false);
  const taskError = signal(false);
  const scope = { scope_id: PanelModel.projectScopeId(props.projectId) };
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  function closeTeam() {
    team.set(null);
    tasks.set(null);
    taskError.set(false);
    loadingTeam.set(false);
  }

  async function load() {
    if (loading()) return;
    closeTeam();
    board.set(null);
    error.set(false);
    loading.set(true);
    try {
      const [goals, loops, teams] = await Promise.all([
        props.sdk.invoke("goal.list", scope) as Promise<{ goals: Goal[] }>,
        props.sdk.invoke("loop.list", scope) as Promise<{ loops: Loop[] }>,
        props.sdk.invoke("teams.list", scope) as Promise<{ teams: Team[] }>,
      ]);
      if (!Array.isArray(goals?.goals) || !Array.isArray(loops?.loops) || !Array.isArray(teams?.teams)) {
        throw new Error("Invalid project board response.");
      }
      if (active()) board.set({ goals: goals.goals, loops: loops.loops, teams: teams.teams });
    } catch (cause) {
      if (!active()) return;
      if (cause instanceof RpcError && cause.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else error.set(true);
    } finally {
      if (active()) loading.set(false);
    }
  }

  async function openTeam(selected: Team) {
    const selection = { ...selected };
    team.set(selection);
    tasks.set(null);
    taskError.set(false);
    loadingTeam.set(true);
    const current = () => active() && team() === selection;
    try {
      const reply = await props.sdk.invoke("teams.list_tasks", {
        team_id: selected.id, observation: {},
      }) as { observation?: TeamBoard };
      if (reply.observation?.status !== "snapshot" || !Array.isArray(reply.observation.tasks)) {
        throw new Error("Project team tasks unavailable.");
      }
      if (current()) tasks.set(reply.observation);
    } catch {
      if (current()) taskError.set(true);
    } finally {
      if (current()) loadingTeam.set(false);
    }
  }

  void load();
  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3 p-2">
      <PanelRow>
        <Text class="text-sm font-semibold text-foreground">{copy("项目看板", "Project board")}</Text>
        <PanelAction tone="quiet" disabled={loading()} onPress={() => void load()} label={copy("刷新项目看板", "Refresh project board")} />
      </PanelRow>
      <If when={loading()}><PanelStatus message={copy("正在加载项目看板…", "Loading project board…")} /></If>
      <If when={error()}><PanelStatus error message={copy("无法加载项目看板。", "Could not load the project board.")} /></If>
      <If when={board()}>{(data) => <View class="gap-3">
        <View class="gap-2">
          <Text class="text-sm font-semibold text-foreground">{copy("目标", "Goals")}</Text>
          <If when={data().goals.length === 0}><PanelEmpty text={copy("没有项目目标。", "No project goals.")} /></If>
          <Each of={data().goals} key={(goal) => goal.session_id}>{(row) => <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm text-foreground">{row().objective}</Text>
            <Text class="text-xs text-muted-foreground">{row().status}</Text>
          </View>}</Each>
        </View>
        <View class="gap-2">
          <Text class="text-sm font-semibold text-foreground">{copy("循环任务", "Loops")}</Text>
          <If when={data().loops.length === 0}><PanelEmpty text={copy("没有项目循环任务。", "No project loops.")} /></If>
          <Each of={data().loops} key={(loop) => loop.session_id}>{(row) => <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm text-foreground">{row().prompt}</Text>
            <Text class="text-xs text-muted-foreground">{row().status}</Text>
          </View>}</Each>
        </View>
        <View class="gap-2">
          <Text class="text-sm font-semibold text-foreground">{copy("团队", "Teams")}</Text>
          <If when={data().teams.length === 0}><PanelEmpty text={copy("没有项目团队。", "No project teams.")} /></If>
          <Each of={data().teams} key={(row) => row.id}>{(row) => <NavigationRow
            label={copy(`打开项目团队 ${row().name}`, `Open project team ${row().name}`)}
            selected={team()?.id === row().id} onPress={() => void openTeam(row())}>
            <Text class="truncate text-sm text-foreground">{row().name}</Text>
          </NavigationRow>}</Each>
          <If when={team()}>{(selected) => <PanelSection>
            <PanelRow>
              <Text class="text-sm font-semibold text-foreground">{copy(`${selected().name} 的任务`, `${selected().name} tasks`)}</Text>
              <PanelAction tone="quiet" onPress={closeTeam} label={copy("关闭团队任务", "Close team tasks")} />
            </PanelRow>
            <If when={loadingTeam()}><PanelStatus message={copy("正在加载团队任务…", "Loading team tasks…")} /></If>
            <If when={taskError()}><PanelStatus error message={copy("无法加载此团队的任务。", "Could not load this team’s tasks.")} /></If>
            <If when={tasks()}>{(result) => <View class="gap-2">
              <If when={result().tasks.length === 0}><PanelEmpty text={copy("没有团队任务。", "No team tasks.")} /></If>
              <If when={result().truncated}><PanelStatus message={copy(`显示前 ${result().tasks.length} 项任务。`, `Showing the first ${result().tasks.length} tasks.`)} /></If>
              <Each of={result().tasks} key={(task) => task.id}>{(row) => <View class="gap-1 border-b border-border py-2">
                <Text class="text-sm text-foreground">{row().subject}</Text>
                <Text class="text-xs text-muted-foreground">{row().status.replaceAll("_", " ")}</Text>
              </View>}</Each>
            </View>}</If>
          </PanelSection>}</If>
        </View>
      </View>}</If>
    </View>
  </Scroll>;
}
