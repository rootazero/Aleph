import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";
import { PanelAction, PanelInput, PANEL_CARD, PANEL_DIALOG_BODY, PANEL_DIALOG_FRAME } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
import type { PanelSdk } from "../shell/sdk";
import { TeamDetails } from "./TeamDetails";
import type { TeamSummary } from "./TeamNavigation";
import { BOARD_COLUMNS, taskColumn, type TeamTask } from "./teamTasks";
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
  return <Dialog open role="dialog" class={PANEL_DIALOG_FRAME} animation="none" backdropClass="bg-black/40"
    accessibilityLabel={t("Create team from template", "从模板创建团队")} closeOnBackdropPress={false}
    onCancel={close} onOpenChange={({ open }) => { if (!open) close(); }}>
    <View class={PANEL_DIALOG_BODY}>
      <Text class="text-lg font-semibold text-foreground">{t("Create team from template", "从模板创建团队")}</Text>
      <If when={loading()}><Text class="text-muted-foreground">{t("Loading templates…", "正在加载模板…")}</Text></If>
      <If when={loadFailed()}>
        <Text class="text-destructive">{t("Unable to load team templates.", "无法读取团队模板。")}</Text>
        <PanelAction onPress={() => void load()}><Text>{t("Retry templates", "重试读取模板")}</Text></PanelAction>
      </If>
      <If when={!loading() && !loadFailed() && !templates().length}>
        <Text class="text-muted-foreground">{t("No team templates", "暂无团队模板")}</Text>
      </If>
      <SettingsSelect label={t("Team template", "团队模板")} placeholder={t("Select a template", "选择模板")}
        items={templates().map((entry) => ({ value: entry.name, title: entry.name }))} value={template()}
        disabled={locked() || !templates().length} onChange={template.set} />
      <If when={picked()}>{(entry) => <View class="gap-1">
        <Text class="text-sm text-muted-foreground">{entry().description}</Text>
        <Text class="text-sm text-muted-foreground">{t(`Lead ${entry().leader_id} · ${entry().member_count} members · ${entry().task_count} tasks`,
          `组长 ${entry().leader_id} · ${entry().member_count} 名成员 · ${entry().task_count} 项任务`)}</Text>
      </View>}</If>
      <PanelInput accessibilityLabel={t("New team name", "新团队名称")} placeholder={t("Team name", "团队名称")}
        value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
      <PanelInput accessibilityLabel={t("Team goal", "团队目标")} placeholder={picked()?.default_goal || t("Goal (optional)", "目标（可选）")}
        value={goal()} onChange={({ value }) => goal.set(value)} disabled={locked()} multiline />
      <If when={failed()}><Text class="text-destructive">{t("Team creation could not be confirmed.", "无法确认团队已创建。")}</Text></If>
      <View class="flex-row flex-wrap justify-end gap-2">
        <PanelAction onPress={close} disabled={sending()}><Text>{t("Close", "关闭")}</Text></PanelAction>
        <PanelAction onPress={() => void create()} disabled={sending() || !picked() || !name().trim()}>
          <Text>{failed() ? t("Retry creation", "重试创建") : t("Create team", "创建团队")}</Text>
        </PanelAction>
      </View>
    </View>
  </Dialog>;
}

function TeamTaskSummary(props: { sdk: PanelSdk; teamId: string; chinese: () => boolean; readTasks: () => Promise<TeamTask[]> }) {
  const counts = signal<Map<string, number> | null>(null);
  const failed = signal(false);
  let generation = 0;
  async function refresh() {
    const reading = ++generation;
    const current = () => reading === generation && props.sdk.active();
    try {
      const rows = await props.readTasks();
      if (!current()) return;
      const next = new Map<string, number>();
      for (const task of rows) {
        const status = taskColumn(task.status);
        next.set(status, (next.get(status) ?? 0) + 1);
      }
      counts.set(next);
      failed.set(false);
    } catch {
      if (current()) {
        counts.set(null);
        failed.set(true);
      }
    }
  }
  cleanup(() => { generation += 1; });
  cleanup(props.sdk.on(`team.${props.teamId}.task.`, () => void refresh()));
  void refresh();
  return <View class="flex-row flex-wrap gap-2">
    <Text class="text-sm font-semibold">{props.chinese() ? "任务概况" : "Task summary"}</Text>
    <If when={counts()}>{(summary) => <Text class="text-sm text-muted-foreground">
      {BOARD_COLUMNS.filter(([status]) => summary().has(status)).map(([status, en, zh]) =>
        `${props.chinese() ? zh : en} ${summary().get(status)}`).join(" · ") || (props.chinese() ? "暂无任务" : "No tasks")}
    </Text>}</If>
    <If when={failed()}><Text class="text-sm text-muted-foreground">{props.chinese() ? "任务概况不可用" : "Task summary unavailable"}</Text></If>
  </View>;
}

export function TeamDirectory(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  teams: TeamSummary[] | null;
  expandedId: string | null;
  error: string | null;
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
      <PanelAction onPress={() => props.onRefresh()}><Text>{t("Refresh teams", "刷新团队")}</Text></PanelAction>
      <PanelAction onPress={() => creating.set(true)}><Text>{t("Create from template", "从模板创建")}</Text></PanelAction>
    </View>
    <Scroll class="min-h-0 flex-1" scrollbar>
      <View class="gap-2">
        <If when={props.error}><Text class="text-destructive">{props.error}</Text></If>
        <If when={!props.teams && !props.error}><Text class="text-muted-foreground">{t("Loading teams…", "正在加载团队…")}</Text></If>
        <If when={props.teams?.length === 0}><Text class="text-muted-foreground">{t("No teams", "暂无团队")}</Text></If>
        <Each of={props.teams ?? []} key={(team) => team.id}>{(row) => <View class={`${PANEL_CARD} gap-2 p-3`}>
          <View class="flex-row flex-wrap items-center gap-2">
            <PanelAction class="min-w-0 flex-1 justify-start" accessibilityLabel={t(`Details for ${row().name}`, `${row().name} 的详情`)}
              accessibilityState={{ expanded: props.expandedId === row().id }} onPress={() => props.onToggle(row())}>
              <Text class="truncate font-semibold text-foreground">{row().name}</Text>
            </PanelAction>
            <Text class="text-sm text-muted-foreground">{row().status === "disbanded" ? t("Disbanded", "已解散") : t("Active", "活跃")}</Text>
            <PanelAction accessibilityLabel={t(`Open team ${row().name}`, `打开团队 ${row().name}`)} onPress={() => props.onOpen(row())}>
              <Text>{t("Open board", "打开看板")}</Text>
            </PanelAction>
          </View>
          <If when={props.expandedId === row().id}>
            <TeamDetails sdk={props.sdk} teamId={row().id} chinese={props.chinese} inline allowDelete
              onUnavailable={() => props.onUnavailable(row().id)} onName={(name) => props.onName(row().id, name)}
              onChanged={() => props.onRefresh()} />
            <TeamTaskSummary sdk={props.sdk} chinese={props.chinese} teamId={row().id} readTasks={() => props.readTasks(row().id)} />
          </If>
        </View>}</Each>
      </View>
    </Scroll>
    <If when={creating()}>
      <TeamTemplateForm sdk={props.sdk} chinese={props.chinese} onClose={() => creating.set(false)}
        onCreated={(id) => { creating.set(false); props.onRefresh(id); }} />
    </If>
  </>;
}
