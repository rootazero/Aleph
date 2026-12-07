import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Worker = {
  harness_id: string;
  cwd: string;
  session_name: string | null;
  acp_session_id?: string | null;
  state: "dormant" | "idle" | "busy" | "error";
  alive: boolean;
  load_error?: string;
};
const workerKey = (worker: Worker) => JSON.stringify([worker.harness_id, worker.cwd, worker.session_name]);

export function TeamWorkers(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const states = { dormant: "休眠", idle: "空闲", busy: "运行中", error: "错误" };
  const workers = signal<Worker[]>([]);
  const pending = signal(false);
  const error = signal<string | null>(null);
  const confirmation = signal<string | null>(null);
  let disposed = false;
  let queued = false;
  const active = () => !disposed && sdk.active();

  async function refresh() {
    if (!active()) return;
    if (pending()) {
      queued = true;
      return;
    }
    pending.set(true);
    error.set(null);
    try {
      const rows = await sdk.invoke("acp.sessions.list");
      if (!active()) return;
      if (!Array.isArray(rows)) throw new Error("Invalid ACP sessions");
      workers.set(rows as Worker[]);
    } catch (cause) {
      if (!active()) return;
      workers.set([]);
      error.set(cause instanceof RpcError && cause.code === -32000
        ? t("ACP Workers require administrator permission.", "ACP Worker 需要管理员权限。")
        : t("ACP worker status is unavailable.", "无法读取 ACP Worker 状态。"));
    } finally {
      if (active()) {
        pending.set(false);
        if (queued) {
          queued = false;
          void refresh();
        }
      }
    }
  }

  async function act(key: string, action: "cancel" | "shutdown") {
    const worker = workers().find((row) => workerKey(row) === key);
    if (!active() || pending() || !worker || (action === "cancel" && !worker.alive)) return;
    confirmation.set(null);
    error.set(null);
    pending.set(true);
    try {
      const reply = await sdk.invokeOnConnection(action === "cancel" ? "acp.sessions.cancel" : "acp.sessions.shutdown", {
        harness: worker.harness_id, cwd: worker.cwd, session_name: worker.session_name,
        idempotency_key: newIdempotencyKey(),
      }) as { success?: boolean };
      if (!active()) return;
      if (reply?.success !== true) throw new Error("Unconfirmed ACP action");
    } catch {
      if (active()) {
        workers.set([]);
        error.set(t("The Gateway did not confirm the action. Refresh ACP workers before trying again.", "Gateway 未确认操作。请刷新 ACP Worker 后重试。"));
      }
      return;
    } finally {
      if (active()) {
        pending.set(false);
        queued = false;
      }
    }
    await refresh();
  }

  const unsubscribe = sdk.on("acp.sessions.changed", () => { void refresh(); });
  cleanup(() => { disposed = true; unsubscribe(); });
  void refresh();

  return <View class="flex-1 gap-3">
    <View class="flex-row flex-wrap gap-2 items-center">
      <Button disabled={pending()} onPress={() => void refresh()}><Text>{t("Refresh ACP workers", "刷新 ACP Worker")}</Text></Button>
    </View>
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <List each={workers()} keyExtractor={workerKey} class="flex-1"
      empty={<If when={!error()}><Text class="text-muted-foreground">{pending() ? t("Loading ACP workers…", "正在读取 ACP Worker…") : t("No ACP workers.", "暂无 ACP Worker。")}</Text></If>}>
      {(row) => <View class="gap-2 p-3">
        <Text class="text-foreground">{row().harness_id}{row().session_name ? ` · ${row().session_name}` : ""}</Text>
        <Text class="text-sm text-muted-foreground">{row().cwd}</Text>
        <Text>{t(row().state, states[row().state])}</Text>
        <If when={row().state !== "dormant"}><Text>{row().alive ? t("Online", "在线") : t("Offline", "离线")}</Text></If>
        <If when={row().acp_session_id}><Text class="text-sm text-muted-foreground">{row().acp_session_id}</Text></If>
        <If when={row().load_error}><Text class="text-destructive">{row().load_error}</Text></If>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={pending() || !row().alive} onPress={() => void act(workerKey(row()), "cancel")}><Text>{t("Cancel turn", "取消当前运行")}</Text></Button>
          <If when={confirmation() === workerKey(row())} else={
            <Button disabled={pending()} onPress={() => confirmation.set(workerKey(row()))}><Text>{t("Shut down", "关闭")}</Text></Button>
          }>
            <Button disabled={pending()} onPress={() => void act(workerKey(row()), "shutdown")}><Text>{t("Confirm shut down", "确认关闭")}</Text></Button>
            <Button onPress={() => confirmation.set(null)}><Text>{t("Keep worker", "保留 Worker")}</Text></Button>
          </If>
        </View>
      </View>}
    </List>
  </View>;
}
