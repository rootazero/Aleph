import type { Translator } from "../i18n";
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelSelect, PanelStatus } from "../ui";
import type { PanelSdk } from "../shell/sdk";
import { TeamDetails } from "./TeamDetails";
import type { TeamSummary } from "./TeamNavigation";
import { BOARD_COLUMNS, taskColumn, taskStatusLabel, type TeamTask } from "./teamTasks";
import { newIdempotencyKey } from "./chatIdempotency";

type Template = { name: string; description: string; default_goal?: string; leader_id: string; member_count: number; task_count: number };

function TeamTemplateForm(props: { sdk: PanelSdk; t: Translator; onClose: () => void; onCreated: (id: string) => void }) {
  const templates = signal<Template[]>([]);
  const template = signal<string | null>(null);
  const name = signal("");
  const goal = signal("");
  const loading = signal(false);
  const loadFailed = signal(false);
  const sending = signal(false);
  const failed = signal(false);
  const picked = () => templates().find((entry) => entry.name === template());
  let request: { template: string; team_name: string; goal?: string; idempotency_key: string } | undefined;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();
  const locked = () => sending() || failed();
  const close = () => { if (!sending()) props.onClose(); };

  async function load() {
    if (loading()) return;
    loading.set(true);
    loadFailed.set(false);
    try {
      const reply = await props.sdk.invoke("teams.list_templates") as { templates?: Template[] };
      if (!active()) return;
      if (!Array.isArray(reply?.templates)) throw new Error("Invalid team templates response.");
      templates.set(reply.templates);
    } catch {
      if (active()) loadFailed.set(true);
    } finally {
      if (active()) loading.set(false);
    }
  }

  async function create() {
    const selected = picked();
    const teamName = name().trim();
    if (!active() || sending() || !selected || !teamName) return;
    const objective = goal().trim();
    request ??= {
      template: selected.name, team_name: teamName, ...(objective ? { goal: objective } : {}),
      idempotency_key: newIdempotencyKey(),
    };
    sending.set(true);
    failed.set(false);
    try {
      const reply = await props.sdk.invoke("teams.create_from_template", request) as { team_id?: string };
      if (!active()) return;
      if (typeof reply?.team_id !== "string" || !reply.team_id) throw new Error("Invalid created team response.");
      props.onCreated(reply.team_id);
    } catch {
      if (active()) failed.set(true);
    } finally {
      if (active()) sending.set(false);
    }
  }

  void load();
  return <PanelDialog role="dialog" title={props.t("teams.panel.directory_create_team_from_template")}
    cancel={{ label: props.t("teams.panel.directory_close"), run: close }}
    confirm={{
      label: sending() ? props.t("teams.panel.directory_creating_team") : failed() ? props.t("teams.panel.directory_retry_creation") : props.t("teams.panel.directory_create_team"),
      disabled: sending() || !picked() || !name().trim(), run: create,
    }}>
      <If when={loading()}><PanelStatus message={props.t("teams.panel.directory_loading_templates")} /></If>
      <If when={loadFailed()}>
        <PanelStatus error message={props.t("teams.panel.directory_unable_to_load_team_templates")} />
        <PanelAction class="self-start" onPress={() => void load()} label={props.t("teams.panel.directory_retry_templates")} />
      </If>
      <If when={!loading() && !loadFailed() && !templates().length}>
        <PanelStatus message={props.t("teams.panel.directory_no_team_templates")} />
      </If>
      <PanelSelect label={props.t("teams.panel.directory_team_template")} placeholder={props.t("teams.panel.directory_select_a_template")}
        items={templates().map((entry) => ({ value: entry.name, title: entry.name }))} value={template()}
        disabled={locked() || !templates().length} onChange={template.set} />
      <If when={picked()}>{(entry) => <View class="gap-1">
        <Text class="text-sm text-muted-foreground">{entry().description}</Text>
        <Text class="text-sm text-muted-foreground">{props.t("teams.panel.template_roster", {
          leader_id: entry().leader_id,
          members: props.t("teams.panel.member_count", { count: entry().member_count }),
          tasks: props.t("teams.panel.task_count", { count: entry().task_count }),
        })}</Text>
        <If when={entry().default_goal}><Text class="text-sm text-muted-foreground">
          {props.t("teams.panel.directory_default_goal_default_goal", { default_goal: String(entry().default_goal) })}
        </Text></If>
      </View>}</If>
      <PanelInput accessibilityLabel={props.t("teams.panel.directory_new_team_name")} placeholder={props.t("teams.panel.directory_team_name_required")}
        value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
      <PanelInput accessibilityLabel={props.t("teams.panel.directory_team_goal")} placeholder={picked()?.default_goal
        ? props.t("teams.panel.directory_leave_blank_to_use_the_default_goal") : props.t("teams.panel.directory_goal_optional")}
        value={goal()} onChange={({ value }) => goal.set(value)} disabled={locked()} multiline />
      <If when={failed()}><PanelStatus error message={props.t("teams.panel.directory_team_creation_could_not_be_confirmed")} /></If>
  </PanelDialog>;
}

