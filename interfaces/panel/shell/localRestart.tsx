import { cleanup, host, platform, signal, Text, View } from "nsh";
import { Button, Dialog } from "nsh/base";
import { PANEL_CONTROL, PANEL_POPOVER } from "./panelLook";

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
    <Button class={PANEL_CONTROL} onPress={() => confirming.set(true)} disabled={props.restart.status().state === "restarting"}>
      <Text>{t("Restart Gateway", "重启 Gateway")}</Text>
    </Button>
    <If when={confirming()}>
      <Dialog open animation="none" role="alertdialog" class={`${PANEL_POPOVER} max-w-md gap-3 p-4`}
        accessibilityLabel={t("Restart Gateway?", "重启 Gateway？")} backdropClass="bg-black/40"
        onClose={() => confirming.set(false)}>
        <Text class="font-semibold">{t("Restart Gateway?", "重启 Gateway？")}</Text>
        <Text>{t("The local connection will be interrupted while Gateway restarts.", "重启期间，本机 Gateway 连接会中断。")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} onPress={() => confirming.set(false)}><Text>{t("Cancel", "取消")}</Text></Button>
          <Button class={PANEL_CONTROL} onPress={() => { confirming.set(false); void props.restart.restart(); }}>
            <Text>{t("Confirm Gateway restart", "确认重启 Gateway")}</Text>
          </Button>
        </View>
      </Dialog>
    </If>
  </If>;
}

export function LocalRestartNotice(props: { restart: LocalRestart; chinese: () => boolean; reconnect: () => void }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const { status, completed } = props.restart;
  return <If when={status().state !== "idle" || completed()}>
    <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-border px-4 py-2" accessibilityLiveRegion="polite">
      <If when={status().state === "restarting"}><Text>{t("Restarting Gateway…", "正在重启 Gateway…")}</Text></If>
      <If when={status().state === "failed"}>
        <Text>{t("Gateway restart failed.", "Gateway 重启失败。")}</Text>
        <If when={status().message}><Text class="text-muted-foreground">{status().message}</Text></If>
        <LocalRestartButton restart={props.restart} chinese={props.chinese} />
        <Button class={PANEL_CONTROL} onPress={props.reconnect}><Text>{t("Reconnect", "重新连接")}</Text></Button>
      </If>
      <If when={status().state === "idle" && completed()}>
        <Text>{t("Gateway restarted", "Gateway 已重启")}</Text>
        <Button onPress={() => completed.set(false)}><Text>{t("Dismiss", "关闭")}</Text></Button>
      </If>
    </View>
  </If>;
}
