import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_CONTROL } from "../shell/panelLook";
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

export function Heartbeat(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const chinese = () => props.chinese?.() ?? false;
  const t = (english: string, zh: string) => chinese() ? zh : english;
  const stateLabel = (entry: HeartbeatTask) => entry.state.running_at_ms != null ? t("Running", "运行中")
    : entry.enabled ? t("Enabled", "已启用") : t("Disabled", "已停用");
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
        status.set({ error: true, message: "Could not confirm the Heartbeat operation. Refresh before retrying." });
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
        ? { error: false, message: action === "wake" ? "Run requested." : "Heartbeat task updated." }
        : { error: true, message: "The Gateway accepted the Heartbeat operation, but the task could not be verified. Refresh Heartbeat tasks." });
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
        <Text class="font-semibold text-foreground">{t("Heartbeat", "心跳任务")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} disabled={loading() || writing() || !!editor()} onPress={() => void refresh()}><Text>{t("Refresh", "刷新")}</Text></Button>
          <Button class={PANEL_CONTROL} disabled={writing() || !!editor()} onPress={() => showEditor(null)}><Text>{t("New task", "新建任务")}</Text></Button>
        </View>
        <If when={loading()}><Text>{t("Loading Heartbeat tasks…", "正在加载心跳任务…")}</Text></If>
        <If when={loadError()}><Text class="text-destructive">{t("Could not load Heartbeat tasks.", "无法加载心跳任务。")}</Text></If>
        <If when={!loading() && !loadError() && tasks().length === 0}><Text>{t("No Heartbeat tasks.", "暂无心跳任务。")}</Text></If>
        <Each of={tasks()} key={(entry) => entry.id}>
          {(entry) => <NavigationRow label={t(`Open Heartbeat task ${entry().name}`, `打开心跳任务 ${entry().name}`)} selected={selected() === entry().id}
            disabled={writing() || !!editor()} onPress={() => {
              detailOpen.set(true);
              deleteTarget.set(null);
              if (selected() !== entry().id || historyError() || !task()) void openTask(entry().id);
            }}>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="text-sm">{entry().name} · {stateLabel(entry())}</Text>
              <Text class="text-xs text-muted-foreground">{entry().agent_id} · {chinese() ? `每 ${entry().interval_ms / 1000} 秒` : `Every ${entry().interval_ms / 1000} seconds`}</Text>
              <If when={entry().state.next_due_ms != null}>
                <Text class="text-xs text-muted-foreground">{t("Next run", "下次运行")} · {new Date(entry().state.next_due_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.consecutive_errors > 0}>
                <Text class="text-xs text-destructive">{entry().state.consecutive_errors} {t("consecutive errors", "次连续失败")}</Text>
              </If>
            </View>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
        <If when={editor()} else={<>
          <If when={!selected()}><Text class="text-muted-foreground">{t("Select a Heartbeat task.", "请选择心跳任务。")}</Text></If>
        <If when={deleteTarget()}>
          {(target) => <View class="gap-2 rounded-lg border border-border p-3">
            <Text>{t(`Delete ${target().name}?`, `删除 ${target().name}？`)}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={writing()} onPress={() => void mutate("delete", { task_id: target().id })}><Text>{t("Confirm delete", "确认删除")}</Text></Button>
              <Button disabled={writing()} onPress={() => deleteTarget.set(null)}><Text>{t("Cancel", "取消")}</Text></Button>
            </View>
          </View>}
        </If>
        <If when={historyLoading()}><Text>{t("Loading task and run history…", "正在加载任务与运行历史…")}</Text></If>
        <If when={historyError()}><Text class="text-destructive">{t("Could not load this task and its run history.", "无法加载此任务及其运行历史。")}</Text></If>
        <If when={task()}>
          {(entry) => (
            <View class="gap-2 rounded-lg border border-border p-3">
              <Text class="font-semibold">{entry().name}</Text>
              <Text>Agent {entry().agent_id} · {stateLabel(entry())}</Text>
              <Text>{t("Probe", "探针")} {entry().probe.tool_name} · {chinese() ? `每 ${entry().interval_ms / 1000} 秒` : `Every ${entry().interval_ms / 1000} seconds`}</Text>
              <If when={entry().state.next_due_ms != null}>
                <Text>{t("Next run", "下次运行")} {new Date(entry().state.next_due_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.last_probe_at_ms != null}>
                <Text>{t("Last probe", "上次探测")} · {new Date(entry().state.last_probe_at_ms ?? 0).toLocaleString()}</Text>
              </If>
              <If when={entry().state.consecutive_errors > 0}>
                <Text class="text-destructive">{entry().state.consecutive_errors} {t("consecutive errors", "次连续失败")}</Text>
              </If>
              <If when={entry().state.last_error}><Text class="text-destructive">{entry().state.last_error}</Text></If>
              <View class="flex-row flex-wrap gap-2">
                <Button disabled={writing() || !!editor()} onPress={() => showEditor(entry())}><Text>{t("Edit task", "编辑任务")}</Text></Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("toggle", { task_id: entry().id, enabled: !entry().enabled })}>
                  <Text>{entry().enabled ? t("Disable task", "停用任务") : t("Enable task", "启用任务")}</Text>
                </Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => void mutate("wake", { task_id: entry().id })}><Text>{t("Run now", "立即运行")}</Text></Button>
                <Button disabled={writing() || !!editor() || !!deleteTarget()}
                  onPress={() => { status.set(null); deleteTarget.set(entry()); }}><Text>{t("Delete task", "删除任务")}</Text></Button>
              </View>
              <Text class="font-medium">{t("Run history", "运行历史")}</Text>
              <If when={!historyLoading() && !historyError() && runs().length === 0}><Text>{t("No runs recorded.", "暂无运行记录。")}</Text></If>
              <Each of={runs()} key={(run) => run.id}>
                {(run) => (
                  <View class="gap-1 border-t border-border py-2">
                    <Text>{t("Trigger", "触发来源")} · {taskTriggerLabel(run().trigger_source, chinese())}</Text>
                    <Text>{t("Started", "开始时间")} · {new Date(run().started_at ?? run().created_at).toLocaleString()}</Text>
                    <If when={run().ended_at != null}><Text>{t("Finished", "结束时间")} · {new Date(run().ended_at ?? 0).toLocaleString()}</Text></If>
                    <Text>{t("L1 probe", "L1 探针")} · {run().l1_status}{run().l1_duration_ms != null ? ` · ${run().l1_duration_ms} ms` : ""}</Text>
                    <If when={run().l2_status}>
                      <Text>{t("L2 Agent", "L2 智能体")} · {run().l2_status}{run().l2_duration_ms != null ? ` · ${run().l2_duration_ms} ms` : ""}</Text>
                    </If>
                    <If when={run().delivery_status}>{(status) => <Text>{t("Delivery", "投递")} · {taskDeliveryLabel(status(), chinese())}</Text>}</If>
                    <If when={run().error}>{(error) => <Text class="text-destructive">{error()}</Text>}</If>
                  </View>
                )}
              </Each>
            </View>
          )}
        </If>
        </>}>
          {(form) => <HeartbeatEditor initial={form().initial} pending={writing} chinese={props.chinese}
            onCancel={() => { editor.set(null); flushChanges(); }} onSave={(payload) => {
              const initial = form().initial;
              if (initial) void mutate("update", { task_id: initial.id, ...payload });
              else void mutate("create", payload);
            }} />}
        </If>
      </View></Scroll>} />
  );
}
