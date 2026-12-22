import { messageSignal, type Translator } from "../i18n";
import { cleanup, List, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelSection, PanelStatus } from "../ui";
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

export function TeamWorkers(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const states = { dormant: () => props.t("teams.panel.worker_dormant"), idle: () => props.t("teams.panel.worker_idle"), busy: () => props.t("teams.panel.worker_busy"), error: () => props.t("teams.panel.worker_error") };
  const workers = signal<Worker[]>([]);
  const pending = signal(false);
  const error = messageSignal(props.t);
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
    error.set("");
    try {
      const rows = await sdk.invoke("acp.sessions.list");
      if (!active()) return;
      if (!Array.isArray(rows)) throw new Error("Invalid ACP sessions");
      workers.set(rows as Worker[]);
    } catch (cause) {
      if (!active()) return;
      workers.set([]);
      confirmation.set(null);
      error.set(cause instanceof RpcError && cause.code === -32000
        ? { key: "teams.panel.workers_acp_workers_require_administrator_permission", args: undefined }
        : { key: "teams.panel.workers_acp_worker_status_is_unavailable", args: undefined });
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
    error.set("");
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
        error.set({ key: "teams.panel.workers_the_gateway_did_not_confirm_the_action", args: undefined });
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
    <Text class="shrink-0 text-sm text-muted-foreground">{props.t("teams.panel.workers_inspect_and_manage_acp_sessions_launched_by")}</Text>
    <View class="flex-row flex-wrap gap-2 items-center">
      <PanelAction disabled={pending()} onPress={() => void refresh()} label={props.t("teams.panel.workers_refresh_acp_workers")} />
    </View>
    <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
    <List each={workers()} keyExtractor={workerKey} class="min-h-0 flex-1"
      empty={<If when={!error()}>
        <If when={pending()} else={<View class="gap-1">
          <PanelEmpty text={props.t("teams.panel.workers_no_acp_workers")} />
          <Text class="text-sm text-muted-foreground">
            {props.t("teams.panel.workers_sessions_appear_here_after_an_agent_delegates")}
          </Text>
        </View>}>
          <PanelStatus message={props.t("teams.panel.workers_loading_acp_workers")} />
        </If>
      </If>}>
      {(row) => <View class="mb-2"><PanelSection>
        <Text class="text-sm text-foreground">{row().harness_id}{row().session_name ? ` · ${row().session_name}` : ""}</Text>
        <Text class="text-sm text-muted-foreground">{row().cwd}</Text>
        <Text class="text-sm text-foreground">{states[row().state]()}</Text>
        <If when={row().state !== "dormant"}><Text class="text-sm text-foreground">{row().alive ? props.t("teams.panel.workers_online") : props.t("teams.panel.workers_offline")}</Text></If>
        <If when={row().acp_session_id}><Text class="text-sm text-muted-foreground">{row().acp_session_id}</Text></If>
        <If when={row().load_error}>{(message) => <PanelStatus error message={message()} />}</If>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction disabled={pending() || !row().alive} onPress={() => void act(workerKey(row()), "cancel")} label={props.t("teams.panel.workers_cancel_turn")} />
          <PanelAction tone="danger" disabled={pending()} onPress={() => confirmation.set(workerKey(row()))} label={props.t("teams.panel.workers_shut_down")} />
        </View>
      </PanelSection></View>}
    </List>
    <If when={confirmation()}>{(key) => <PanelDialog title={props.t("teams.panel.workers_shut_down_acp_worker")}
      cancel={{ label: props.t("teams.panel.workers_keep_worker"), run: () => confirmation.set(null) }}
      confirm={{ label: props.t("teams.panel.workers_confirm_shut_down"), tone: "danger", disabled: pending(), run: () => act(key(), "shutdown") }}>
      <If when={workers().find((worker) => workerKey(worker) === key())}>{(worker) => <Text class="text-sm text-foreground">
        {worker().harness_id}{worker().session_name ? ` · ${worker().session_name}` : ""} · {worker().cwd}
      </Text>}</If>
    </PanelDialog>}</If>
  </View>;
}
