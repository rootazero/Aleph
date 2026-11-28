import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import { DashboardMetrics } from "./DashboardMetrics";
import { Runtimes } from "./Runtimes";

type Health = { status?: string };

export function Overview(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const health = signal<Health | null>(null);
  const latency = signal<number | null>(null);
  const unreachable = signal(false);
  const runtimes = signal(false);
  let read = 0;
  cleanup(() => { read += 1; });

  async function refresh() {
    const request = ++read;
    const started = Date.now();
    try {
      const result = await sdk.invoke("health") as Health;
      if (request !== read || !sdk.active()) return;
      health.set(result);
      latency.set(Date.now() - started);
      unreachable.set(false);
    } catch {
      if (request !== read || !sdk.active()) return;
      health.set(null);
      latency.set(null);
      unreachable.set(true);
    }
  }

  const unsubscribe = sdk.subscribe((state) => {
    if (state.state === "connected") void refresh();
  });
  cleanup(unsubscribe);
  void refresh();

  return (
    <If when={runtimes()} else={
      <Scroll class="flex-1" scrollbar>
        <View class="gap-3 p-4">
          <View class="gap-1">
            <Text class="text-foreground">Gateway: {health()?.status ?? (unreachable() ? "unreachable" : "checking…")}</Text>
            <Text class="text-muted-foreground">{sdk.connection().endpoint}</Text>
            <If when={latency() !== null}><Text class="text-muted-foreground">Gateway round trip · {latency()} ms</Text></If>
          </View>
          <DashboardMetrics sdk={sdk} />
          <Button onPress={() => runtimes.set(true)}><Text>Open runtimes</Text></Button>
        </View>
      </Scroll>
    }>
      <Runtimes sdk={sdk} onClose={() => runtimes.set(false)} />
    </If>
  );
}
