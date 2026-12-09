import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelSelect, PanelStatus } from "../ui";
import type { PanelSdk } from "../shell/sdk";
import { TeamDetails } from "./TeamDetails";
import type { TeamSummary } from "./TeamNavigation";
import { BOARD_COLUMNS, taskColumn, taskStatusLabel, type TeamTask } from "./teamTasks";
import { newIdempotencyKey } from "./chatIdempotency";

type Template = { name: string; description: string; default_goal?: string; leader_id: string; member_count: number; task_count: number };

function TeamTemplateForm(props: { sdk: PanelSdk; chinese: () => boolean; onClose: () => void; onCreated: (id: string) => void }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
  return <PanelDialog role="dialog" title={t("Create team from template", "从模板创建团队")}
    cancel={{ label: t("Close", "关闭"), run: close }}
    confirm={{
      label: sending() ? t("Creating team…", "正在创建团队…") : failed() ? t("Retry creation", "重试创建") : t("Create team", "创建团队"),
      disabled: sending() || !picked() || !name().trim(), run: create,
    }}>
      <If when={loading()}><PanelStatus message={t("Loading templates…", "正在加载模板…")} /></If>
      <If when={loadFailed()}>
        <PanelStatus error message={t("Unable to load team templates.", "无法读取团队模板。")} />
        <PanelAction class="self-start" onPress={() => void load()} label={t("Retry templates", "重试读取模板")} />
      </If>
      <If when={!loading() && !loadFailed() && !templates().length}>
        <PanelStatus message={t("No team templates", "暂无团队模板")} />
      </If>
      <PanelSelect label={t("Team template", "团队模板")} placeholder={t("Select a template", "选择模板")}
        items={templates().map((entry) => ({ value: entry.name, title: entry.name }))} value={template()}
        disabled={locked() || !templates().length} onChange={template.set} />
      <If when={picked()}>{(entry) => <View class="gap-1">
        <Text class="text-sm text-muted-foreground">{entry().description}</Text>
        <Text class="text-sm text-muted-foreground">{t(`Template roster · Lead ${entry().leader_id} · ${entry().member_count} members · ${entry().task_count} tasks`,
          `模板配置 · 组长 ${entry().leader_id} · ${entry().member_count} 名成员 · ${entry().task_count} 项任务`)}</Text>
        <If when={entry().default_goal}><Text class="text-sm text-muted-foreground">
          {t(`Default goal · ${entry().default_goal}`, `默认目标 · ${entry().default_goal}`)}
        </Text></If>
      </View>}</If>
      <PanelInput accessibilityLabel={t("New team name", "新团队名称")} placeholder={t("Team name (required)", "团队名称（必填）")}
        value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
      <PanelInput accessibilityLabel={t("Team goal", "团队目标")} placeholder={picked()?.default_goal
        ? t("Leave blank to use the default goal", "留空则使用默认目标") : t("Goal (optional)", "目标（可选）")}
        value={goal()} onChange={({ value }) => goal.set(value)} disabled={locked()} multiline />
      <If when={failed()}><PanelStatus error message={t("Team creation could not be confirmed.", "无法确认团队已创建。")} /></If>
  </PanelDialog>;
}

const TASKS_PER_PAGE = 25;

function TeamTaskSummary(props: { sdk: PanelSdk; teamId: string; chinese: () => boolean; readTasks: () => Promise<TeamTask[]> }) {
  const tasks = signal<TeamTask[] | null>(null);
  const failed = signal(false);
  const page = signal(0);
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
      <Text class="text-sm font-semibold text-foreground">{t("Task summary", "任务概况")}</Text>
      <If when={tasks()}><Text class="text-sm text-muted-foreground">
        {BOARD_COLUMNS.filter(([status]) => counts().has(status)).map(([status, en, zh]) =>
          `${t(en, zh)} ${counts().get(status)}`).join(" · ") || t("No tasks", "暂无任务")}
      </Text></If>
      <If when={failed()}><Text class="text-sm text-muted-foreground">{t("Task summary unavailable", "任务概况不可用")}</Text></If>
    </View>
    <Each of={(tasks() ?? []).slice(page() * TASKS_PER_PAGE, (page() + 1) * TASKS_PER_PAGE)} key={(task) => task.id}>{(task) =>
      <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1 border-t border-border py-1.5">
        <Text class="min-w-32 flex-1 text-sm text-foreground">{task().subject}</Text>
        <Text class="text-sm text-muted-foreground">{task().owner || t("Unassigned", "未分配")}</Text>
        <Text class="text-sm text-muted-foreground">{taskStatusLabel(task().status, props.chinese())}</Text>
      </View>}
    </Each>
    <If when={pageCount() > 1}>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={page() === 0} onPress={() => page.set(page() - 1)} label={t("Previous tasks", "上一页任务")} />
        <PanelMeta numeric>{`${page() + 1} / ${pageCount()}`}</PanelMeta>
        <PanelAction disabled={page() >= pageCount() - 1} onPress={() => page.set(page() + 1)} label={t("Next tasks", "下一页任务")} />
      </View>
    </If>
  </View>;
}

