import { cleanup, signal, Text, View } from "nsh";
import { SettingsButton, SettingsGroup, SettingsInput, SettingsRow } from "./SettingsControls";
import { RpcError, type PanelSdk } from "./sdk";

type Execution = { default_timeout_secs: number; max_iterations: number };

function wholeNumber(input: string, min: number, max: number): number | null {
  const value = Number(input);
  return /^\d+$/.test(input.trim()) && value >= min && value <= max ? value : null;
}

function duration(seconds: number, chinese: boolean): string {
  const units = [[86400, "day", "天"], [3600, "hr", "小时"], [60, "min", "分钟"], [1, "sec", "秒"]] as const;
  const parts: string[] = [];
  for (const [size, english, localized] of units) {
    const count = Math.floor(seconds / size);
    if (count > 0) parts.push(chinese ? `${count} ${localized}` : `${count} ${english}${size === 86400 && count > 1 ? "s" : ""}`);
    seconds %= size;
  }
  return parts.join(" ");
}

export function GatewayExecution(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const sdk = props.sdk;
  const t = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const baseline = signal<Execution | null>(null);
  const timeout = signal("");
  const iterations = signal("");
  const status = signal<string | null>(null);
  const busy = signal(false);
  const submitted = signal(false);
  const timeoutValue = () => wholeNumber(timeout(), 60, 604800);
  const iterationValue = () => wholeNumber(iterations(), 5, 10000);
  let acknowledgement: { patch: Partial<Execution>; restart: boolean } | null = null;
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function apply(patch?: Partial<Execution>) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      if (patch) {
        const result = await sdk.invoke("execution_config.update", patch) as {
          success?: unknown; reload_impact?: { kind?: string };
        } | null;
        if (result?.success !== true) throw new Error("Execution settings not confirmed");
        acknowledgement = { patch, restart: result.reload_impact?.kind === "restart" };
        if (!active()) return;
      }
      const confirmed = await sdk.invoke("execution_config.get") as Execution | null;
      if (!active()) return;
      if (!confirmed || !Number.isSafeInteger(confirmed.default_timeout_secs) || !Number.isSafeInteger(confirmed.max_iterations)) {
        throw new Error("Invalid execution settings");
      }
      baseline.set(confirmed);
      timeout.set(String(confirmed.default_timeout_secs));
      iterations.set(String(confirmed.max_iterations));
      submitted.set(false);
      if (acknowledgement) {
        const { patch: expected, restart } = acknowledgement;
        acknowledgement = null;
        const matches = (expected.default_timeout_secs ?? confirmed.default_timeout_secs) === confirmed.default_timeout_secs
          && (expected.max_iterations ?? confirmed.max_iterations) === confirmed.max_iterations;
        status.set(!matches ? t("The Gateway reports different execution limits.", "网关返回的执行限制与提交值不同。")
          : restart ? t("Execution limits saved. The Gateway requires a restart.", "执行限制已保存。网关需要重启。")
          : t("Execution limits saved.", "执行限制已保存。"));
      }
    } catch (error) {
      if (!active()) return;
      if (acknowledgement) {
        baseline.set(null);
        status.set(t("The Gateway acknowledged the change. Reload to confirm the execution limits.", "网关已接受变更。请重新读取以确认执行限制。"));
      } else if (patch && error instanceof RpcError && error.code === -32602) {
        status.set(t("The Gateway rejected these limits. Check the timeout and iteration ranges.", "网关拒绝了执行限制。请检查超时和迭代次数范围。"));
      } else {
        baseline.set(null);
        status.set(error instanceof RpcError && error.code === -32000
          ? t("Execution limits require administrator permission.", "执行限制需要管理员权限。")
          : t("The Gateway did not confirm the execution limits.", "网关尚未确认执行限制。"));
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  function save() {
    const previous = baseline();
    if (!previous) return;
    submitted.set(true);
    const nextTimeout = timeoutValue();
    const nextIterations = iterationValue();
    if (nextTimeout === null || nextIterations === null) return;
    const patch: Partial<Execution> = {};
    if (nextTimeout !== previous.default_timeout_secs) patch.default_timeout_secs = nextTimeout;
    if (nextIterations !== previous.max_iterations) patch.max_iterations = nextIterations;
    if (Object.keys(patch).length > 0) void apply(patch);
  }

  void apply();
  return (
    <SettingsGroup title={t("Execution limits", "执行限制")}>
      <If when={baseline()}>
        <View class="gap-1">
          <Text>{t("Default timeout in seconds (60–604800)", "默认超时秒数（60–604800）")}</Text>
          <SettingsInput accessibilityLabel={t("Timeout in seconds", "超时秒数")} value={timeout()}
            onChange={({ value }) => timeout.set(value)} disabled={busy()} />
          <If when={timeoutValue() !== null}>
            <Text class="text-muted-foreground">{duration(timeoutValue() ?? 0, props.chinese())}</Text>
          </If>
          <If when={submitted() && timeoutValue() === null}>
            <Text class="text-destructive" accessibilityLiveRegion="polite">{t("Enter a whole number from 60 to 604800 seconds.", "请输入 60 至 604800 之间的整数秒数。")}</Text>
          </If>
        </View>
        <View class="gap-1">
          <Text>{t("Maximum iterations (5–10000)", "最大迭代次数（5–10000）")}</Text>
          <SettingsInput accessibilityLabel={t("Maximum iterations", "最大迭代次数")} value={iterations()}
            onChange={({ value }) => iterations.set(value)} disabled={busy()} />
          <If when={submitted() && iterationValue() === null}>
            <Text class="text-destructive" accessibilityLiveRegion="polite">{t("Enter a whole number from 5 to 10000.", "请输入 5 至 10000 之间的整数。")}</Text>
          </If>
        </View>
      </If>
      <If when={busy() && !baseline()}><Text>{t("Loading execution limits…", "正在读取执行限制…")}</Text></If>
      <If when={baseline() || !busy()}>
        <SettingsRow>
          <If when={baseline()}>
            <SettingsButton label={t("Save execution limits", "保存执行限制")} tone="primary" onPress={save} disabled={busy()} />
          </If>
          <SettingsButton label={t("Reload execution limits", "重新读取执行限制")} onPress={() => void apply()} disabled={busy()} />
        </SettingsRow>
      </If>
      <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
    </SettingsGroup>
  );
}
