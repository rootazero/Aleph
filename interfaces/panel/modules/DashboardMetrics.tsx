import { cleanup, signal, Text, View, type JSX } from "nsh";
import { Progress } from "nsh/base";
import { PanelAction, PanelSection, PanelStatus } from "../ui";
import { RpcError, type PanelSdk } from "../shell/sdk";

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
type Reading<T> = { value: T } | { unavailable: true; denied: boolean } | null;

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function readSystem(value: unknown): SystemInfo | null {
  const info = value as Partial<SystemInfo> | null;
  if (!info || typeof info.version !== "string" || typeof info.platform !== "string" ||
      typeof info.cpu_usage_percent !== "number" || !Number.isFinite(info.cpu_usage_percent)) return null;
  return [info.uptime_secs, info.cpu_count, info.memory_used_bytes, info.memory_total_bytes,
    info.disk_used_bytes, info.disk_total_bytes].every(isCount) ? info as SystemInfo : null;
}

function usage(used: number, total: number) {
  const gibibytes = (bytes: number) => (bytes / (1024 ** 3)).toFixed(1);
  return `${gibibytes(used)} / ${gibibytes(total)} GiB`;
}

function uptime(seconds: number) {
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  return `${Math.floor(hours / 24)}d ${hours % 24}h ${minutes % 60}m`;
}

function Metric(props: { label: string; value: string }) {
  return <View class="min-w-32 flex-1">
    <PanelSection gap="gap-1">
      <Text class="text-sm text-muted-foreground">{props.label}</Text>
      <Text class="text-lg font-semibold tabular-nums text-foreground">{props.value}</Text>
    </PanelSection>
  </View>;
}

function Resource(props: { label: string; value: string; percent: number | null }) {
  return <View class="gap-1">
    <View class="flex-row items-center justify-between gap-2">
      <Text class="text-sm text-foreground">{props.label}</Text>
      <Text class="text-sm tabular-nums text-muted-foreground">{props.value}</Text>
    </View>
    <If when={props.percent !== null}>
      <Progress value={Math.min(100, Math.max(0, props.percent ?? 0))} accessibilityLabel={props.label} />
    </If>
  </View>;
}