export function TeamDirectory(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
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
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const activeCount = () => props.teams?.filter((team) => team.status !== "disbanded").length ?? 0;
  const disbandedCount = () => (props.teams?.length ?? 0) - activeCount();
  return <>
    <View class="shrink-0 flex-row flex-wrap items-center gap-2">
      <If when={props.teams}><Text class="grow shrink-0 text-sm text-muted-foreground">
        {t(`${activeCount()} active · ${disbandedCount()} disbanded`, `${activeCount()} 个活跃 · ${disbandedCount()} 个已解散`)}
      </Text></If>
      <PanelAction disabled={props.loading} onPress={() => props.onRefresh()} label={props.loading && props.teams
        ? t("Refreshing teams…", "正在刷新团队…") : t("Refresh teams", "刷新团队")} />
      <PanelAction tone="primary" onPress={() => creating.set(true)} label={t("Create from template", "从模板创建")} />
    </View>
    <Scroll class="min-h-0 flex-1" scrollbar>
      <View class="gap-2">
        <If when={props.error}>{(message) => <PanelStatus error message={message()} />}</If>
        <If when={!props.teams && props.loading}><PanelStatus message={t("Loading teams…", "正在加载团队…")} /></If>
        <If when={!props.loading && !props.error && props.teams?.length === 0}><PanelEmpty text={t("No teams", "暂无团队")} /></If>
        <Each of={props.teams ?? []} key={(team) => team.id}>{(row) => <PanelSection>
          <View class="flex-row flex-wrap items-center gap-2">
            <PanelAction class="min-w-0 flex-1 justify-start" accessibilityLabel={t(`Details for ${row().name}`, `${row().name} 的详情`)}
              accessibilityState={{ expanded: props.expandedId === row().id }} onPress={() => props.onToggle(row())}>
              <Text class="truncate text-sm font-semibold text-foreground">{row().name}</Text>
            </PanelAction>
            <Text class="text-sm text-muted-foreground">{row().status === "disbanded" ? t("Disbanded", "已解散") : t("Active", "活跃")}</Text>
            <If when={row().member_count !== undefined}>
              <Text class="text-sm text-muted-foreground">{t(`${row().member_count} ${row().member_count === 1 ? "member" : "members"}`, `${row().member_count} 名成员`)}</Text>
            </If>
            <PanelAction accessibilityLabel={t(`Open team ${row().name}`, `打开团队 ${row().name}`)} onPress={() => props.onOpen(row())}
              label={t("Open board", "打开看板")} />
          </View>
          <If when={props.expandedId === row().id}>
            <TeamDetails sdk={props.sdk} teamId={row().id} chinese={props.chinese} inline allowDelete
              onUnavailable={() => props.onUnavailable(row().id)} onName={(name) => props.onName(row().id, name)}
              onChanged={() => props.onRefresh()} />
            <TeamTaskSummary sdk={props.sdk} chinese={props.chinese} teamId={row().id} readTasks={() => props.readTasks(row().id)} />
          </If>
        </PanelSection>}</Each>
      </View>
    </Scroll>
    <If when={creating()}>
      <TeamTemplateForm sdk={props.sdk} chinese={props.chinese} onClose={() => creating.set(false)}
        onCreated={(id) => { creating.set(false); props.onRefresh(id); }} />
    </If>
  </>;
}
