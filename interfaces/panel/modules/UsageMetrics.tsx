import type { Translator } from "../i18n";
import { cleanup, computed, Scroll, signal, Text, View, type JSX } from "nsh";
import { Progress } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";
import {
  NavigationRow, PANEL_DIVIDER, PANEL_PAGE_BODY, PanelAction, PanelEmpty, PanelHeader, PanelSection, PanelSelect, PanelStatus,
} from "../ui";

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
    per_group_cap?: number;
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

const RUN_SLOT_EVENTS = new Set(["stream.run_accepted", "stream.run_complete", "stream.run_error"]);
const TOKEN_CATEGORIES = [
  { key: "input_tokens", title: (t: Translator) => t("usage.panel.input"), color: "bg-primary" },
  { key: "output_tokens", title: (t: Translator) => t("usage.panel.output"), color: "bg-emerald-600" },
  { key: "cache_read_tokens", title: (t: Translator) => t("usage.panel.cache_read"), color: "bg-sky-600" },
  { key: "cache_creation_tokens", title: (t: Translator) => t("usage.panel.cache_creation"), color: "bg-amber-500" },
  { key: "reasoning_tokens", title: (t: Translator) => t("usage.panel.reasoning"), color: "bg-primary/60" },
] as const;
const AGENT_COLUMNS = [{ key: "call_count", title: (t: Translator) => t("usage.panel.calls") }, ...TOKEN_CATEGORIES] as const;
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