export function DashboardMetrics(props: { sdk: PanelSdk; chinese: () => boolean; afterInitialRead: () => JSX.Element }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const health = signal<Reading<{ status: string; latency: number }>>(null);
  const system = signal<Reading<SystemInfo>>(null);
  const memory = signal<Reading<MemoryStats>>(null);
  const activity = signal<Reading<number>>(null);
  const readingMetrics = signal(false);
  const initialReadComplete = signal(false);
  let mounted = true;
  let healthRequest = 0;
  cleanup(() => { mounted = false; });
  const pending = () => [health(), system(), memory(), activity()].some((state) => state === null);

  async function read<T>(method: string, params: Record<string, unknown>, decode: (value: unknown) => T | null,
    set: (reading: Reading<T>) => void) {
    set(null);
    try {
      const value = decode(await sdk.invoke(method, params));
      if (mounted && sdk.active()) set(value === null ? { unavailable: true, denied: false } : { value });
    } catch (error) {
      if (mounted && sdk.active()) set({ unavailable: true, denied: error instanceof RpcError && error.code === -32000 });
    }
  }

  function refreshHealth() {
    const started = Date.now();
    const request = ++healthRequest;
    void read("health", {}, (value) => {
      const status = (value as { status?: unknown } | null)?.status;
      return typeof status === "string" ? { status, latency: Date.now() - started } : null;
    }, (value) => { if (request === healthRequest) health.set(value); });
  }

  async function refresh() {
    if (readingMetrics() || !mounted || !sdk.active()) return;
    readingMetrics.set(true);
    refreshHealth();
    // Pace passive queries as other modules start their own reads during navigation.
    await read("system.info", {}, readSystem, system.set);
    if (!mounted || !sdk.active()) return;
    await read("memory.stats", { agent_id: "main" }, (value) => {
      const stats = value as Partial<MemoryStats> | null;
      return isCount(stats?.totalFacts) && isCount(stats.totalMemories)
        ? { totalFacts: stats.totalFacts, totalMemories: stats.totalMemories } : null;
    }, memory.set);
    if (!mounted || !sdk.active()) return;
    await read("activity.stats", {}, (value) => {
      const total = (value as { active_total?: unknown } | null)?.active_total;
      return isCount(total) ? total : null;
    }, activity.set);
    if (!mounted || !sdk.active()) return;
    readingMetrics.set(false);
    initialReadComplete.set(true);
  }

  const loading = () => t("Checking…", "正在读取…");
  const unavailable = () => t("Unavailable", "不可用");
  const display = <T,>(reading: Reading<T>, format: (value: T) => string) => {
    if (reading === null) return loading();
    if ("value" in reading) return format(reading.value);
    return reading.denied ? t("Administrator access required", "需要管理员权限") : unavailable();
  };
  const info = () => {
    const reading = system();
    return reading && "value" in reading ? reading.value : null;
  };
  const memoryLabel = (stats: MemoryStats) => t(`${stats.totalFacts} facts · ${stats.totalMemories} memories`,
    `${stats.totalFacts} 条事实 · ${stats.totalMemories} 条记忆`);
  const service = () => {
    const reading = health();
    return reading && "value" in reading ? reading.value.status : reading === null
      ? t("checking…", "正在读取…") : t("unreachable", "无法连接");
  };
  cleanup(sdk.subscribe((state) => { if (state.state === "connected") refreshHealth(); }));
  void refresh();

  return <View class="gap-3">
    <View class="flex-row flex-wrap gap-2">
      <Metric label={t("Active tasks", "活跃任务")} value={display(activity(), String)} />
      <Metric label={t("CPU usage", "CPU 使用率")} value={display(system(), (value) => `${value.cpu_usage_percent.toFixed(1)}%`)} />
      <Metric label="Memory Vault" value={display(memory(), memoryLabel)} />
      <Metric label={t("Gateway round trip", "Gateway 往返")} value={display(health(), (value) => `${value.latency} ms`)} />
    </View>
    <PanelAction class="self-start" onPress={() => void refresh()} disabled={pending()}
      label={t("Refresh system overview", "刷新系统概览")} />
    <View class="flex-row flex-wrap gap-2">
      <View class="min-w-52 flex-1"><PanelSection>
        <Text class="text-sm font-semibold text-foreground">{t("Gateway services", "Gateway 服务")}</Text>
        <Text class="text-foreground">{t(`Gateway: ${service()}`, `Gateway 状态：${service()}`)}</Text>
        <Text class="text-muted-foreground">{sdk.connection().endpoint}</Text>
        <Text class="text-sm font-semibold text-foreground">{t("Gateway system", "网关系统")}</Text>
        <If when={info()} else={<PanelStatus message={display(system(), String)} />}>
          {(value) => <View class="gap-1">
            <Text class="text-foreground">{t("Version", "版本")} · {value().version}</Text>
            <Text class="text-foreground">{t("Platform", "平台")} · {value().platform}</Text>
            <Text class="text-foreground">{t("Uptime", "运行时间")} · {uptime(value().uptime_secs)}</Text>
          </View>}
        </If>
      </PanelSection></View>
      <View class="min-w-52 flex-1"><PanelSection>
        <Text class="text-sm font-semibold text-foreground">{t("Resource utilization", "资源利用率")}</Text>
        <If when={info()} else={<PanelStatus message={display(system(), String)} />}>
          {(value) => <View class="gap-2">
            <Resource label="CPU" value={t(`${value().cpu_usage_percent.toFixed(1)}% · ${value().cpu_count} logical cores`,
              `${value().cpu_usage_percent.toFixed(1)}% · ${value().cpu_count} 个逻辑核心`)} percent={value().cpu_usage_percent} />
            <Resource label={t("Memory", "内存")} value={value().memory_total_bytes > 0
              ? usage(value().memory_used_bytes, value().memory_total_bytes) : unavailable()}
              percent={value().memory_total_bytes > 0 ? 100 * value().memory_used_bytes / value().memory_total_bytes : null} />
            <Resource label={t("Disk", "磁盘")} value={value().disk_total_bytes > 0
              ? usage(value().disk_used_bytes, value().disk_total_bytes) : unavailable()}
              percent={value().disk_total_bytes > 0 ? 100 * value().disk_used_bytes / value().disk_total_bytes : null} />
          </View>}
        </If>
      </PanelSection></View>
    </View>
    <If when={initialReadComplete()}>{() => props.afterInitialRead()}</If>
  </View>;
}
