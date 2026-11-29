import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type SystemInfo = {
  version: string;
  platform: string;
  uptime_secs: number;
  cpu_usage_percent: number;
  cpu_count: number;
  memory_used_bytes: number;
  memory_total_bytes: number;
  disk_used_bytes: number;
  disk_total_bytes: number;
};
type MemoryStats = { totalFacts: number; totalMemories: number };

function usage(used: number, total: number): string {
  const gibibytes = (bytes: number) => (bytes / (1024 ** 3)).toFixed(1);
  return total > 0 ? `${gibibytes(used)} / ${gibibytes(total)} GiB` : "Unavailable";
}

function uptime(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  return `${days}d ${hours % 24}h ${minutes % 60}m`;
}

export function DashboardMetrics(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const system = signal<SystemInfo | null>(null);
  const memory = signal<MemoryStats | null>(null);
  const pending = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function refresh() {
    if (pending() || !sdk.active()) return;
    pending.set(true);
    const [info, stats] = await Promise.allSettled([
      sdk.invoke("system.info"),
      sdk.invoke("memory.stats", { agent_id: "main" }),
    ]);
    if (!mounted || !sdk.active()) return;
    system.set(info.status === "fulfilled" ? info.value as SystemInfo : null);
    memory.set(stats.status === "fulfilled" ? stats.value as MemoryStats : null);
    pending.set(false);
  }

  void refresh();
  return (
    <View class="gap-3">
      <Button onPress={() => void refresh()} disabled={pending()}><Text>Refresh system overview</Text></Button>
      <View class="gap-2 rounded-md border border-border p-3">
        <Text class="font-semibold text-foreground">Gateway system</Text>
        <If when={system()} else={<Text class="text-muted-foreground">{pending() ? "Checking system…" : "System metrics are unavailable."}</Text>}>
          {(info) => <View class="gap-1">
            <Text class="text-foreground">Version · {info().version}</Text>
            <Text class="text-foreground">Platform · {info().platform}</Text>
            <Text class="text-foreground">Uptime · {uptime(info().uptime_secs)}</Text>
            <Text class="text-foreground">CPU · {info().cpu_usage_percent.toFixed(1)}% · {info().cpu_count} logical cores</Text>
            <Text class="text-foreground">Memory · {usage(info().memory_used_bytes, info().memory_total_bytes)}</Text>
            <Text class="text-foreground">Disk · {usage(info().disk_used_bytes, info().disk_total_bytes)}</Text>
          </View>}
        </If>
      </View>
      <View class="gap-2 rounded-md border border-border p-3">
        <Text class="font-semibold text-foreground">Main Agent memory</Text>
        <If when={memory()} else={<Text class="text-muted-foreground">{pending() ? "Checking memory…" : "Memory counts are unavailable."}</Text>}>
          {(stats) => <Text class="text-foreground">{stats().totalFacts} facts · {stats().totalMemories} memories</Text>}
        </If>
      </View>
    </View>
  );
}
