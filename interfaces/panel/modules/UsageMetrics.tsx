import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Progress } from "nsh/base";
import { PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelHeader } from "../shell/panelLook";
import { RpcError, type PanelSdk } from "../shell/sdk";

type Lane = {
  lane: string;
  shared_total: number;
  shared_available: number;
  desktop_total?: number | null;
  desktop_available?: number | null;
};

type RunMetrics = {
  run_concurrency: {
    global_in_use: number;
    global_total: number;
    per_agent_cap: number;
    waiting: number;
    per_agent?: { agent_id: string; in_use: number }[];
  };
  busy_queue?: { total_waiting: number; per_session: { session_key: string; depth: number }[] };
};

type Team = { id: string; name: string };
type TokenCounts = {
  call_count: number; input_tokens: number; output_tokens: number;
  cache_read_tokens: number; cache_creation_tokens: number; reasoning_tokens: number;
};
type TeamUsage = {
  team_id: string; member_count: number; total: TokenCounts & { cache_hit_ratio?: number | null };
  per_agent: (TokenCounts & { agent_id: string })[];
};

type Translate = (en: string, zh: string) => string;
const RUN_SLOT_EVENTS = new Set(["stream.run_accepted", "stream.run_complete", "stream.run_error"]);
const TOKEN_CATEGORIES = [
  { key: "input_tokens", label: "Input", zh: "输入" },
  { key: "output_tokens", label: "Output", zh: "输出" },
  { key: "cache_read_tokens", label: "Cache read", zh: "缓存读取" },
  { key: "cache_creation_tokens", label: "Cache write", zh: "缓存写入" },
  { key: "reasoning_tokens", label: "Reasoning", zh: "推理" },
] as const;

function Occupancy(props: { used: number; capacity: number; label: string; reading: string }) {
  return <View class="gap-1">
    <Text class="text-foreground">{props.reading}</Text>
    <If when={props.capacity > 0}>
      <Progress value={Math.max(0, Math.min(100, props.used * 100 / props.capacity))} accessibilityLabel={props.label} />
    </If>
  </View>;
}

function TokenBreakdown(props: { counts: TokenCounts; t: Translate; locale: () => string }) {
  const { t } = props;
  const total = () => TOKEN_CATEGORIES.reduce((sum, category) => sum + props.counts[category.key], 0);
  return <View class="gap-2">
    <Text class="text-foreground">{t(
      `${props.counts.call_count} calls · ${props.counts.input_tokens} input · ${props.counts.output_tokens} output`,
      `${props.counts.call_count} 次调用 · 输入 ${props.counts.input_tokens} · 输出 ${props.counts.output_tokens}`,
    )}</Text>
    <Each of={TOKEN_CATEGORIES} key={(category) => category.key}>{(category) => {
      const count = () => props.counts[category().key];
      const percent = () => total() > 0 ? 100 * count() / total() : 0;
      return <View class="gap-1">
        <Text class="text-muted-foreground">{t(category().label, category().zh)} · {count().toLocaleString(props.locale())} ({Math.round(percent())}%)</Text>
        <Progress value={percent()} accessibilityLabel={t(`${category().label} share of reported token categories`, `${category().zh}在报告的 Token 类别中的占比`)} />
      </View>;
    }}</Each>
  </View>;
}

