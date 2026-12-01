import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type HeartbeatTask = {
  id: string;
  name: string;
  agent_id: string;
  enabled: boolean;
  interval_ms: number;
  probe: { tool_name: string };
  state: { next_due_ms?: number | null; consecutive_errors: number };
};

type HeartbeatRun = {
  id: string;
  created_at: number;
  trigger_source: string;
  l1_status: string;
  l2_status?: string | null;
  delivery_status?: string | null;
  error?: string | null;
};

export function Heartbeat(props: { sdk: PanelSdk; onClose: () => void }) {
  const { sdk } = props;
  const tasks = signal<HeartbeatTask[]>([]);
  const selected = signal<string | null>(null);
  const task = signal<HeartbeatTask | null>(null);
  const runs = signal<HeartbeatRun[]>([]);
  const loading = signal(false);
  const historyLoading = signal(false);
  const loadError = signal(false);
  const historyError = signal(false);
  let mounted = true;
  let listRequest = 0;
  let historyRequest = 0;
  const active = () => mounted && sdk.active();
  cleanup(() => { mounted = false; });

  async function openTask(id: string) {
    const request = ++historyRequest;
    selected.set(id);
    task.set(null);
    runs.set([]);
    historyError.set(false);
    historyLoading.set(true);
    try {
      const [detail, history] = await Promise.all([
        sdk.invoke("heartbeat.get", { task_id: id }),
        sdk.invoke("heartbeat.runs", { task_id: id, limit: 20 }),
      ]) as [{ task?: HeartbeatTask } | null, { runs?: HeartbeatRun[] } | null];
      if (!active() || request !== historyRequest) return;
      if (detail?.task?.id !== id || !Array.isArray(history?.runs)) throw new Error();
      task.set(detail.task);
      runs.set(history.runs);
    } catch {
      if (active() && request === historyRequest) historyError.set(true);
    } finally {
      if (active() && request === historyRequest) historyLoading.set(false);
    }
  }

  async function refresh() {
    const request = ++listRequest;
    loading.set(true);
    loadError.set(false);
    try {
      const reply = await sdk.invoke("heartbeat.list") as { tasks?: HeartbeatTask[] } | null;
      if (!active() || request !== listRequest) return;
      if (!Array.isArray(reply?.tasks)) throw new Error();
      tasks.set(reply.tasks);
      const id = selected();
      if (id && reply.tasks.some((entry) => entry.id === id)) {
        void openTask(id);
      } else {
        ++historyRequest;
        selected.set(null);
        task.set(null);
        runs.set([]);
        historyLoading.set(false);
        historyError.set(false);
      }
    } catch {
      if (active() && request === listRequest) loadError.set(true);
    } finally {
      if (active() && request === listRequest) loading.set(false);
    }
  }

  void refresh();

  return (
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3 p-4">
        <View class="flex-row flex-wrap items-center gap-2">
          <Text class="text-lg font-semibold">Heartbeat</Text>
          <Button disabled={loading()} onPress={() => void refresh()}><Text>Refresh</Text></Button>
          <Button onPress={props.onClose}><Text>Back to Dashboard</Text></Button>
        </View>
        <If when={loading()}><Text>Loading Heartbeat tasks…</Text></If>
        <If when={loadError()}><Text class="text-destructive">Could not load Heartbeat tasks.</Text></If>
        <If when={!loading() && !loadError() && tasks().length === 0}><Text>No Heartbeat tasks.</Text></If>
        <Each of={tasks()} key={(entry) => entry.id}>
          {(entry) => (
            <Button accessibilityLabel={`Open Heartbeat task ${entry().name}`} onPress={() => void openTask(entry().id)}>
              <Text>{entry().name} · {entry().enabled ? "Enabled" : "Disabled"}</Text>
            </Button>
          )}
        </Each>
        <If when={historyLoading()}><Text>Loading task and run history…</Text></If>
        <If when={historyError()}><Text class="text-destructive">Could not load this task and its run history.</Text></If>
        <If when={task()}>
          {(entry) => (
            <View class="gap-2 rounded-lg border border-border p-3">
              <Text class="font-semibold">{entry().name}</Text>
              <Text>Agent {entry().agent_id} · {entry().enabled ? "Enabled" : "Disabled"}</Text>
              <Text>Probe {entry().probe.tool_name} · Every {entry().interval_ms / 1000} seconds</Text>
              <If when={entry().state.next_due_ms != null}>
                <Text>Next run {new Date(entry().state.next_due_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.consecutive_errors > 0}>
                <Text>{entry().state.consecutive_errors} consecutive errors</Text>
              </If>
              <Text class="font-medium">Run history</Text>
              <If when={runs().length === 0}><Text>No runs recorded.</Text></If>
              <Each of={runs()} key={(run) => run.id}>
                {(run) => (
                  <View class="gap-1 border-t border-border py-2">
                    <Text>{new Date(run().created_at).toLocaleString()} · {run().trigger_source}</Text>
                    <Text>Probe {run().l1_status}{run().l2_status ? ` · Agent ${run().l2_status}` : ""}</Text>
                    <If when={run().delivery_status}>{(status) => <Text>Delivery {status()}</Text>}</If>
                    <If when={run().error}>{(error) => <Text class="text-destructive">{error()}</Text>}</If>
                  </View>
                )}
              </Each>
            </View>
          )}
        </If>
      </View>
    </Scroll>
  );
}
