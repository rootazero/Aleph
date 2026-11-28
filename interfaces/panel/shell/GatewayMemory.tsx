import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

export function GatewayMemory(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const configured = signal<boolean | null>(null);
  const busy = signal(false);
  const feedback = signal<string | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function load(enabled?: boolean) {
    if (busy() || !active()) return;
    busy.set(true);
    feedback.set(null);
    try {
      if (enabled !== undefined) {
        const receipt = await sdk.invoke("memory_config.update", { enabled }) as { success?: boolean } | null;
        if (!active()) return;
        if (receipt?.success !== true) throw new Error("Unconfirmed memory configuration");
      }
      const summary = await sdk.invoke("memory_config.summary") as { enabled?: boolean } | null;
      if (!active()) return;
      if (typeof summary?.enabled !== "boolean") throw new Error("Invalid memory summary");
      configured.set(summary.enabled);
      if (enabled !== undefined) {
        feedback.set(summary.enabled === enabled
          ? "Memory configuration saved. Restart the Gateway to apply it."
          : "The Gateway reports a different memory configuration.");
      }
    } catch (error) {
      if (!active()) return;
      configured.set(null);
      feedback.set(error instanceof RpcError && error.code === -32000
        ? "Memory settings require administrator permission."
        : "The Gateway did not confirm the memory configuration.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Gateway memory</Text>
      <If when={configured() !== null} else={
        <Button disabled={busy()} onPress={() => void load()}><Text>Open Gateway memory settings</Text></Button>
      }>
        <Text>{configured() ? "Memory is configured on." : "Memory is configured off."}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={busy()} onPress={() => void load(!configured())}>
            <Text>{configured() ? "Turn memory off" : "Turn memory on"}</Text>
          </Button>
          <Button disabled={busy()} onPress={() => void load()}><Text>Refresh memory configuration</Text></Button>
        </View>
      </If>
      <If when={feedback()}><Text>{feedback()}</Text></If>
    </View>
  );
}
