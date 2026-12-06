import { cleanup, signal, Text, View, type JSX } from "nsh";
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

function usage(used: number, total: number, unavailable: string): string {
  const gibibytes = (bytes: number) => (bytes / (1024 ** 3)).toFixed(1);
  return total > 0 ? `${gibibytes(used)} / ${gibibytes(total)} GiB` : unavailable;
}

function uptime(seconds: number, chinese: boolean): string {
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  return chinese ? `${days} 天 ${hours % 24} 小时 ${minutes % 60} 分钟` : `${days}d ${hours % 24}h ${minutes % 60}m`;
}

export function DashboardMetrics(props: { sdk: PanelSdk; chinese: () => boolean; afterInitialRead: () => JSX.Element }) {
  const { sdk } = props;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const displayedUsage = (used: number, total: number) => usage(used, total, label("不可用", "Unavailable"));
  const system = signal<SystemInfo | null>(null);
  const memory = signal<MemoryStats | null>(null);
  const pending = signal(false);
  const initialReadComplete = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function refresh() {
    if (pending() || !sdk.active()) return;
    pending.set(true);
    // Keep the passive reads to one in-flight request while Chat and other modules switch in.
    const info = await sdk.invoke("system.info").then((result) => result as SystemInfo, () => null);
    if (!mounted || !sdk.active()) return;
    system.set(info);
    const stats = await sdk.invoke("memory.stats", { agent_id: "main" }).then((result) => result as MemoryStats, () => null);
    if (!mounted || !sdk.active()) return;
    memory.set(stats);
    pending.set(false);
    initialReadComplete.set(true);
  }

  void refresh();
  return (
    <View class="gap-3">
      <Button onPress={() => void refresh()} disabled={pending()}><Text>{label("刷新系统概览", "Refresh system overview")}</Text></Button>
      <View class="gap-2 rounded-md border border-border p-3">
        <Text class="font-semibold text-foreground">{label("网关系统", "Gateway system")}</Text>
        <If when={system()} else={<Text class="text-muted-foreground">{pending()
          ? label("正在检查系统…", "Checking system…") : label("系统指标不可用。", "System metrics are unavailable.")}</Text>}>
          {(info) => <View class="gap-1">
            <Text class="text-foreground">{label("版本", "Version")} · {info().version}</Text>
            <Text class="text-foreground">{label("平台", "Platform")} · {info().platform}</Text>
            <Text class="text-foreground">{label("运行时长", "Uptime")} · {uptime(info().uptime_secs, props.chinese())}</Text>
            <Text class="text-foreground">CPU · {info().cpu_usage_percent.toFixed(1)}% · {info().cpu_count}{label(" 个逻辑核心", " logical cores")}</Text>
            <Text class="text-foreground">{label("内存", "Memory")} · {displayedUsage(info().memory_used_bytes, info().memory_total_bytes)}</Text>
            <Text class="text-foreground">{label("磁盘", "Disk")} · {displayedUsage(info().disk_used_bytes, info().disk_total_bytes)}</Text>
          </View>}
        </If>
      </View>
      <View class="gap-2 rounded-md border border-border p-3">
        <Text class="font-semibold text-foreground">{label("主智能体记忆", "Main Agent memory")}</Text>
        <If when={memory()} else={<Text class="text-muted-foreground">{pending()
          ? label("正在检查记忆…", "Checking memory…") : label("记忆计数不可用。", "Memory counts are unavailable.")}</Text>}>
          {(stats) => <Text class="text-foreground">{stats().totalFacts}{label(" 条事实", " facts")} · {stats().totalMemories}{label(" 条记忆", " memories")}</Text>}
        </If>
      </View>
      <If when={initialReadComplete()}>{() => props.afterInitialRead()}</If>
    </View>
  );
}
