import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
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

export function UsageMetrics(props: { sdk: PanelSdk; onClose: () => void }) {
  const { sdk } = props;
  const lanes = signal<Lane[] | null>(null);
  const run = signal<RunMetrics | null>(null);
  const laneError = signal<string | null>(null);
  const runError = signal(false);
  const loading = signal(false);
  let disposed = false;
  const current = () => !disposed && sdk.active();

  async function refresh() {
    if (loading() || !current()) return;
    loading.set(true);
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
    loading.set(false);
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
        <Button onPress={props.onClose}><Text>Back to Overview</Text></Button>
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
                {(session) => <Text class="text-foreground">{session().session_key} · {session().depth} waiting</Text>}
              </Each>
            </View>}</If>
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
