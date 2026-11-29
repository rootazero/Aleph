import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type OutputMode = "typewriter" | "instant";

const modes: { value: OutputMode; label: string }[] = [
  { value: "typewriter", label: "Progressive" },
  { value: "instant", label: "Complete reply" },
];

export function GatewayBehavior(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const opened = signal(false);
  const mode = signal<OutputMode | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readMode(): Promise<OutputMode> {
    const result = await sdk.invoke("behavior_config.get") as { output_mode?: unknown } | null;
    const value = result?.output_mode;
    if (value !== "typewriter" && value !== "instant") throw new Error("Invalid output mode");
    return value;
  }

  async function configure(next?: OutputMode) {
    if (busy() || !active()) return;
    opened.set(true);
    busy.set(true);
    status.set(null);
    try {
      if (next !== undefined) {
        const result = await sdk.invoke("behavior_config.update", { output_mode: next }) as { success?: unknown } | null;
        if (result?.success !== true) throw new Error("Update unconfirmed");
      }
      const confirmed = await readMode();
      if (!active()) return;
      mode.set(confirmed);
      if (next !== undefined) {
        status.set(confirmed === next ? "Reply delivery saved." : "The Gateway reports a different reply delivery mode.");
      }
    } catch (error) {
      if (!active()) return;
      mode.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? "Reply delivery requires administrator permission."
        : next === undefined ? "Reply delivery is unavailable." : "The Gateway did not confirm the change.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Gateway reply delivery</Text>
      <If when={!opened()} else={
        <View class="gap-2">
          <If when={mode()}>
            <Text class="text-muted-foreground">
              {mode() === "instant" ? "Current mode: Complete reply" : "Current mode: Progressive"}
            </Text>
            <View class="flex-row flex-wrap gap-2">
              <Each of={modes} key={(choice) => choice.value}>
                {(choice) => (
                  <Button disabled={busy() || mode() === choice().value} onPress={() => void configure(choice().value)}>
                    <Text>{choice().label}</Text>
                  </Button>
                )}
              </Each>
            </View>
          </If>
          <If when={status()}><Text>{status()}</Text></If>
          <Button disabled={busy()} onPress={() => void configure()}><Text>Refresh reply delivery</Text></Button>
        </View>
      }>
        <Button onPress={() => void configure()}><Text>Configure reply delivery</Text></Button>
      </If>
    </View>
  );
}