function AgentUsage(props: { agents: TeamUsage["per_agent"]; t: Translator }) {
  const { t } = props;
  const width = signal(0);
  const table = () => width() >= 580;
  const title = () => t("usage.panel.per_agent_breakdown");
  return <View class="gap-2" onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <Text class="text-sm font-semibold text-foreground">{title()}</Text>
    <View role={table() ? "table" : "group"} accessibilityLabel={title()}>
      <If when={table()}>
        <View class={`flex-row gap-2 border-b ${PANEL_DIVIDER} py-2`} role="row">
          <Text class="w-32 text-xs font-medium text-muted-foreground" role="columnheader">{t("usage.panel.agent")}</Text>
          <Each of={AGENT_COLUMNS} key={(column) => column.key}>{(column) => <Text
            class={`${TABLE_CELL} font-medium text-muted-foreground`} role="columnheader">{column().title(t)}</Text>}</Each>
        </View>
      </If>
      <Each of={props.agents} key={(agent) => agent.agent_id}>{(agent) => <View
        class={`${table() ? "flex-row items-start" : "flex-col"} gap-2 border-b ${PANEL_DIVIDER} py-2`}
        role={table() ? "row" : "group"}>
        <Text class={`${table() ? "w-32" : "w-full"} text-sm font-medium text-foreground`}
          role={table() ? "cell" : "text"}>{agent().agent_id}</Text>
        <Each of={AGENT_COLUMNS} key={(column) => column.key}>{(column) => <View
          class={table() ? "min-w-0 flex-1" : "flex-row items-center justify-between gap-2"} role={table() ? "cell" : "group"}>
          <If when={!table()}><Text class="text-xs text-muted-foreground">{column().title(t)}</Text></If>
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

function CostCoverage(props: { cost: UsageCost; t: Translator }) {
  const { t } = props;
  const counts = () => {
    const { complete_calls, partial_calls, unpriced_calls } = props.cost;
    return [
      t("usage.panel.value1_priced", { value1: String(formatCount(complete_calls)) }),
      t("usage.panel.value1_partially_priced", { value1: String(formatCount(partial_calls)) }),
      t("usage.panel.value1_unpriced", { value1: String(formatCount(unpriced_calls)) }),
    ].join(" · ");
  };
  const tariffs = () => {
    const basis = props.cost.rate_basis;
    if (!basis) return "";
    const rows = [
      [basis.configured, t("usage.panel.configured_tariff")],
      [basis.direct, t("usage.panel.provider_tariff")],
      [basis.vendor_inferred, t("usage.panel.vendor_reference")],
    ] as const;
    return rows.filter(([count]) => count > 0).map(([count, label]) => `${label} ${formatCount(count)}`).join(" · ");
  };
  return <View class="gap-1">
    <Text class="text-xs text-muted-foreground">{counts()}</Text>
    <If when={tariffs()}><Text class="text-xs text-muted-foreground">{tariffs()}</Text></If>
  </View>;
}

function TeamReport(props: { report: TeamUsage; t: Translator }) {
  const { t } = props;
  const total = () => props.report.total;
  const teamRuns = () => props.report.mode === "team_runs";
  const tokenSum = computed(() => teamRuns() ? total().context_tokens ?? 0
    : TOKEN_CATEGORIES.reduce((sum, category) => sum + total()[category.key], 0));
  const tiles = [
    { key: "calls", title: (t: Translator) => t("usage.panel.calls_total"), value: () => formatCount(total().call_count) },
    { key: "input", title: (t: Translator) => t("usage.panel.input_tokens"), value: () => formatCount(total().input_tokens) },
    { key: "output", title: (t: Translator) => t("usage.panel.output_tokens"), value: () => formatCount(total().output_tokens) },
    { key: "members", title: (t: Translator) => t("usage.panel.members"), value: () => formatCount(props.report.member_count) },
    { key: "hit", title: (t: Translator) => t("usage.panel.cache_hit_rate"), value: () => {
      const ratio = total().cache_hit_ratio;
      return ratio == null ? "—" : `${Math.round(ratio * 100)}%`;
    } },
  ];
  return <PanelSection gap="gap-3">
    <View class="flex-row flex-wrap gap-2">
      <Each of={tiles} key={(tile) => tile.key}>{(tile) => <View class="min-w-24 grow gap-1 px-1 py-1">
        <Text class="text-xs text-muted-foreground">{tile().title(t)}</Text>
        <Text class="text-lg font-semibold tabular-nums text-foreground">{tile().value()}</Text>
      </View>}</Each>
    </View>
    <If when={teamRuns()}>
      <View class="gap-1 px-1">
        <Text class="text-xs text-muted-foreground">{t("usage.panel.estimated_cost")}</Text>
        <Text class="text-lg font-semibold text-foreground">{costLabel(total().cost)}</Text>
        <If when={total().cost}>{(cost) => <CostCoverage cost={cost()} t={t} />}</If>
        <Text class="text-xs text-muted-foreground">{t("usage.panel.cache_read_calls", { count: total().cache_reported_calls ?? 0 })}</Text>
      </View>
    </If>
    <View class="gap-2">
      <Text class="text-sm font-semibold text-foreground">{t("usage.panel.token_breakdown")}</Text>
      <Each of={TOKEN_CATEGORIES} key={(category) => category.key}>{(category) => {
        const count = () => total()[category().key];
        const percent = () => percentOf(count(), tokenSum());
        const reasoningDetail = () => teamRuns() && category().key === "reasoning_tokens";
        return <View class="gap-1">
          <Text class="text-xs tabular-nums text-muted-foreground">{reasoningDetail()
            ? `${t("usage.panel.reasoning_within_output")} · ${formatCount(count())}`
            : `${category().title(t)} · ${formatCount(count())} (${Math.round(percent())}%)`}</Text>
          <If when={!reasoningDetail()}>
            <UsageMeter value={percent()} color={category().color} label={t("usage.panel.value1_share_of_reported_token_categories", { value1: String(category().title(t)) })} />
          </If>
        </View>;
      }}</Each>
    </View>
    <If when={props.report.per_agent.length > 0} else={<PanelEmpty text={t("usage.panel.no_agent_usage_recorded")} />}>
      <AgentUsage agents={props.report.per_agent} t={t} />
    </If>
    <If when={teamRuns() && (props.report.by_model?.length ?? 0) > 0}>
      <View class="gap-2">
        <Text class="text-sm font-semibold text-foreground">{t("usage.panel.by_provider_and_model")}</Text>
        <Each of={props.report.by_model ?? []} key={(row) => JSON.stringify([row.provider, row.dispatched_model, row.reported_model])}>{(row) =>
          <View class={`gap-1 border-b ${PANEL_DIVIDER} py-2`}>
            <Text class="text-sm font-medium text-foreground">{row().provider} · {row().reported_model ?? row().dispatched_model ?? "—"}</Text>
            <If when={row().reported_model || row().dispatched_model}>
              <Text class="text-xs text-muted-foreground">{row().reported_model
                ? t("usage.panel.reported_model")
                : t("usage.panel.dispatched_model")}</Text>
            </If>
            <If when={row().reported_model && row().dispatched_model && row().reported_model !== row().dispatched_model}>
              <Text class="text-xs text-muted-foreground">{t("usage.panel.dispatched_model")} · {row().dispatched_model}</Text>
            </If>
            <Text class="text-xs text-muted-foreground">{t("usage.panel.calls")} · {formatCount(row().totals.call_count)}</Text>
            <Text class="text-xs text-muted-foreground">{t("usage.panel.tokens")} · {row().totals.context_tokens == null ? "—" : formatCount(row().totals.context_tokens!)}</Text>
            <Text class="text-xs text-foreground">{t("usage.panel.estimated_cost")} · {costLabel(row().totals.cost)}</Text>
            <If when={row().totals.cost}>{(cost) => <CostCoverage cost={cost()} t={t} />}</If>
          </View>}
        </Each>
      </View>
    </If>
  </PanelSection>;
}

export function UsageMetrics(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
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
      <PanelHeader title={t("usage.panel.usage_saturation")}>
        <PanelAction tone="quiet" onPress={() => void refresh()} disabled={loading()} label={t("usage.panel.refresh_usage")} />
      </PanelHeader>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-4 pb-3">
          <Text class="text-sm text-muted-foreground">{t("usage.panel.live_gateway_lane_occupancy_and_per_team_token_usage_from")}</Text>
          <If when={loading()}><PanelStatus message={t("usage.panel.checking_usage")} /></If>

          <UsageSection title={t("usage.panel.gateway_lane_saturation")}>
            <If when={laneError()}>{(error) => <Text class="text-sm text-muted-foreground">{error() === "permission"
              ? t("usage.panel.lane_metrics_require_administrator_permission")
              : t("usage.panel.lane_metrics_are_unavailable")}</Text>}</If>
            <If when={lanes()?.length === 0}><PanelEmpty text={t("usage.panel.no_lanes_reported")} /></If>
            <View class="flex-row flex-wrap gap-2">
              <Each of={lanes() ?? []} key={(lane) => lane.lane}>{(lane) => {
                const used = () => Math.max(0, lane().shared_total - lane().shared_available);
                const reserve = () => lane().desktop_total;
                const reserveAvailable = () => lane().desktop_available;
                const reserveUsed = () => Math.max(0, (reserve() ?? 0) - (reserveAvailable() ?? 0));
                return <View class="min-w-48 grow">
                  <PanelSection>
                    <Text class="text-sm font-semibold text-foreground">{lane().lane}</Text>
                    <Occupancy used={used()} capacity={lane().shared_total} saturation
                      label={t("usage.panel.lane_shared_occupancy", { lane: String(lane().lane) })}
                      reading={`${t("usage.panel.shared")} · ${used()} / ${lane().shared_total}`} />
                    <If when={reserve() != null && reserveAvailable() != null}>
                      <Text class="text-xs tabular-nums text-muted-foreground">{t("usage.panel.desktop_reserve")} · {reserveUsed()} / {reserve()}</Text>
                    </If>
                  </PanelSection>
                </View>;
              }}</Each>
            </View>
          </UsageSection>

          <UsageSection title={t("usage.panel.run_slot_concurrency")}>
            <If when={runError()}><Text class="text-sm text-muted-foreground">{t("usage.panel.run_metrics_are_unavailable")}</Text></If>
            <If when={run()}>{(metrics) => {
              const slots = () => metrics().run_concurrency;
              const agents = () => slots().per_agent;
              const cap = () => slots().per_agent_cap;
              const queue = () => metrics().busy_queue;
              const reading = (used: number, capacity?: number) => capacity === undefined
                ? t("usage.panel.used_slots_in_use", { used: String(used) })
                : t("usage.panel.used_capacity_slots_in_use", { used: String(used), capacity: String(capacity) });
              return <PanelSection>
                <If when={slots().global_total > 0} else={<Text class="text-sm text-muted-foreground">
                  {t("usage.panel.this_gateway_does_not_report_run_slot_limits")}
                </Text>}>
                  <Text class="text-sm font-medium text-foreground">{t("usage.panel.global_run_slots")}</Text>
                  <Occupancy used={slots().global_in_use} capacity={slots().global_total} saturation
                    label={t("usage.panel.run_slot_occupancy")} reading={reading(slots().global_in_use, slots().global_total)} />
                </If>
                <If when={slots().waiting > 0}>
                  <Text class="self-start rounded-(--radius) bg-amber-500/15 px-2 py-1 text-sm text-foreground">{t("usage.panel.waiting_waiting_for_a_slot", { waiting: String(slots().waiting) })}</Text>
                </If>
                <If when={queue()}>{(backlog) => <If when={backlog().total_waiting > 0}>
                  <View class={`gap-1 border-t ${PANEL_DIVIDER} pt-2`}>
                    <Text class="text-sm font-semibold tabular-nums text-foreground">{t("usage.panel.queued_messages_total_waiting", { total_waiting: String(backlog().total_waiting) })}</Text>
                    <Text class="text-xs text-muted-foreground">{t("usage.panel.per_session_backlog")}</Text>
                    <Each of={backlog().per_session ?? []} key={(session) => session.session_key}>{(session) =>
                      <NavigationRow
                        label={t("usage.panel.show_session_key_in_sessions", { session_key: String(session().session_key) })}
                        onPress={() => sessionsHidden.set(!sdk.navigate("aleph:overview", { section: "sessions", session_key: session().session_key }))}>
                        <Text class="text-sm text-foreground">{t("usage.panel.session_key_depth_waiting", { session_key: String(session().session_key), depth: String(session().depth) })}</Text>
                      </NavigationRow>}
                    </Each>
                    <If when={sessionsHidden()}><PanelStatus error message={t("usage.panel.the_dashboard_session_directory_is_unavailable")} /></If>
                  </View>
                </If>}</If>
                <If when={agents()}>{(rows) => <View class={`gap-2 border-t ${PANEL_DIVIDER} pt-2`}>
                  <If when={rows().length > 0} else={<Text class="text-sm text-muted-foreground">{t("usage.panel.no_runs_in_flight")}</Text>}>
                    <Text class="text-sm font-medium text-foreground">{t("usage.panel.per_agent_run_slots")}</Text>
                    <Each of={rows()} key={(agent) => agent.agent_id}>{(agent) => <View class="gap-1">
                      <Text class="text-sm text-foreground">{agent().agent_id}</Text>
                      <If when={cap() > 0 && agent().in_use <= cap()} else={<Text class="text-sm text-foreground">{reading(agent().in_use)}</Text>}>
                        <Occupancy used={agent().in_use} capacity={cap()} label={t("usage.panel.agent_id_run_slot_occupancy", { agent_id: String(agent().agent_id) })} reading={reading(agent().in_use, cap())} />
                      </If>
                    </View>}</Each>
                  </If>
                </View>}</If>
              </PanelSection>;
            }}</If>
          </UsageSection>

          <UsageSection title={t("usage.panel.per_team_token_usage")}
            action={<If when={teams().length > 0}>
              <View class="flex-row flex-wrap gap-2">
                <View class="min-w-40 max-w-80">
                  <PanelSelect label={t("usage.panel.team")} placeholder={t("usage.panel.select_a_team")}
                    value={selected()} items={teams().map(({ id, name }) => ({ value: id, title: name }))}
                    disabled={false} onChange={(id) => { if (id !== null && id !== selected()) void readTeam(id); }} />
                </View>
                <View class="min-w-40">
                  <PanelSelect label={t("usage.panel.usage_scope")} placeholder={t("usage.panel.usage_scope")}
                    value={mode()} items={[
                      { value: "member_history", title: t("usage.panel.member_history") },
                      { value: "team_runs", title: t("usage.panel.team_runs") },
                    ]} disabled={false} onChange={(value) => {
                      if (value === "member_history" || value === "team_runs") changeReport(value, period());
                    }} />
                </View>
                <If when={mode() === "team_runs"}>
                  <View class="min-w-36">
                    <PanelSelect label={t("usage.panel.time_range")} placeholder={t("usage.panel.time_range")}
                      value={period()} items={[
                        { value: "all", title: t("usage.panel.all_time") },
                        { value: "7", title: t("usage.panel.last_7_days") },
                        { value: "30", title: t("usage.panel.last_30_days") },
                      ]} disabled={false} onChange={(value) => {
                        if (value === "all" || value === "7" || value === "30") changeReport("team_runs", value);
                      }} />
                  </View>
                </If>
              </View>
            </If>}>
            <If when={teamError()}>{(error) => <Text class="text-sm text-muted-foreground">{{
              directory: t("usage.panel.team_directory_is_unavailable"),
              report: t("usage.panel.team_usage_is_unavailable"),
              empty: t("usage.panel.no_visible_teams"),
            }[error()]}</Text>}</If>
            <If when={selected() && !usage() && !teamError()}>
              <PanelStatus message={t("usage.panel.loading_team_usage")} />
            </If>
            <If when={usage()}>{(report) => <TeamReport report={report()} t={t} />}</If>
          </UsageSection>
        </View>
      </Scroll>
    </View>
  );
}
