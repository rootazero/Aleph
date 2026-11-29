import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type Execution = { default_timeout_secs: number; max_iterations: number };

export function GatewayExecution(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const baseline = signal<Execution | null>(null);
  const timeout = signal("");
  const iterations = signal("");
  const status = signal<string | null>(null);
  const busy = signal(false);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readSettings(): Promise<Execution> {
    const result = await sdk.invoke("execution_config.get") as Execution | null;
    if (!result || !Number.isSafeInteger(result.default_timeout_secs) || !Number.isSafeInteger(result.max_iterations)) {
      throw new Error("Invalid execution settings");
    }
    return result;
  }

  async function apply(patch?: Partial<Execution>) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      let restart = false;
      if (patch) {
        const result = await sdk.invoke("execution_config.update", patch) as {
          success?: unknown; reload_impact?: { kind?: string };
        } | null;
        if (result?.success !== true) throw new Error("Execution settings not confirmed");
        restart = result.reload_impact?.kind === "restart";
      }
      const confirmed = await readSettings();
      if (!active()) return;
      baseline.set(confirmed);
      timeout.set(String(confirmed.default_timeout_secs));
      iterations.set(String(confirmed.max_iterations));
      if (patch) {
        const confirmedPatch = (patch.default_timeout_secs ?? confirmed.default_timeout_secs) === confirmed.default_timeout_secs
          && (patch.max_iterations ?? confirmed.max_iterations) === confirmed.max_iterations;
        status.set(!confirmedPatch ? "The Gateway reports different execution limits."
          : restart ? "Execution limits saved. The Gateway requires a restart." : "Execution limits saved.");
      }
    } catch (error) {
      if (!active()) return;
      if (patch && error instanceof RpcError && error.code === -32602) {
        status.set("The Gateway rejected these limits. Check the timeout and iteration ranges.");
      } else {
        baseline.set(null);
        timeout.set("");
        iterations.set("");
        status.set(error instanceof RpcError && error.code === -32000
          ? "Execution limits require administrator permission."
          : "The Gateway did not confirm the execution limits.");
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  function save() {
    const previous = baseline();
    if (!previous) return;
    const nextTimeout = Number(timeout());
    const nextIterations = Number(iterations());
    if (!/^\d+$/.test(timeout().trim()) || !/^\d+$/.test(iterations().trim())
      || !Number.isSafeInteger(nextTimeout) || !Number.isSafeInteger(nextIterations)) {
      status.set("Enter whole numbers for both limits.");
      return;
    }
    const patch: Partial<Execution> = {};
    if (nextTimeout !== previous.default_timeout_secs) patch.default_timeout_secs = nextTimeout;
    if (nextIterations !== previous.max_iterations) patch.max_iterations = nextIterations;
    if (Object.keys(patch).length > 0) void apply(patch);
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Execution limits</Text>
      <If when={baseline()} else={
        <Button onPress={() => void apply()} disabled={busy()}><Text>Configure execution limits</Text></Button>
      }>
        <Text>Default timeout in seconds (60–604800)</Text>
        <Input accessibilityLabel="Timeout in seconds" value={timeout()} onChange={(event) => timeout.set(event.value)} readonly={busy()} />
        <Text>Maximum iterations (5–10000)</Text>
        <Input accessibilityLabel="Maximum iterations" value={iterations()} onChange={(event) => iterations.set(event.value)} readonly={busy()} />
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={save} disabled={busy()}><Text>Save execution limits</Text></Button>
          <Button onPress={() => void apply()} disabled={busy()}><Text>Reload execution limits</Text></Button>
        </View>
      </If>
      <If when={status()}><Text>{status()}</Text></If>
    </View>
  );
}
