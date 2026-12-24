import type { Translator } from "../i18n";
import { cleanup, host, platform, signal } from "nsh";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";

type AutostartStatus =
  | { status: "enabled" | "disabled" | "requires_approval" | "failed" }
  | { status: "unavailable"; reason: string };

const DESKTOP = ["macos", "windows", "linux"].includes(platform.os);

export function LaunchAtLogin(props: { t: Translator }) {
  const status = signal<AutostartStatus | null>(null);
  const pending = signal<"read" | "write" | null>(null);
  let alive = true;
  cleanup(() => { alive = false; });

  async function request(enabled?: boolean) {
    if (pending()) return;
    pending.set(enabled === undefined ? "read" : "write");
    try {
      const answer = await (enabled === undefined
        ? host.call("aleph.autostart.status", null)
        : host.call("aleph.autostart.set", { enabled }));
      if (alive) status.set(answer as AutostartStatus);
    } catch {
      if (alive) status.set({ status: "failed" });
    } finally {
      if (alive) pending.set(null);
    }
  }
  if (DESKTOP) void request();

  const message = () => {
    if (!DESKTOP) return props.t("settings.panel.launch_at_login_launch_at_login_is_available_in_the_desktop_app");
    if (pending() === "write") return props.t("settings.panel.launch_at_login_updating_launch_at_login");
    if (pending() === "read") return props.t("settings.panel.launch_at_login_reading_launch_at_login_status");
    const current = status();
    switch (current?.status) {
      case "enabled": return props.t("settings.panel.launch_at_login_launch_at_login_is_on");
      case "disabled": return props.t("settings.panel.launch_at_login_launch_at_login_is_off");
      case "requires_approval": return props.t("settings.panel.launch_at_login_approve_aleph_in_system_settings_to_launch_at_login");
      case "unavailable": return current.reason === "not_app_bundle" || current.reason === "identity_mismatch"
        ? props.t("settings.panel.launch_at_login_launch_at_login_requires_an_installed_aleph_app")
        : props.t("settings.panel.launch_at_login_launch_at_login_is_unavailable_on_this_device");
      default: return props.t("settings.panel.launch_at_login_could_not_confirm_the_launch_at_login_setting");
    }
  };
  const canSet = () => status()?.status === "enabled" || status()?.status === "disabled" || status()?.status === "requires_approval";
  const turnOn = () => status()?.status === "disabled";

  return <PanelSection title={props.t("settings.panel.launch_at_login_launch_at_login")}>
    <PanelStatus message={message()} error={DESKTOP && pending() === null && status()?.status === "failed"} />
    <PanelRow>
      <If when={canSet()}>
        <PanelAction disabled={pending() !== null} onPress={() => void request(turnOn())}
          label={turnOn() ? props.t("settings.panel.launch_at_login_turn_on_launch_at_login") : props.t("settings.panel.launch_at_login_turn_off_launch_at_login")} />
      </If>
      <If when={status()?.status === "failed" || status()?.status === "requires_approval"}>
        <PanelAction tone="quiet" disabled={pending() !== null} onPress={() => void request()}
          label={props.t("settings.panel.launch_at_login_read_launch_at_login_status")} />
      </If>
    </PanelRow>
  </PanelSection>;
}
