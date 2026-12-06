import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Progress } from "nsh/base";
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

const TOKEN_CATEGORIES = [
  { key: "input_tokens", label: "Input" },
  { key: "output_tokens", label: "Output" },
  { key: "cache_read_tokens", label: "Cache read" },
  { key: "cache_creation_tokens", label: "Cache write" },
  { key: "reasoning_tokens", label: "Reasoning" },
] as const;

function TokenBreakdown(props: { counts: TokenCounts }) {
  const total = () => TOKEN_CATEGORIES.reduce((sum, category) => sum + props.counts[category.key], 0);
  return <View class="gap-2">
    <Text class="text-foreground">{props.counts.call_count} calls · {props.counts.input_tokens} input · {props.counts.output_tokens} output</Text>
    <Each of={TOKEN_CATEGORIES} key={(category) => category.key}>{(category) => {
      const count = () => props.counts[category().key];
      const percent = () => total() > 0 ? 100 * count() / total() : 0;
      return <View class="gap-1">
        <Text class="text-muted-foreground">{category().label} · {count().toLocaleString()} ({Math.round(percent())}%)</Text>
        <Progress value={percent()} accessibilityLabel={`${category().label} share of reported token categories`} />
      </View>;
    }}</Each>
  </View>;
}

export function UsageMetrics(props: { sdk: PanelSdk }) {
  const { sdk } = props;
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
      teamError.set("Team usage is unavailable.");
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
        teamError.set("Team directory is unavailable.");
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
      teamError.set("No visible teams.");
    }
  }

  async function refresh() {
    if (loading() || !current()) return;
    loading.set(true);
    const teamRead = refreshTeams();
    const [laneResult, runResult] = await Promise.allSettled([
      sdk.invoke("gateway.metrics.lanes"),
      sdk.invoke("gateway.metrics.run_concurrency"),
    ]);
    if (!current()) return;
    const availableLanes = laneResult.status === "fulfilled"
      ? (laneResult.value as { lanes?: Lane[] } | null)?.lanes : null;
    lanes.set(Array.isArray(availableLanes) ? availableLanes : null);
    const denied = laneResult.status === "rejected" && laneResult.reason instanceof RpcError
      && laneResult.reason.code === -32000;
    laneError.set(Array.isArray(availableLanes) ? null : denied
      ? "Lane metrics require administrator permission." : "Lane metrics are unavailable.");
    const availableRun = runResult.status === "fulfilled" ? runResult.value as RunMetrics | null : null;
    run.set(typeof availableRun?.run_concurrency?.global_total === "number" ? availableRun : null);
    runError.set(run() === null);
    await teamRead;
    if (current()) loading.set(false);
  }

  const timer = setInterval(() => void refresh(), 10000);
  cleanup(() => {
    disposed = true;
    clearInterval(timer);
  });
  void refresh();

  return (
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={() => void refresh()} disabled={loading()}><Text>Refresh usage</Text></Button>
      </View>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-3">
          <Text class="font-semibold text-foreground">Run slots</Text>
          <If when={loading()}><Text class="text-muted-foreground">Checking usage…</Text></If>
          <If when={runError()}><Text class="text-muted-foreground">Run metrics are unavailable.</Text></If>
          <If when={run()}>{(metrics) => <View class="gap-1">
            <If when={metrics().run_concurrency.global_total > 0} else={
              <Text class="text-muted-foreground">This Gateway does not report run-slot limits.</Text>
            }>
              <Text class="text-foreground">{metrics().run_concurrency.global_in_use} / {metrics().run_concurrency.global_total} slots in use</Text>
              <Text class="text-muted-foreground">{metrics().run_concurrency.waiting} waiting for a slot · {metrics().run_concurrency.per_agent_cap} slots per agent</Text>
              <Each of={metrics().run_concurrency.per_agent ?? []} key={(agent) => agent.agent_id}>
                {(agent) => <Text class="text-foreground">{agent().agent_id} · {agent().in_use} in use</Text>}
              </Each>
            </If>
            <If when={metrics().busy_queue}>{(queue) => <View class="gap-1">
              <Text class="font-semibold text-foreground">Queued messages · {queue().total_waiting}</Text>
              <Each of={queue().per_session} key={(session) => session.session_key}>
                {(session) => <Button class="justify-start rounded p-1 active:bg-muted"
                  accessibilityLabel={`Show ${session().session_key} in Sessions`}
                  onPress={() => sessionsHidden.set(!sdk.navigate("aleph:sessions", { session_key: session().session_key }))}>
                  <Text class="text-foreground">{session().session_key} · {session().depth} waiting</Text>
                </Button>}
              </Each>
              <If when={sessionsHidden()}>
                <Text class="text-destructive">Sessions is hidden. Show it in Settings to open this conversation.</Text>
              </If>
            </View>}</If>
          </View>}</If>
          <Text class="font-semibold text-foreground">Team token usage</Text>
          <View class="flex-row flex-wrap gap-2">
            <Each of={teams()} key={(team) => team.id}>{(team) =>
              <Button disabled={selected() === team().id} onPress={() => void readTeam(team().id)}><Text>{team().name}</Text></Button>
            }</Each>
          </View>
          <If when={teamError()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
          <If when={usage()}>{(report) => <View class="gap-2">
            <Text class="text-foreground">Members · {report().member_count}</Text>
            <TokenBreakdown counts={report().total} />
            <Text class="text-muted-foreground">Cache hit · {report().total.cache_hit_ratio == null ? "—" : `${Math.round(report().total.cache_hit_ratio! * 100)}%`}</Text>
            <Each of={report().per_agent} key={(agent) => agent.agent_id}>{(agent) => <View class="gap-1">
              <Text class="font-semibold text-foreground">{agent().agent_id}</Text>
              <TokenBreakdown counts={agent()} />
            </View>}</Each>
            <If when={!report().per_agent.length}><Text class="text-muted-foreground">No agent usage recorded.</Text></If>
          </View>}</If>
          <Text class="font-semibold text-foreground">Lane occupancy</Text>
          <If when={laneError()}><Text class="text-muted-foreground">{laneError()}</Text></If>
          <If when={lanes()?.length === 0}><Text class="text-muted-foreground">No lanes reported.</Text></If>
          <Each of={lanes() ?? []} key={(lane) => lane.lane}>
            {(lane) => <View class="gap-1 rounded-md border border-border p-3">
              <Text class="font-semibold text-foreground">{lane().lane}</Text>
              <Text class="text-foreground">Shared · {lane().shared_total - lane().shared_available} / {lane().shared_total}</Text>
              <If when={lane().desktop_total != null && lane().desktop_available != null}>
                <Text class="text-foreground">Desktop reserve · {(lane().desktop_total ?? 0) - (lane().desktop_available ?? 0)} / {lane().desktop_total}</Text>
              </If>
            </View>}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}