export function UsageMetrics(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const t: Translate = (en, zh) => props.chinese?.() ? zh : en;
  const locale = () => t("en-US", "zh-CN");
  const lanes = signal<Lane[] | null>(null);
  const run = signal<RunMetrics | null>(null);
  const laneError = signal<string | null>(null);
  const runError = signal(false);
  const loading = signal(false);
  const teams = signal<Team[]>([]);
  const selected = signal<string | null>(null);
  const usage = signal<TeamUsage | null>(null);
  const teamError = signal<string | null>(null);
  const sessionsHidden = signal(false);
  let selectionRevision = 0;
  let disposed = false;
  let slotRefresh: Promise<void> | null = null;
  let slotsDirty = false;
  const current = () => !disposed && sdk.active();

  async function readTeam(id: string) {
    const revision = ++selectionRevision;
    if (selected() !== id) usage.set(null);
    selected.set(id);
    teamError.set(null);
    try {
      const result = await sdk.invoke("teams.usage", { team_id: id }) as TeamUsage;
      if (!current() || revision !== selectionRevision) return;
      if (result?.team_id !== id || !result.total || !Array.isArray(result.per_agent)) throw new Error();
      usage.set(result);
    } catch {
      if (!current() || revision !== selectionRevision) return;
      usage.set(null);
      teamError.set(t("Team usage is unavailable.", "团队用量不可用。"));
    }
  }

  async function refreshTeams() {
    let directory: Team[];
    try {
      const result = await sdk.invoke("teams.list") as { teams: Team[] };
      if (!Array.isArray(result?.teams)) throw new Error();
      directory = result.teams;
    } catch {
      if (current()) {
        ++selectionRevision;
        selected.set(null);
        teams.set([]);
        usage.set(null);
        teamError.set(t("Team directory is unavailable.", "团队列表不可用。"));
      }
      return;
    }
    if (!current()) return;
    teams.set(directory);
    const next = directory.find(team => team.id === selected()) ?? directory[0];
    if (next) await readTeam(next.id);
    else {
      ++selectionRevision;
      selected.set(null);
      usage.set(null);
      teamError.set(t("No visible teams.", "没有可见的团队。"));
    }
  }

  async function refreshLanes() {
    try {
      const result = await sdk.invoke("gateway.metrics.lanes") as { lanes?: Lane[] } | null;
      if (!Array.isArray(result?.lanes)) throw new Error("Missing lanes");
      if (current()) {
        lanes.set(result.lanes);
        laneError.set(null);
      }
    } catch (error) {
      if (!current()) return;
      lanes.set(null);
      laneError.set(error instanceof RpcError && error.code === -32000
        ? t("Lane metrics require administrator permission.", "通道指标需要管理员权限。")
        : t("Lane metrics are unavailable.", "通道指标不可用。"));
    }
  }

  function refreshSlots() {
    if (!current()) return;
    slotsDirty = true;
    return slotRefresh ??= readSlots();
  }

  async function readSlots() {
    try {
      do {
        slotsDirty = false;
        const result = await sdk.invoke("gateway.metrics.run_concurrency").catch(() => null) as RunMetrics | null;
        if (!current()) return;
        const metrics = typeof result?.run_concurrency?.global_total === "number" ? result : null;
        run.set(metrics);
        runError.set(metrics === null);
      } while (slotsDirty);
    } finally {
      slotRefresh = null;
    }
  }

  async function refresh() {
    if (loading() || !current()) return;
    loading.set(true);
    await Promise.all([refreshTeams(), refreshLanes(), refreshSlots()]);
    if (current()) loading.set(false);
  }

  const timer = setInterval(() => void refresh(), 10000);
  const stopRunEvents = sdk.on("stream.run_", ({ topic }) => {
    if (RUN_SLOT_EVENTS.has(topic)) void refreshSlots();
  });
  cleanup(() => {
    disposed = true;
    clearInterval(timer);
    stopRunEvents();
  });
  void refresh();

  return (
    <View class={PANEL_PAGE_BODY}>
      <PanelHeader title={t("Usage", "用量")}>
        <PanelAction onPress={() => void refresh()} disabled={loading()}><Text>{t("Refresh usage", "刷新用量")}</Text></PanelAction>
      </PanelHeader>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-3">
          <Text class="font-semibold text-foreground">{t("Run slots", "运行槽位")}</Text>
          <If when={loading()}><Text class="text-muted-foreground">{t("Checking usage…", "正在读取用量…")}</Text></If>
          <If when={runError()}><Text class="text-muted-foreground">{t("Run metrics are unavailable.", "运行指标不可用。")}</Text></If>
          <If when={run()}>{(metrics) => <View class="gap-1">
            <If when={metrics().run_concurrency.global_total > 0} else={
              <Text class="text-muted-foreground">{t("This Gateway does not report run-slot limits.", "此 Gateway 未报告运行槽位上限。")}</Text>
            }>
              <Occupancy used={metrics().run_concurrency.global_in_use} capacity={metrics().run_concurrency.global_total}
                label={t("Run slot occupancy", "运行槽位占用率")}
                reading={t(`${metrics().run_concurrency.global_in_use} / ${metrics().run_concurrency.global_total} slots in use`,
                  `已占用 ${metrics().run_concurrency.global_in_use} / ${metrics().run_concurrency.global_total} 个槽位`)} />
              <Text class="text-muted-foreground">{t(`${metrics().run_concurrency.waiting} waiting for a slot · ${metrics().run_concurrency.per_agent_cap} slots per agent`,
                `${metrics().run_concurrency.waiting} 个等待槽位 · 每个 Agent 最多 ${metrics().run_concurrency.per_agent_cap} 个槽位`)}</Text>
              <Each of={metrics().run_concurrency.per_agent ?? []} key={(agent) => agent.agent_id}>
                {(agent) => <Text class="text-foreground">{t(`${agent().agent_id} · ${agent().in_use} in use`, `${agent().agent_id} · 已占用 ${agent().in_use} 个`)}</Text>}
              </Each>
            </If>
            <If when={metrics().busy_queue}>{(queue) => <View class="gap-1">
              <Text class="font-semibold text-foreground">{t(`Queued messages · ${queue().total_waiting}`, `排队的消息 · ${queue().total_waiting}`)}</Text>
              <Each of={queue().per_session} key={(session) => session.session_key}>
                {(session) => <Button class="justify-start rounded p-1 active:bg-muted"
                  accessibilityLabel={t(`Show ${session().session_key} in Sessions`, `在会话中打开 ${session().session_key}`)}
                  onPress={() => sessionsHidden.set(!sdk.navigate("aleph:sessions", { session_key: session().session_key }))}>
                  <Text class="text-foreground">{t(`${session().session_key} · ${session().depth} waiting`, `${session().session_key} · ${session().depth} 条等待`)}</Text>
                </Button>}
              </Each>
              <If when={sessionsHidden()}>
                <Text class="text-destructive">{t("Sessions is hidden. Show it in Settings to open this conversation.", "会话页已隐藏，请在设置中显示会话页后再打开。")}</Text>
              </If>
            </View>}</If>
          </View>}</If>
          <Text class="font-semibold text-foreground">{t("Team token usage", "团队 Token 用量")}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Each of={teams()} key={(team) => team.id}>{(team) =>
              <Button disabled={selected() === team().id} onPress={() => void readTeam(team().id)}><Text>{team().name}</Text></Button>
            }</Each>
          </View>
          <If when={teamError()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
          <If when={usage()}>{(report) => <View class="gap-2">
            <Text class="text-foreground">{t(`Members · ${report().member_count}`, `成员 · ${report().member_count}`)}</Text>
            <TokenBreakdown counts={report().total} t={t} locale={locale} />
            <Text class="text-muted-foreground">{t("Cache hit", "缓存命中率")} · {report().total.cache_hit_ratio == null ? "—" : `${Math.round(report().total.cache_hit_ratio! * 100)}%`}</Text>
            <Each of={report().per_agent} key={(agent) => agent.agent_id}>{(agent) => <View class="gap-1">
              <Text class="font-semibold text-foreground">{agent().agent_id}</Text>
              <TokenBreakdown counts={agent()} t={t} locale={locale} />
            </View>}</Each>
            <If when={!report().per_agent.length}><Text class="text-muted-foreground">{t("No agent usage recorded.", "没有 Agent 用量记录。")}</Text></If>
          </View>}</If>
          <Text class="font-semibold text-foreground">{t("Lane occupancy", "通道占用率")}</Text>
          <If when={laneError()}><Text class="text-muted-foreground">{laneError()}</Text></If>
          <If when={lanes()?.length === 0}><Text class="text-muted-foreground">{t("No lanes reported.", "未报告通道。")}</Text></If>
          <Each of={lanes() ?? []} key={(lane) => lane.lane}>{(lane) => {
            const sharedUsed = () => lane().shared_total - lane().shared_available;
            const desktopUsed = () => (lane().desktop_total ?? 0) - (lane().desktop_available ?? 0);
            return <View class={`${PANEL_CARD} gap-2 p-3`}>
              <Text class="font-semibold text-foreground">{lane().lane}</Text>
              <Occupancy used={sharedUsed()} capacity={lane().shared_total}
                label={t(`${lane().lane} shared occupancy`, `${lane().lane} 共享槽位占用率`)}
                reading={`${t("Shared", "共享")} · ${sharedUsed()} / ${lane().shared_total}`} />
              <If when={lane().desktop_total != null && lane().desktop_available != null}>
                <Occupancy used={desktopUsed()} capacity={lane().desktop_total ?? 0}
                  label={t(`${lane().lane} desktop reserve occupancy`, `${lane().lane} 桌面保留槽位占用率`)}
                  reading={`${t("Desktop reserve", "桌面保留")} · ${desktopUsed()} / ${lane().desktop_total}`} />
              </If>
            </View>;
          }}</Each>
        </View>
      </Scroll>
    </View>
  );
}
