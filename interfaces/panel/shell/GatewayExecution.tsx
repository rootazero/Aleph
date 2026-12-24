import { type Translator, messageSignal } from "../i18n";
import { cleanup, signal } from "nsh";
import { PanelAction, PanelField, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import { RpcError, type PanelSdk } from "./sdk";

type Execution = { default_timeout_secs: number; max_iterations: number };

function wholeNumber(input: string, min: number, max: number): number | null {
  const value = Number(input);
  return /^\d+$/.test(input.trim()) && value >= min && value <= max ? value : null;
}

function duration(seconds: number, t: Translator): string {
  const units = [[86400, (count: number) => t("gateway.panel.duration_days", { count })], [3600, (count: number) => t("gateway.panel.count_hr", { count: String(count) })], [60, (count: number) => t("gateway.panel.count_min", { count: String(count) })], [1, (count: number) => t("gateway.panel.count_sec", { count: String(count) })]] as const;
  const parts: string[] = [];
  for (const [size, label] of units) {
    const count = Math.floor(seconds / size);
    if (count > 0) parts.push(label(count));
    seconds %= size;
  }
  return parts.join(" ");
}

export function GatewayExecution(props: { sdk: PanelSdk; t: Translator }) {
  const sdk = props.sdk;
  const { t } = props;
  const baseline = signal<Execution | null>(null);
  const timeout = signal("");
  const iterations = signal("");
  const status = messageSignal(props.t);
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
    status.set("");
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
        status.set(!matches ? { key: "gateway.panel.the_gateway_reports_different_execution_limits", args: undefined }
          : restart ? { key: "gateway.panel.execution_limits_saved_the_gateway_requires_a_restart", args: undefined }
          : { key: "gateway.panel.execution_limits_saved", args: undefined });
      }
    } catch (error) {
      if (!active()) return;
      if (acknowledgement) {
        baseline.set(null);
        status.set({ key: "gateway.panel.the_gateway_acknowledged_the_change_reload_to_confirm_the_execution", args: undefined });
      } else if (patch && error instanceof RpcError && error.code === -32602) {
        status.set({ key: "gateway.panel.the_gateway_rejected_these_limits_check_the_timeout_and_iteration", args: undefined });
      } else {
        baseline.set(null);
        status.set(error instanceof RpcError && error.code === -32000
          ? { key: "gateway.panel.execution_limits_require_administrator_permission", args: undefined }
          : { key: "gateway.panel.the_gateway_did_not_confirm_the_execution_limits", args: undefined });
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
    <PanelSection title={t("gateway.panel.execution_limits")}>
      <If when={baseline()}>
        <PanelField label={t("gateway.panel.default_timeout_in_seconds_60_604800")}
          help={timeoutValue() !== null ? duration(timeoutValue() ?? 0, t) : undefined}
          error={submitted() && timeoutValue() === null
            ? t("gateway.panel.enter_a_whole_number_from_60_to_604800_seconds") : null}>
          <PanelInput accessibilityLabel={t("gateway.panel.timeout_in_seconds")} value={timeout()}
            onChange={({ value }) => timeout.set(value)} disabled={busy()} />
        </PanelField>
        <PanelField label={t("gateway.panel.maximum_iterations_5_10000")}
          error={submitted() && iterationValue() === null
            ? t("gateway.panel.enter_a_whole_number_from_5_to_10000") : null}>
          <PanelInput accessibilityLabel={t("gateway.panel.maximum_iterations")} value={iterations()}
            onChange={({ value }) => iterations.set(value)} disabled={busy()} />
        </PanelField>
      </If>
      <If when={busy() && !baseline()}><PanelStatus message={t("gateway.panel.loading_execution_limits")} /></If>
      <If when={baseline() || !busy()}>
        <PanelRow>
          <If when={baseline()}>
            <PanelAction label={t("gateway.panel.save_execution_limits")} tone="primary" onPress={save} disabled={busy()} />
          </If>
          <PanelAction label={t("gateway.panel.reload_execution_limits")} onPress={() => void apply()} disabled={busy()} />
        </PanelRow>
      </If>
      <If when={status()}>{(message) => <PanelStatus message={message()} />}</If>
    </PanelSection>
  );
}
