import { cleanup, host, platform, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

type AutostartStatus =
  | { status: "enabled" | "disabled" | "requires_approval" | "failed" }
  | { status: "unavailable"; reason: string };

const DESKTOP = ["macos", "windows", "linux"].includes(platform.os);

export function LaunchAtLogin(props: { chinese: () => boolean }) {
  const status = signal<AutostartStatus | null>(null);
  const pending = signal<"read" | "write" | null>(null);
  let alive = true;
  cleanup(() => { alive = false; });

  const text = (en: string, zh: string) => props.chinese() ? zh : en;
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
    if (!DESKTOP) return text("Launch at login is available in the desktop app.", "开机启动可在桌面应用中设置。");
    if (pending() === "write") return text("Updating launch at login…", "正在更新开机启动…");
    if (pending() === "read") return text("Reading launch at login status…", "正在读取开机启动状态…");
    const current = status();
    switch (current?.status) {
      case "enabled": return text("Launch at login is on.", "开机启动已开启。");
      case "disabled": return text("Launch at login is off.", "开机启动已关闭。");
      case "requires_approval": return text("Approve Aleph in System Settings to launch at login.", "请在系统设置中允许 Aleph 登录时启动。");
      case "unavailable": return current.reason === "not_app_bundle" || current.reason === "identity_mismatch"
        ? text("Launch at login requires an installed Aleph app.", "开机启动需要已安装的 Aleph 应用。")
        : text("Launch at login is unavailable on this device.", "此设备无法设置开机启动。");
      default: return text("Could not confirm the launch at login setting.", "无法确认开机启动状态。");
    }
  };
  const canSet = () => status()?.status === "enabled" || status()?.status === "disabled" || status()?.status === "requires_approval";
  const turnOn = () => status()?.status === "disabled";

  return <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
    <Text class="text-lg text-foreground">{text("Launch at login", "开机启动")}</Text>
    <Text class="text-sm text-muted-foreground">{message()}</Text>
    <View class="flex-row flex-wrap gap-2">
      <If when={canSet()}>
        <Button disabled={pending() !== null} onPress={() => void request(turnOn())}>
          <Text>{turnOn() ? text("Turn on launch at login", "开启开机启动") : text("Turn off launch at login", "关闭开机启动")}</Text>
        </Button>
      </If>
      <If when={status()?.status === "failed" || status()?.status === "requires_approval"}>
        <Button disabled={pending() !== null} onPress={() => void request()}>
          <Text>{text("Read launch at login status", "重新读取开机启动状态")}</Text>
        </Button>
      </If>
    </View>
  </View>;
}
