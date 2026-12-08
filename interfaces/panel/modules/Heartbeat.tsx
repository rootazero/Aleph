import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_CONTROL } from "../shell/panelLook";
import { HOST_UNAVAILABLE, type PanelSdk, RpcError } from "../shell/sdk";
import { HeartbeatEditor, type HeartbeatTask } from "./HeartbeatEditor";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { watchScheduledChanges } from "./watchScheduledChanges";

type HeartbeatMutation = "create" | "update" | "toggle" | "wake" | "delete";
type Editor = { initial: HeartbeatTask | null };

type HeartbeatRun = {
  id: string;
  created_at: number;
  trigger_source: string;
  l1_status: string;
  l2_status?: string | null;
  delivery_status?: string | null;
  error?: string | null;
};

export function Heartbeat(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const tasks = signal<HeartbeatTask[]>([]);
  const selected = signal<string | null>(null);
  const detailOpen = signal(false);
  const task = signal<HeartbeatTask | null>(null);
  const runs = signal<HeartbeatRun[]>([]);
  const loading = signal(false);
  const historyLoading = signal(false);
  const loadError = signal(false);
  const historyError = signal(false);
  const editor = signal<Editor | null>(null);
  const deleteTarget = signal<HeartbeatTask | null>(null);
  const writing = signal(false);
  const status = signal<{ error: boolean; message: string } | null>(null);
  let mounted = true;
  let listRequest = 0;
  let historyRequest = 0;
  const active = () => mounted && sdk.active();
  cleanup(() => { mounted = false; });
  const flushChanges = watchScheduledChanges(sdk, "heartbeat.task.changed",
    () => loading() || historyLoading() || writing() || !!editor(), () => void refresh());

  function clearDetail() {
    ++historyRequest;
    selected.set(null);
    task.set(null);
    runs.set([]);
    deleteTarget.set(null);
    historyLoading.set(false);
    historyError.set(false);
    detailOpen.set(false);
  }

  async function openTask(id: string, snapshot?: HeartbeatTask) {
    const request = ++historyRequest;
    if (selected() !== id) {
      task.set(null);
      runs.set([]);
    }
    selected.set(id);
    historyError.set(false);
    historyLoading.set(true);
    try {
      const [detail, history] = await Promise.all([
        snapshot ? Promise.resolve({ task: snapshot }) : sdk.invoke("heartbeat.get", { task_id: id }),
        sdk.invoke("heartbeat.runs", { task_id: id, limit: 20 }),
      ]) as [{ task?: HeartbeatTask } | null, { runs?: HeartbeatRun[] } | null];
      if (!active() || request !== historyRequest) return;
      if (detail?.task?.id !== id || !Array.isArray(history?.runs)) throw new Error();
      task.set(detail.task);
      runs.set(history.runs);
    } catch (failure) {
      if (!active() || request !== historyRequest) return;
      if (failure instanceof RpcError && failure.code === -32000) {
        tasks.set([]);
        clearDetail();
        loadError.set(true);
      } else {
        runs.set([]);
        historyError.set(true);
      }
    } finally {
      if (active() && request === historyRequest) historyLoading.set(false);
      flushChanges();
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
      const snapshot = reply.tasks.find((entry) => entry.id === selected());
      if (snapshot) await openTask(snapshot.id, snapshot);
      else clearDetail();
    } catch {
      if (!active() || request !== listRequest) return;
      tasks.set([]);
      clearDetail();
      loadError.set(true);
    } finally {
      if (active() && request === listRequest) loading.set(false);
      flushChanges();
    }
  }

  function showEditor(initial: HeartbeatTask | null) {
    if (writing() || editor()) return;
    deleteTarget.set(null);
    status.set(null);
    detailOpen.set(true);
    editor.set({ initial });
  }

  async function mutate(action: HeartbeatMutation, payload: Record<string, unknown>) {
    if (!active() || writing()) return;
    writing.set(true);
    status.set(null);
    try {
      const reply = await sdk.invoke(`heartbeat.${action}`, payload) as {
        task?: HeartbeatTask; deleted?: string; task_id?: string; enabled?: boolean; triggered?: string; status?: string;
      } | null;
      if (!active()) return;
      const id = payload.task_id;
      const acknowledged = action === "create" ? !!reply?.task?.id
        : action === "update" ? reply?.task?.id === id
        : action === "delete" ? reply?.deleted === id
        : action === "wake" ? reply?.triggered === id && reply?.status === "queued"
        : reply?.task_id === id && reply?.enabled === payload.enabled;
      if (!acknowledged) {
        status.set({ error: true, message: "Could not confirm the Heartbeat operation. Refresh before retrying." });
        return;
      }
      if (action === "create") selected.set(reply?.task?.id ?? null);
      if (action === "create" || action === "update") editor.set(null);
      if (action === "delete") deleteTarget.set(null);
      status.set({ error: false, message: action === "wake" ? "Run requested." : "Heartbeat task updated." });
      await refresh();
    } catch (failure) {
      if (!active()) return;
      const code = failure instanceof RpcError ? failure.code : null;
      const message = code === -32000 ? "Heartbeat management requires operator access."
        : code === HOST_UNAVAILABLE ? "The result is unknown. Refresh Heartbeat tasks before retrying."
        : "The Heartbeat operation failed. Check the task details and try again.";
      status.set({ error: true, message });
    } finally {
      if (active()) writing.set(false);
      flushChanges();
    }
  }

  void refresh();

  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen() && (!!selected() || !!editor())} chinese={props.chinese?.()}
      editing={!!editor()} onBack={() => { deleteTarget.set(null); detailOpen.set(false); }}
      feedback={<If when={status()}>{(feedback) =>
        <Text class={`px-4 py-2 ${feedback().error ? "text-destructive" : "text-foreground"}`}>{feedback().message}</Text>}
      </If>}
      list={<View class="gap-2 p-3">
        <Text class="font-semibold text-foreground">Heartbeat</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} disabled={loading() || writing() || !!editor()} onPress={() => void refresh()}><Text>Refresh</Text></Button>
          <Button class={PANEL_CONTROL} disabled={writing() || !!editor()} onPress={() => showEditor(null)}><Text>New task</Text></Button>
        </View>
        <If when={loading()}><Text>Loading Heartbeat tasks…</Text></If>
        <If when={loadError()}><Text class="text-destructive">Could not load Heartbeat tasks.</Text></If>
        <If when={!loading() && !loadError() && tasks().length === 0}><Text>No Heartbeat tasks.</Text></If>
        <Each of={tasks()} key={(entry) => entry.id}>
          {(entry) => <NavigationRow label={`Open Heartbeat task ${entry().name}`} selected={selected() === entry().id}
            disabled={writing() || !!editor()} onPress={() => {
              detailOpen.set(true);
              deleteTarget.set(null);
              if (selected() !== entry().id || historyError() || !task()) void openTask(entry().id);
            }}>
            <Text class="min-w-0 flex-1 text-sm">{entry().name} · {entry().enabled ? "Enabled" : "Disabled"}</Text>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
        <If when={editor()} else={<>
          <If when={!selected()}><Text class="text-muted-foreground">Select a Heartbeat task.</Text></If>
        <If when={deleteTarget()}>
          {(target) => <View class="gap-2 rounded-lg border border-border p-3">
            <Text>Delete {target().name}?</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={writing()} onPress={() => void mutate("delete", { task_id: target().id })}><Text>Confirm delete</Text></Button>
              <Button disabled={writing()} onPress={() => deleteTarget.set(null)}><Text>Cancel</Text></Button>
            </View>
          </View>}
        </If>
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
              <View class="flex-row flex-wrap gap-2">
                <Button disabled={writing() || !!editor()} onPress={() => showEditor(entry())}><Text>Edit task</Text></Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("toggle", { task_id: entry().id, enabled: !entry().enabled })}>
                  <Text>{entry().enabled ? "Disable task" : "Enable task"}</Text>
                </Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("wake", { task_id: entry().id })}><Text>Run now</Text></Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => { status.set(null); deleteTarget.set(entry()); }}><Text>Delete task</Text></Button>
              </View>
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
        </>}>
          {(form) => <HeartbeatEditor initial={form().initial} pending={writing}
            onCancel={() => { editor.set(null); flushChanges(); }} onSave={(payload) => {
              const initial = form().initial;
              if (initial) void mutate("update", { task_id: initial.id, ...payload });
              else void mutate("create", payload);
            }} />}
        </If>
      </View></Scroll>} />
  );
}
