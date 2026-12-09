import { cleanup, computed, Scroll, signal, Text, View, type JSX } from "nsh";
import { Button, Progress } from "nsh/base";
import { PANEL_CARD, PANEL_DIVIDER, PANEL_PAGE_BODY, PanelAction, PanelHeader } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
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
    per_agent?: { agent_id: string; in_use: number }[] | null;
  };
  busy_queue?: { total_waiting: number; per_session: { session_key: string; depth: number }[] };
};

type Team = { id: string; name: string };
type TokenCounts = {
  call_count: number; input_tokens: number; output_tokens: number;
  cache_read_tokens: number; cache_creation_tokens: number; reasoning_tokens: number;
};
type UsageMode = "member_history" | "team_runs";
type Period = "all" | "7" | "30";
type UsageCost = {
  usd?: number | null;
  complete_calls: number;
  partial_calls: number;
  unpriced_calls: number;
  rate_basis?: { direct: number; configured: number; vendor_inferred: number };
};
type UsageTotal = TokenCounts & {
  cache_hit_ratio?: number | null;
  context_tokens?: number;
  cache_reported_calls?: number;
  cost?: UsageCost;
};
type ModelUsage = { provider: string; dispatched_model?: string; reported_model?: string; totals: UsageTotal };
type TeamUsage = {
  team_id: string; member_count: number; total: UsageTotal;
  per_agent: (TokenCounts & { agent_id: string })[];
  mode?: UsageMode;
  by_model?: ModelUsage[];
};

type Translate = (en: string, zh: string) => string;
const RUN_SLOT_EVENTS = new Set(["stream.run_accepted", "stream.run_complete", "stream.run_error"]);
const TOKEN_CATEGORIES = [
  { key: "input_tokens", title: "Input", zh: "输入", color: "bg-primary" },
  { key: "output_tokens", title: "Output", zh: "输出", color: "bg-emerald-600" },
  { key: "cache_read_tokens", title: "Cache Read", zh: "缓存读取", color: "bg-sky-600" },
  { key: "cache_creation_tokens", title: "Cache Creation", zh: "缓存写入", color: "bg-amber-500" },
  { key: "reasoning_tokens", title: "Reasoning", zh: "推理", color: "bg-primary/60" },
] as const;
const AGENT_COLUMNS = [{ key: "call_count", title: "Calls", zh: "调用" }, ...TOKEN_CATEGORIES] as const;
const TABLE_CELL = "min-w-0 flex-1 text-right text-xs";

