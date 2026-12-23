import { type Translator, type MessageRef } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelDialog, PanelEmpty, PanelSection, PanelStatus } from "../ui";
import { HOST_UNAVAILABLE, type PanelSdk, RpcError } from "../shell/sdk";
import { HeartbeatEditor, type HeartbeatTask } from "./HeartbeatEditor";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { taskDeliveryLabel, taskTriggerLabel } from "./scheduledTaskLabels";
import { watchScheduledChanges } from "./watchScheduledChanges";

type HeartbeatMutation = "create" | "update" | "toggle" | "wake" | "delete";
type Editor = { initial: HeartbeatTask | null };

type HeartbeatRun = {
  id: string;
  created_at: number;
  started_at?: number | null;
  ended_at?: number | null;
  l1_duration_ms?: number | null;
  l2_duration_ms?: number | null;
  trigger_source: string;
  l1_status: string;
  l2_status?: string | null;
  delivery_status?: string | null;
  error?: string | null;
};

export function Heartbeat(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const stateLabel = (entry: HeartbeatTask) => entry.state.running_at_ms != null ? t("tasks.panel.running")
    : entry.enabled ? t("tasks.panel.enabled") : t("tasks.panel.disabled");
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
  const status = signal<{ error: boolean; message: MessageRef } | null>(null);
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
      if (!active() || request !== listRequest) return null;
      if (!Array.isArray(reply?.tasks)) throw new Error();
      tasks.set(reply.tasks);
      const snapshot = reply.tasks.find((entry) => entry.id === selected());
      if (snapshot) await openTask(snapshot.id, snapshot);
      else clearDetail();
      return active() && request === listRequest && !loadError() ? reply.tasks : null;
    } catch {
      if (!active() || request !== listRequest) return null;
      tasks.set([]);
      clearDetail();
      loadError.set(true);
      return null;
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
        status.set({ error: true, message: { key: "tasks.panel.could_not_confirm_the_heartbeat_operation_refresh_before_retrying", args: undefined } });
        return;
      }
      const receipt = reply?.task;
      if (action === "create") selected.set(receipt?.id ?? null);
      if (action === "create" || action === "update") editor.set(null);
      if (action === "delete") deleteTarget.set(null);
      const inventory = await refresh();
      if (!active()) return;
      const saved = inventory?.find((entry) => entry.id === (receipt?.id ?? id));
      const confirmed = action === "wake" || (inventory !== null && (
        action === "delete" ? !saved : action === "toggle" ? saved?.enabled === payload.enabled
          : !!receipt && !!saved && saved.name === receipt.name && saved.agent_id === receipt.agent_id
            && saved.interval_ms === receipt.interval_ms && JSON.stringify(saved.probe) === JSON.stringify(receipt.probe)
      ));
      status.set(confirmed
        ? { error: false, message: action === "wake" ? { key: "tasks.panel.run_requested", args: undefined } : { key: "tasks.panel.heartbeat_task_updated", args: undefined } }
        : { error: true, message: { key: "tasks.panel.the_gateway_accepted_the_heartbeat_operation_but_the_task_could", args: undefined } });
    } catch (failure) {
      if (!active()) return;
      const code = failure instanceof RpcError ? failure.code : null;
      const message: MessageRef = code === -32000 ? { key: "tasks.panel.heartbeat_management_requires_operator_access", args: undefined }
        : code === HOST_UNAVAILABLE ? { key: "tasks.panel.the_result_is_unknown_refresh_heartbeat_tasks_before_retrying", args: undefined }
        : { key: "tasks.panel.the_heartbeat_operation_failed_check_the_task_details_and_try", args: undefined };
      status.set({ error: true, message });
    } finally {
      if (active()) writing.set(false);
      flushChanges();
    }
  }

  void refresh();

  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen() && (!!selected() || !!editor())} t={t}
      editing={!!editor()} onBack={() => { deleteTarget.set(null); detailOpen.set(false); }}
      feedback={<If when={status()}>{(feedback) =>
        <Text class={`px-4 py-2 text-sm ${feedback().error ? "text-destructive" : "text-foreground"}`}>{t(feedback().message)}</Text>}
      </If>}
      list={<View class="gap-2 p-3">
        <Text class="text-sm font-semibold text-foreground">{t("tasks.panel.heartbeat")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction disabled={loading() || writing() || !!editor()} onPress={() => void refresh()} label={t("tasks.panel.refresh")} />
          <PanelAction tone="primary" disabled={writing() || !!editor()} onPress={() => showEditor(null)} label={t("tasks.panel.new_task")} />
        </View>
        <If when={loading()}><PanelStatus message={t("tasks.panel.loading_heartbeat_tasks")} /></If>
        <If when={loadError()}><PanelStatus error message={t("tasks.panel.could_not_load_heartbeat_tasks")} /></If>
        <If when={!loading() && !loadError() && tasks().length === 0}><PanelEmpty text={t("tasks.panel.no_heartbeat_tasks")} /></If>
        <Each of={tasks()} key={(entry) => entry.id}>
          {(entry) => <NavigationRow label={t("tasks.panel.open_heartbeat_task_name", { name: String(entry().name) })} selected={selected() === entry().id}
            disabled={writing() || !!editor()} onPress={() => {
              detailOpen.set(true);
              deleteTarget.set(null);
              if (selected() !== entry().id || historyError() || !task()) void openTask(entry().id);
            }}>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="text-sm text-foreground">{entry().name} · {stateLabel(entry())}</Text>
              <Text class="text-xs text-muted-foreground">{entry().agent_id} · {t("tasks.panel.every_seconds_seconds", { seconds: String(entry().interval_ms / 1000) })}</Text>
              <If when={entry().state.next_due_ms != null}>
                <Text class="text-xs text-muted-foreground">{t("tasks.panel.next_run")} · {new Date(entry().state.next_due_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.consecutive_errors > 0}>
                <Text class="text-xs text-destructive">{entry().state.consecutive_errors} {t("tasks.panel.consecutive_errors")}</Text>
              </If>
            </View>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
        <If when={editor()} else={<>
          <If when={!selected()}><PanelEmpty text={t("tasks.panel.select_a_heartbeat_task")} /></If>
        <If when={deleteTarget()}>
          {(target) => <PanelDialog title={t("tasks.panel.delete_name", { name: String(target().name) })}
            cancel={{ label: t("common.cancel"), run: () => deleteTarget.set(null) }}
            confirm={{ label: t("tasks.panel.confirm_delete"), tone: "danger", disabled: writing(),
              run: () => mutate("delete", { task_id: target().id }) }}>
            {/* A refused delete keeps the dialog open; its reason shows here, not under the modal. */}
            <If when={status()?.error}><PanelStatus error message={status() ? t(status()!.message) : ""} /></If>
          </PanelDialog>}
        </If>
        <If when={historyLoading()}><PanelStatus message={t("tasks.panel.loading_task_and_run_history")} /></If>
        <If when={historyError()}><PanelStatus error message={t("tasks.panel.could_not_load_this_task_and_its_run_history")} /></If>
        <If when={task()}>
          {(entry) => (
            <PanelSection>
              <Text class="text-sm font-semibold text-foreground">{entry().name}</Text>
              <Text>{t("tasks.panel.agent_agent_state", { agent: String(entry().agent_id), state: String(stateLabel(entry())) })}</Text>
              <Text>{t("tasks.panel.probe")} {entry().probe.tool_name} · {t("tasks.panel.every_seconds_seconds", { seconds: String(entry().interval_ms / 1000) })}</Text>
              <If when={entry().state.next_due_ms != null}>
                <Text>{t("tasks.panel.next_run")} {new Date(entry().state.next_due_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.last_probe_at_ms != null}>
                <Text>{t("tasks.panel.last_probe")} · {new Date(entry().state.last_probe_at_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.consecutive_errors > 0}>
                <Text class="text-destructive">{entry().state.consecutive_errors} {t("tasks.panel.consecutive_errors")}</Text>
              </If>
              <If when={entry().state.last_error}><Text class="text-destructive">{entry().state.last_error}</Text></If>
              <View class="flex-row flex-wrap gap-2">
                <PanelAction disabled={writing() || !!editor()} onPress={() => showEditor(entry())} label={t("tasks.panel.edit_task")} />
                <PanelAction disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("toggle", { task_id: entry().id, enabled: !entry().enabled })}
                  label={entry().enabled ? t("tasks.panel.disable_task") : t("tasks.panel.enable_task")} />
                <PanelAction disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("wake", { task_id: entry().id })} label={t("tasks.panel.run_now")} />
                <PanelAction tone="danger" disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => { status.set(null); deleteTarget.set(entry()); }} label={t("tasks.panel.delete_task")} />
              </View>
              <Text class="text-sm font-medium text-foreground">{t("tasks.panel.run_history")}</Text>
              <If when={!historyLoading() && !historyError() && runs().length === 0}><PanelEmpty text={t("tasks.panel.no_runs_recorded")} /></If>
              <Each of={runs()} key={(run) => run.id}>
                {(run) => (
                  <View class="gap-1 border-t border-border py-2">
                    <Text>{t("tasks.panel.trigger")} · {taskTriggerLabel(run().trigger_source, t)}</Text>
                    <Text>{t("tasks.panel.started")} · {new Date(run().started_at ?? run().created_at).toLocaleString()}</Text>
                    <If when={run().ended_at != null}><Text>{t("tasks.panel.finished")} · {new Date(run().ended_at ?? 0).toLocaleString()}</Text></If>
                    <Text>{t("tasks.panel.l1_probe")} · {run().l1_status}{run().l1_duration_ms != null ? ` · ${run().l1_duration_ms} ms` : ""}</Text>
                    <If when={run().l2_status}>
                      <Text>{t("tasks.panel.l2_agent")} · {run().l2_status}{run().l2_duration_ms != null ? ` · ${run().l2_duration_ms} ms` : ""}</Text>
                    </If>
                    <If when={run().delivery_status}>{(status) => <Text>{t("tasks.panel.delivery")} · {taskDeliveryLabel(status(), t)}</Text>}</If>
                    <If when={run().error}>{(error) => <Text class="text-destructive">{error()}</Text>}</If>
                  </View>
                )}
              </Each>
            </PanelSection>
          )}
        </If>
        </>}>
          {(form) => <HeartbeatEditor initial={form().initial} pending={writing} t={t}
            onCancel={() => { editor.set(null); flushChanges(); }} onSave={(payload) => {
              const initial = form().initial;
              if (initial) void mutate("update", { task_id: initial.id, ...payload });
              else void mutate("create", payload);
            }} />}
        </If>
      </View></Scroll>} />
  );
}
