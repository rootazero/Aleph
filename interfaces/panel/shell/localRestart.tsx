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

export function LocalRestartButton(props: { restart: LocalRestart; chinese: () => boolean }) {
  const confirming = signal(false);
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  return <If when={props.restart.status().available}>
    <PanelAction label={t("Restart Gateway", "重启 Gateway")} onPress={() => confirming.set(true)}
      disabled={props.restart.status().state === "restarting"} />
    <If when={confirming()}>
      <PanelDialog title={t("Restart Gateway?", "重启 Gateway？")}
        cancel={{ label: t("Cancel", "取消"), run: () => confirming.set(false) }}
        confirm={{ label: t("Confirm Gateway restart", "确认重启 Gateway"), run: () => {
          confirming.set(false);
          void props.restart.restart();
        } }}>
        <Text class="text-sm text-muted-foreground">
          {t("The local connection will be interrupted while Gateway restarts.", "重启期间，本机 Gateway 连接会中断。")}
        </Text>
      </PanelDialog>
    </If>
  </If>;
}

export function LocalRestartNotice(props: { restart: LocalRestart; chinese: () => boolean; reconnect: () => void }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const { status, completed } = props.restart;
  return <If when={status().state !== "idle" || completed()}>
    <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-border px-4 py-2" accessibilityLiveRegion="polite">
      <If when={status().state === "restarting"}><PanelStatus message={t("Restarting Gateway…", "正在重启 Gateway…")} /></If>
      <If when={status().state === "failed"}>
        <PanelStatus error message={t("Gateway restart failed.", "Gateway 重启失败。")} />
        <If when={status().message}><Text class="text-sm text-muted-foreground">{status().message}</Text></If>
        <LocalRestartButton restart={props.restart} chinese={props.chinese} />
        <PanelAction label={t("Reconnect", "重新连接")} onPress={props.reconnect} />
      </If>
      <If when={status().state === "idle" && completed()}>
        <PanelStatus message={t("Gateway restarted", "Gateway 已重启")} />
        <PanelAction tone="quiet" label={t("Dismiss", "关闭")} onPress={() => completed.set(false)} />
      </If>
    </View>
  </If>;
}