function formatCount(value: number) {
  return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

function percentOf(value: number, total: number) {
  return total > 0 ? Math.min(100, Math.max(0, value * 100 / total)) : 0;
}

function UsageSection(props: { title: string; description?: string; action?: JSX.Element; children: JSX.Element }) {
  return <View class="gap-2" role="region" accessibilityLabel={props.title}>
    <View class="flex-row flex-wrap items-end justify-between gap-2">
      <View class="min-w-48 flex-1 gap-1">
        <Text class="text-base font-semibold text-foreground">{props.title}</Text>
        <If when={props.description}><Text class="text-sm text-muted-foreground">{props.description}</Text></If>
      </View>
      {props.action}
    </View>
    {props.children}
  </View>;
}

function UsageMeter(props: { value: number; label: string; color: string }) {
  return <Progress class="w-full" value={props.value} accessibilityLabel={props.label}
    trackClass="h-2 overflow-hidden rounded-full bg-muted" indicatorClass={`h-full rounded-full ${props.color}`} />;
}

function Occupancy(props: { used: number; capacity: number; label: string; reading: string; saturation?: boolean }) {
  const percent = () => percentOf(props.used, props.capacity);
  const color = () => !props.saturation ? "bg-primary"
    : percent() >= 90 ? "bg-destructive" : percent() >= 70 ? "bg-amber-500" : "bg-emerald-600";
  return <View class="gap-1">
    <Text class="text-sm text-foreground">{props.reading}</Text>
    <UsageMeter value={percent()} label={props.label} color={color()} />
  </View>;
}

function AgentUsage(props: { agents: TeamUsage["per_agent"]; t: Translate }) {
  const { t } = props;
  const width = signal(0);
  const table = () => width() >= 580;
  const title = () => t("Per-Agent Breakdown", "按 Agent 统计");
  return <View class="gap-2" onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <Text class="text-sm font-semibold text-foreground">{title()}</Text>
    <View role={table() ? "table" : "group"} accessibilityLabel={title()}>
      <If when={table()}>
        <View class={`flex-row gap-2 border-b ${PANEL_DIVIDER} py-2`} role="row">
          <Text class="w-32 text-xs font-medium text-muted-foreground" role="columnheader">Agent</Text>
          <Each of={AGENT_COLUMNS} key={(column) => column.key}>{(column) => <Text
            class={`${TABLE_CELL} font-medium text-muted-foreground`} role="columnheader">{t(column().title, column().zh)}</Text>}</Each>
        </View>
      </If>
      <Each of={props.agents} key={(agent) => agent.agent_id}>{(agent) => <View
        class={`${table() ? "flex-row items-start" : "flex-col"} gap-2 border-b ${PANEL_DIVIDER} py-2`}
        role={table() ? "row" : "group"}>
        <Text class={`${table() ? "w-32" : "w-full"} text-sm font-medium text-foreground`}
          role={table() ? "cell" : "text"}>{agent().agent_id}</Text>
        <Each of={AGENT_COLUMNS} key={(column) => column.key}>{(column) => <View
          class={table() ? "min-w-0 flex-1" : "flex-row items-center justify-between gap-2"} role={table() ? "cell" : "group"}>
          <If when={!table()}><Text class="text-xs text-muted-foreground">{t(column().title, column().zh)}</Text></If>
          <Text class={`${table() ? "text-right" : ""} text-xs text-foreground`}>{formatCount(agent()[column().key])}</Text>
        </View>}</Each>
      </View>}</Each>
    </View>
  </View>;
}

function costLabel(cost: UsageCost | undefined) {
  if (cost?.usd == null) return "—";
  const amount = cost.usd > 0 && cost.usd < 0.000001 ? "<$0.000001" : `$${cost.usd.toFixed(6).replace(/0{1,4}$/, "")}`;
  return cost.partial_calls || cost.unpriced_calls ? `≥ ${amount}` : amount;
}

function CostCoverage(props: { cost: UsageCost; t: Translate }) {
  const { t } = props;
  const counts = () => {
    const { complete_calls, partial_calls, unpriced_calls } = props.cost;
    return [
      t(`${formatCount(complete_calls)} priced`, `已计价 ${formatCount(complete_calls)} 次`),
      t(`${formatCount(partial_calls)} partially priced`, `部分计价 ${formatCount(partial_calls)} 次`),
      t(`${formatCount(unpriced_calls)} unpriced`, `未计价 ${formatCount(unpriced_calls)} 次`),
    ].join(" · ");
  };
  const tariffs = () => {
    const basis = props.cost.rate_basis;
    if (!basis) return "";
    const rows = [
      [basis.configured, t("configured tariff", "配置费率")],
      [basis.direct, t("provider tariff", "供应商费率")],
      [basis.vendor_inferred, t("vendor reference", "厂商参考费率")],
    ] as const;
    return rows.filter(([count]) => count > 0).map(([count, label]) => `${label} ${formatCount(count)}`).join(" · ");
  };
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{counts()}</Text>
    <If when={tariffs()}><Text class="text-xs text-muted-foreground">{tariffs()}</Text></If>
  </View>;
}

function TeamReport(props: { report: TeamUsage; t: Translate }) {
  const { t } = props;
  const total = () => props.report.total;
  const teamRuns = () => props.report.mode === "team_runs";
  const tokenSum = computed(() => teamRuns() ? total().context_tokens ?? 0
    : TOKEN_CATEGORIES.reduce((sum, category) => sum + total()[category.key], 0));
  const tiles = [
    { key: "calls", title: "Calls", zh: "调用次数", value: () => formatCount(total().call_count) },
    { key: "input", title: "Input Tokens", zh: "输入 Token", value: () => formatCount(total().input_tokens) },
    { key: "output", title: "Output Tokens", zh: "输出 Token", value: () => formatCount(total().output_tokens) },
    { key: "members", title: "Members", zh: "成员", value: () => formatCount(props.report.member_count) },
    { key: "hit", title: "Cache Hit Rate", zh: "缓存命中率", value: () => {
      const ratio = total().cache_hit_ratio;
      return ratio == null ? "—" : `${Math.round(ratio * 100)}%`;
    } },
  ];
  return <View class={`${PANEL_CARD} gap-3 p-3`}>
    <View class="flex-row flex-wrap gap-2">
      <Each of={tiles} key={(tile) => tile.key}>{(tile) => <View class="min-w-24 grow gap-1 px-1 py-1">
        <Text class="text-xs text-muted-foreground">{t(tile().title, tile().zh)}</Text>
        <Text class="text-lg font-semibold text-foreground">{tile().value()}</Text>
      </View>}</Each>
    </View>
    <If when={teamRuns()}>
      <View class="gap-1 px-1">
        <Text class="text-xs text-muted-foreground">{t("Estimated cost", "估算费用")}</Text>
        <Text class="text-lg font-semibold text-foreground">{costLabel(total().cost)}</Text>
        <If when={total().cost}>{(cost) => <CostCoverage cost={cost()} t={t} />}</If>
        <Text class="text-xs text-muted-foreground">{t(
          `Cache reads reported for ${formatCount(total().cache_reported_calls ?? 0)} calls`,
          `${formatCount(total().cache_reported_calls ?? 0)} 次调用报告了缓存读取量`,
        )}</Text>
      </View>
    </If>
    <View class="gap-2">
      <Text class="text-sm font-semibold text-foreground">{t("Token Breakdown", "Token 明细")}</Text>
      <Each of={TOKEN_CATEGORIES} key={(category) => category.key}>{(category) => {
        const count = () => total()[category().key];
        const percent = () => percentOf(count(), tokenSum());
        const reasoningDetail = () => teamRuns() && category().key === "reasoning_tokens";
        return <View class="gap-1">
          <Text class="text-xs text-muted-foreground">{reasoningDetail()
            ? `${t("Reasoning within output", "输出中的推理")} · ${formatCount(count())}`
            : `${t(category().title, category().zh)} · ${formatCount(count())} (${Math.round(percent())}%)`}</Text>
          <If when={!reasoningDetail()}>
            <UsageMeter value={percent()} color={category().color} label={t(
              `${category().title} share of reported token categories`, `${category().zh}在报告的 Token 类别中的占比`,
            )} />
          </If>
        </View>;
      }}</Each>
    </View>
    <If when={props.report.per_agent.length > 0} else={<Text class="text-sm text-muted-foreground">
      {t("No agent usage recorded.", "没有 Agent 用量记录。")}
    </Text>}>
      <AgentUsage agents={props.report.per_agent} t={t} />
    </If>
    <If when={teamRuns() && (props.report.by_model?.length ?? 0) > 0}>
      <View class="gap-2">
        <Text class="text-sm font-semibold text-foreground">{t("By provider and model", "按提供方和模型统计")}</Text>
        <Each of={props.report.by_model ?? []} key={(row) => JSON.stringify([row.provider, row.dispatched_model, row.reported_model])}>{(row) =>
          <View class={`gap-1 border-b ${PANEL_DIVIDER} py-2`}>
            <Text class="text-sm font-medium text-foreground">{row().provider} · {row().reported_model ?? row().dispatched_model ?? "—"}</Text>
            <If when={row().reported_model || row().dispatched_model}>
              <Text class="text-xs text-muted-foreground">{row().reported_model
                ? t("Reported model", "上游报告模型")
                : t("Dispatched model", "实际请求模型")}</Text>
            </If>
            <If when={row().reported_model && row().dispatched_model && row().reported_model !== row().dispatched_model}>
              <Text class="text-xs text-muted-foreground">{t("Dispatched model", "实际请求模型")} · {row().dispatched_model}</Text>
            </If>
            <Text class="text-xs text-muted-foreground">{t("Calls", "调用")} · {formatCount(row().totals.call_count)}</Text>
            <Text class="text-xs text-muted-foreground">{t("Tokens", "Token")} · {row().totals.context_tokens == null ? "—" : formatCount(row().totals.context_tokens!)}</Text>
            <Text class="text-xs text-foreground">{t("Estimated cost", "估算费用")} · {costLabel(row().totals.cost)}</Text>
            <If when={row().totals.cost}>{(cost) => <CostCoverage cost={cost()} t={t} />}</If>
          </View>}
        </Each>
      </View>
    </If>
  </View>;
}

export function UsageMetrics(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const t: Translate = (en, zh) => props.chinese?.() ? zh : en;
  const lanes = signal<Lane[] | null>(null);
  const run = signal<RunMetrics | null>(null);
  const laneError = signal<"permission" | "unavailable" | null>(null);
  const runError = signal(false);
  const loading = signal(false);
  const teams = signal<Team[]>([]);
  const selected = signal<string | null>(null);
  const mode = signal<UsageMode>("member_history");
  const period = signal<Period>("all");
  const usage = signal<TeamUsage | null>(null);
  const teamError = signal<"directory" | "report" | "empty" | null>(null);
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
    const requestMode = mode();
    const requestPeriod = period();
    const until = Math.floor(Date.now() / 1000);
    const bounds = requestMode === "team_runs" && requestPeriod !== "all"
      ? { since: until - Number(requestPeriod) * 86400, until }
      : {};
    try {
      const result = await sdk.invoke("teams.usage", {
        team_id: id,
        ...(requestMode === "team_runs" ? { mode: requestMode, ...bounds } : {}),
      }) as TeamUsage;
      if (!current() || revision !== selectionRevision) return;
      if (result?.team_id !== id || !result.total || !Array.isArray(result.per_agent)
        || (result.mode ?? "member_history") !== requestMode
        || (requestMode === "team_runs" && !Array.isArray(result.by_model))) throw new Error();
      usage.set(result);
    } catch {
      if (!current() || revision !== selectionRevision) return;
      usage.set(null);
      teamError.set("report");
    }
  }

  function changeReport(next: UsageMode, range: Period) {
    if (next === mode() && range === period()) return;
    mode.set(next);
    period.set(range);
    usage.set(null);
    const id = selected();
    if (id) void readTeam(id);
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
        teamError.set("directory");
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
      teamError.set("empty");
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
      laneError.set(error instanceof RpcError && error.code === -32000 ? "permission" : "unavailable");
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
      <PanelHeader title={t("Usage & Saturation", "用量与饱和度")}>
        <PanelAction onPress={() => void refresh()} disabled={loading()}><Text>{t("Refresh usage", "刷新用量")}</Text></PanelAction>
      </PanelHeader>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-4 pb-3">
          <Text class="text-sm text-muted-foreground">{t(
            "Live gateway lane occupancy and per-team token usage from execution traces and lane semaphores.",
            "查看 Gateway 通道实时占用和各团队 Token 用量，数据来自执行轨迹和通道信号量。",
          )}</Text>
          <If when={loading()}><Text class="text-sm text-muted-foreground">{t("Checking usage…", "正在读取用量…")}</Text></If>

          <UsageSection title={t("Gateway Lane Saturation", "Gateway 通道饱和度")}>
            <If when={laneError()}>{(error) => <Text class="text-sm text-muted-foreground">{error() === "permission"
              ? t("Lane metrics require administrator permission.", "通道指标需要管理员权限。")
              : t("Lane metrics are unavailable.", "通道指标不可用。")}</Text>}</If>
            <If when={lanes()?.length === 0}><Text class="text-sm text-muted-foreground">{t("No lanes reported.", "未报告通道。")}</Text></If>
            <View class="flex-row flex-wrap gap-2">
              <Each of={lanes() ?? []} key={(lane) => lane.lane}>{(lane) => {
                const used = () => Math.max(0, lane().shared_total - lane().shared_available);
                const reserve = () => lane().desktop_total;
                const reserveAvailable = () => lane().desktop_available;
                const reserveUsed = () => Math.max(0, (reserve() ?? 0) - (reserveAvailable() ?? 0));
                return <View class={`min-w-48 grow gap-2 ${PANEL_CARD} p-3`}>
                  <Text class="text-sm font-semibold text-foreground">{lane().lane}</Text>
                  <Occupancy used={used()} capacity={lane().shared_total} saturation
                    label={t(`${lane().lane} shared occupancy`, `${lane().lane} 共享槽位占用率`)}
                    reading={`${t("Shared", "共享")} · ${used()} / ${lane().shared_total}`} />
                  <If when={reserve() != null && reserveAvailable() != null}>
                    <Text class="text-xs text-muted-foreground">{t("Desktop reserve", "桌面保留")} · {reserveUsed()} / {reserve()}</Text>
                  </If>
                </View>;
              }}</Each>
            </View>
          </UsageSection>

          <UsageSection title={t("Run-Slot Concurrency", "运行槽位并发")}>
            <If when={runError()}><Text class="text-sm text-muted-foreground">{t("Run metrics are unavailable.", "运行指标不可用。")}</Text></If>
            <If when={run()}>{(metrics) => {
              const slots = () => metrics().run_concurrency;
              const agents = () => slots().per_agent;
              const cap = () => slots().per_agent_cap;
              const queue = () => metrics().busy_queue;
              const reading = (used: number, capacity: number) => t(`${used} / ${capacity} slots in use`, `已占用 ${used} / ${capacity} 个槽位`);
              return <View class={`${PANEL_CARD} gap-2 p-3`}>
                <If when={slots().global_total > 0} else={<Text class="text-sm text-muted-foreground">
                  {t("This Gateway does not report run-slot limits.", "此 Gateway 未报告运行槽位上限。")}
                </Text>}>
                  <Text class="text-sm font-medium text-foreground">{t("Global run slots", "全局运行槽位")}</Text>
                  <Occupancy used={slots().global_in_use} capacity={slots().global_total} saturation
                    label={t("Run slot occupancy", "运行槽位占用率")} reading={reading(slots().global_in_use, slots().global_total)} />
                </If>
                <If when={slots().waiting > 0}>
                  <Text class="self-start rounded-(--radius) bg-amber-500/15 px-2 py-1 text-sm text-foreground">{t(
                    `${slots().waiting} waiting for a slot`, `${slots().waiting} 个运行等待槽位`,
                  )}</Text>
                </If>
                <If when={queue()}>{(backlog) => <If when={backlog().total_waiting > 0}>
                  <View class={`gap-1 border-t ${PANEL_DIVIDER} pt-2`}>
                    <Text class="text-sm font-semibold text-foreground">{t(`Queued messages · ${backlog().total_waiting}`, `排队的消息 · ${backlog().total_waiting}`)}</Text>
                    <Text class="text-xs text-muted-foreground">{t("Per-session backlog", "各会话积压")}</Text>
                    <Each of={backlog().per_session ?? []} key={(session) => session.session_key}>{(session) =>
                      <Button class="justify-start rounded p-1 active:bg-muted"
                        accessibilityLabel={t(`Show ${session().session_key} in Sessions`, `在会话中打开 ${session().session_key}`)}
                        onPress={() => sessionsHidden.set(!sdk.navigate("aleph:sessions", { session_key: session().session_key }))}>
                        <Text class="text-sm text-foreground">{t(`${session().session_key} · ${session().depth} waiting`, `${session().session_key} · ${session().depth} 条等待`)}</Text>
                      </Button>}
                    </Each>
                    <If when={sessionsHidden()}><Text class="text-sm text-destructive">{t(
                      "Sessions is hidden. Show it in Settings to open this conversation.", "会话页已隐藏，请在设置中显示会话页后再打开。",
                    )}</Text></If>
                  </View>
                </If>}</If>
                <If when={agents()}>{(rows) => <View class={`gap-2 border-t ${PANEL_DIVIDER} pt-2`}>
                  <If when={rows().length > 0} else={<Text class="text-sm text-muted-foreground">{t("No runs in flight.", "当前没有运行中的任务。")}</Text>}>
                    <Text class="text-sm font-medium text-foreground">{t("Per-agent run slots", "各 Agent 运行槽位")}</Text>
                    <Each of={rows()} key={(agent) => agent.agent_id}>{(agent) => <View class="gap-1">
                      <Text class="text-sm text-foreground">{agent().agent_id}</Text>
                      <Occupancy used={agent().in_use} capacity={cap()} label={t(
                        `${agent().agent_id} run slot occupancy`, `${agent().agent_id} 运行槽位占用率`,
                      )} reading={reading(agent().in_use, cap())} />
                    </View>}</Each>
                  </If>
                </View>}</If>
              </View>;
            }}</If>
          </UsageSection>

          <UsageSection title={t("Per-Team Token Usage", "各团队 Token 用量")}
            action={<If when={teams().length > 0}>
              <View class="flex-row flex-wrap gap-2">
                <View class="min-w-40 max-w-80">
                  <SettingsSelect label={t("Team", "团队")} placeholder={t("Select a team…", "选择团队…")}
                    value={selected()} items={teams().map(({ id, name }) => ({ value: id, title: name }))}
                    disabled={false} onChange={(id) => { if (id !== null && id !== selected()) void readTeam(id); }} />
                </View>
                <View class="min-w-40">
                  <SettingsSelect label={t("Usage scope", "用量范围")} placeholder={t("Usage scope", "用量范围")}
                    value={mode()} items={[
                      { value: "member_history", title: t("Member history", "成员历史") },
                      { value: "team_runs", title: t("Team runs", "团队运行") },
                    ]} disabled={false} onChange={(value) => {
                      if (value === "member_history" || value === "team_runs") changeReport(value, period());
                    }} />
                </View>
                <If when={mode() === "team_runs"}>
                  <View class="min-w-36">
                    <SettingsSelect label={t("Time range", "时间范围")} placeholder={t("Time range", "时间范围")}
                      value={period()} items={[
                        { value: "all", title: t("All time", "全部时间") },
                        { value: "7", title: t("Last 7 days", "最近 7 天") },
                        { value: "30", title: t("Last 30 days", "最近 30 天") },
                      ]} disabled={false} onChange={(value) => {
                        if (value === "all" || value === "7" || value === "30") changeReport("team_runs", value);
                      }} />
                  </View>
                </If>
              </View>
            </If>}>
            <If when={teamError()}>{(error) => <Text class="text-sm text-muted-foreground">{{
              directory: t("Team directory is unavailable.", "团队列表不可用。"),
              report: t("Team usage is unavailable.", "团队用量不可用。"),
              empty: t("No visible teams.", "没有可见的团队。"),
            }[error()]}</Text>}</If>
            <If when={selected() && !usage() && !teamError()}>
              <Text class="text-sm text-muted-foreground">{t("Loading team usage…", "正在读取团队用量…")}</Text>
            </If>
            <If when={usage()}>{(report) => <TeamReport report={report()} t={t} />}</If>
          </UsageSection>
        </View>
      </Scroll>
    </View>
  );
}