const TASKS_PER_PAGE = 25;

function TeamTaskSummary(props: { sdk: PanelSdk; teamId: string; t: Translator; readTasks: () => Promise<TeamTask[]> }) {
  const tasks = signal<TeamTask[] | null>(null);
  const failed = signal(false);
  const page = signal(0);
  const counts = computed(() => {
    const result = new Map<string, number>();
    for (const task of tasks() ?? []) {
      const status = taskColumn(task.status);
      result.set(status, (result.get(status) ?? 0) + 1);
    }
    return result;
  });
  const pageCount = () => Math.ceil((tasks()?.length ?? 0) / TASKS_PER_PAGE);
  let generation = 0;
  async function refresh() {
    const reading = ++generation;
    const current = () => reading === generation && props.sdk.active();
    try {
      const rows = await props.readTasks();
      if (!current()) return;
      tasks.set(rows);
      page.set(Math.min(page(), Math.max(0, pageCount() - 1)));
      failed.set(false);
    } catch {
      if (current()) {
        tasks.set(null);
        page.set(0);
        failed.set(true);
      }
    }
  }
  cleanup(() => { generation += 1; });
  cleanup(props.sdk.on(`team.${props.teamId}.task.`, () => void refresh()));
  void refresh();
  return <View class="gap-2">
    <View class="flex-row flex-wrap gap-2">
      <Text class="text-sm font-semibold text-foreground">{props.t("teams.panel.directory_task_summary")}</Text>
      <If when={tasks()}><Text class="text-sm text-muted-foreground">
        {BOARD_COLUMNS.filter(([status]) => counts().has(status)).map(([status, label]) =>
          `${label(props.t)} ${counts().get(status)}`).join(" · ") || props.t("teams.panel.board_no_tasks")}
      </Text></If>
      <If when={failed()}><Text class="text-sm text-muted-foreground">{props.t("teams.panel.directory_task_summary_unavailable")}</Text></If>
    </View>
    <Each of={(tasks() ?? []).slice(page() * TASKS_PER_PAGE, (page() + 1) * TASKS_PER_PAGE)} key={(task) => task.id}>{(task) =>
      <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1 border-t border-border py-1.5">
        <Text class="min-w-32 flex-1 text-sm text-foreground">{task().subject}</Text>
        <Text class="text-sm text-muted-foreground">{task().owner || props.t("teams.panel.directory_unassigned")}</Text>
        <Text class="text-sm text-muted-foreground">{taskStatusLabel(task().status, props.t)}</Text>
      </View>}
    </Each>
    <If when={pageCount() > 1}>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={page() === 0} onPress={() => page.set(page() - 1)} label={props.t("teams.panel.directory_previous_tasks")} />
        <PanelMeta numeric>{`${page() + 1} / ${pageCount()}`}</PanelMeta>
        <PanelAction disabled={page() >= pageCount() - 1} onPress={() => page.set(page() + 1)} label={props.t("teams.panel.directory_next_tasks")} />
      </View>
    </If>
  </View>;
}

