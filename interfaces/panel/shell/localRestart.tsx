import { type Translator } from "../i18n";
import { cleanup, host, platform, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelStatus } from "../ui";

type RestartStatus = { available: boolean; state: "idle" | "restarting" | "failed"; message?: string };

function readStatus(value: unknown): RestartStatus | undefined {
  const status = value as Partial<RestartStatus> | null;
  if (typeof status?.available !== "boolean" ||
      (status.state !== "idle" && status.state !== "restarting" && status.state !== "failed")) return undefined;
  return { available: status.available, state: status.state,
    ...(typeof status.message === "string" ? { message: status.message } : {}) };
}

export type LocalRestart = ReturnType<typeof createLocalRestart>;

export function createLocalRestart() {
  const status = signal<RestartStatus>({ available: false, state: "idle" });
  const completed = signal(false);
  let active = true;
  let called = false;
  let revision = 0;
  cleanup(() => { active = false; });

  const apply = (next: RestartStatus) => {
    if (!active) return;
    if (status().state === "restarting" && next.state === "idle") completed.set(true);
    status.set(next);
  };
  if ((platform.os === "macos" || platform.os === "linux") && host.available()) {
    cleanup(host.on("aleph.localRestart.changed", (value) => {
      const next = readStatus(value);
      if (!next) return;
      revision += 1;
      apply(next);
    }));
    const initialRevision = revision;
    void host.call("aleph.localRestartStatus", null).then((value) => {
      const next = readStatus(value);
      if (next && revision === initialRevision) apply(next);
    }, () => {});
  }

  async function restart() {
    if (!active || called || !status().available || status().state === "restarting") return;
    called = true;
    completed.set(false);
    const request = ++revision;
    status.set({ available: true, state: "restarting" });
    try {
      const value = await host.call("aleph.localRestart", null);
      if (!active || revision !== request) return;
      const next = readStatus(value);
      if (!next) throw new Error("Invalid Gateway restart response");
      apply(next);
    } catch (error) {
      if (active && revision === request) apply({ available: status().available, state: "failed",
        message: error instanceof Error ? error.message : undefined });
    } finally {
      called = false;
    }
  }

  return { status, completed, restart };
}

export function LocalRestartButton(props: { restart: LocalRestart; t: Translator }) {
  const confirming = signal(false);
  const { t } = props;
  return <If when={props.restart.status().available}>
    <PanelAction label={t("shell.panel.restart_gateway")} onPress={() => confirming.set(true)}
      disabled={props.restart.status().state === "restarting"} />
    <If when={confirming()}>
      <PanelDialog title={t("shell.panel.confirm_restart_gateway")}
        cancel={{ label: t("common.cancel"), run: () => confirming.set(false) }}
        confirm={{ label: t("shell.panel.confirm_gateway_restart"), run: () => {
          confirming.set(false);
          void props.restart.restart();
        } }}>
        <Text class="text-sm text-muted-foreground">
          {t("shell.panel.the_local_connection_will_be_interrupted_while_gateway_restarts")}
        </Text>
      </PanelDialog>
    </If>
  </If>;
}

export function LocalRestartNotice(props: { restart: LocalRestart; t: Translator; reconnect: () => void }) {
  const { t } = props;
  const { status, completed } = props.restart;
  return <If when={status().state !== "idle" || completed()}>
    <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-border px-4 py-2" accessibilityLiveRegion="polite">
      <If when={status().state === "restarting"}><PanelStatus message={t("shell.panel.restarting_gateway")} /></If>
      <If when={status().state === "failed"}>
        <PanelStatus error message={t("shell.panel.gateway_restart_failed")} />
        <If when={status().message}><Text class="text-sm text-muted-foreground">{status().message}</Text></If>
        <LocalRestartButton restart={props.restart} t={props.t} />
        <PanelAction label={t("common.reconnect")} onPress={props.reconnect} />
      </If>
      <If when={status().state === "idle" && completed()}>
        <PanelStatus message={t("shell.panel.gateway_restarted")} />
        <PanelAction tone="quiet" label={t("shell.panel.dismiss")} onPress={() => completed.set(false)} />
      </If>
    </View>
  </If>;
}