export function TeamDirectory(props: {
  sdk: PanelSdk;
  t: Translator;
  teams: TeamSummary[] | null;
  expandedId: string | null;
  error: string | null;
  loading: boolean;
  onToggle: (team: TeamSummary) => void;
  onOpen: (team: TeamSummary) => void;
  onName: (id: string, name: string) => void;
  onUnavailable: (id: string) => void;
  onRefresh: (createdId?: string) => void;
  readTasks: (teamId: string) => Promise<TeamTask[]>;
}) {
  const creating = signal(false);
  const activeCount = () => props.teams?.filter((team) => team.status !== "disbanded").length ?? 0;
  const disbandedCount = () => (props.teams?.length ?? 0) - activeCount();
  return <>
    <View class="shrink-0 flex-row flex-wrap items-center gap-2">
      <If when={props.teams}><Text class="grow shrink-0 text-sm text-muted-foreground">
        {props.t("teams.panel.directory_active_count_active_disbanded_count_disbanded", { active_count: String(activeCount()), disbanded_count: String(disbandedCount()) })}
      </Text></If>
      <PanelAction disabled={props.loading} onPress={() => props.onRefresh()} label={props.loading && props.teams
        ? props.t("teams.panel.directory_refreshing_teams") : props.t("teams.panel.directory_refresh_teams")} />
      <PanelAction tone="primary" onPress={() => creating.set(true)} label={props.t("teams.panel.directory_create_from_template")} />
    </View>
    <Scroll class="min-h-0 flex-1" scrollbar>
      <View class="gap-2">
        <If when={props.error}>{(message) => <PanelStatus error message={message()} />}</If>
        <If when={!props.teams && props.loading}><PanelStatus message={props.t("teams.panel.directory_loading_teams")} /></If>
        <If when={!props.loading && !props.error && props.teams?.length === 0}><PanelEmpty text={props.t("teams.panel.directory_no_teams")} /></If>
        <Each of={props.teams ?? []} key={(team) => team.id}>{(row) => <PanelSection>
          <View class="flex-row flex-wrap items-center gap-2">
            <PanelAction class="min-w-0 flex-1 justify-start" accessibilityLabel={props.t("teams.panel.directory_details_for_name", { name: String(row().name) })}
              accessibilityState={{ expanded: props.expandedId === row().id }} onPress={() => props.onToggle(row())}>
              <Text class="truncate text-sm font-semibold text-foreground">{row().name}</Text>
            </PanelAction>
            <Text class="text-sm text-muted-foreground">{row().status === "disbanded" ? props.t("teams.panel.details_disbanded") : props.t("teams.panel.details_active")}</Text>
            <If when={row().member_count !== undefined}>
              <Text class="text-sm text-muted-foreground">{props.t("teams.panel.member_count", { count: row().member_count! })}</Text>
            </If>
            <PanelAction accessibilityLabel={props.t("teams.panel.directory_open_team_name", { name: String(row().name) })} onPress={() => props.onOpen(row())}
              label={props.t("teams.panel.directory_open_board")} />
          </View>
          <If when={props.expandedId === row().id}>
            <TeamDetails sdk={props.sdk} teamId={row().id} t={props.t} inline allowDelete
              onUnavailable={() => props.onUnavailable(row().id)} onName={(name) => props.onName(row().id, name)}
              onChanged={() => props.onRefresh()} />
            <TeamTaskSummary sdk={props.sdk} t={props.t} teamId={row().id} readTasks={() => props.readTasks(row().id)} />
          </If>
        </PanelSection>}</Each>
      </View>
    </Scroll>
    <If when={creating()}>
      <TeamTemplateForm sdk={props.sdk} t={props.t} onClose={() => creating.set(false)}
        onCreated={(id) => { creating.set(false); props.onRefresh(id); }} />
    </If>
  </>;
}
