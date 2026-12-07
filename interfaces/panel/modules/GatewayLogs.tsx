import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Radio, RadioGroup } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";

const LEVELS = ["All", "Error", "Warn", "Info", "Debug", "Trace"] as const;
const LIMITS = [50, 100, 200, 500] as const;
type Level = (typeof LEVELS)[number];
type Limit = (typeof LIMITS)[number];
type LogTail = { logs: string[]; file?: string | null };
const LEVEL_LABELS_ZH: Record<Level, string> = {
  All: "全部", Error: "错误", Warn: "警告", Info: "信息", Debug: "调试", Trace: "追踪",
};

export function GatewayLogs(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const level = signal<Level>("All");
  const limit = signal<Limit>(100);
  const data = signal<LogTail | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let version = 0;
  cleanup(() => { version += 1; });

  async function load() {
    if (!sdk.active()) return;
    const request = ++version;
    const current = () => version === request && sdk.active();
    const filter = level();
    data.set(null);
    loading.set(true);
    error.set(null);
    try {
      const result = await sdk.invoke("daemon.logs", filter === "All"
        ? { lines: limit() } : { lines: limit(), level: filter.toLowerCase() }) as LogTail | null;
      if (!current()) return;
      if (!Array.isArray(result?.logs)) throw new Error("Missing Gateway logs");
      data.set(result);
    } catch (failure) {
      if (!current()) return;
      const message = failure instanceof RpcError && failure.code === -32000
        ? t("Gateway logs require administrator permission.", "查看 Gateway 日志需要管理员权限。")
        : t("Could not load Gateway logs. Try a smaller window or a specific level.", "无法加载 Gateway 日志。请尝试缩小时间范围或指定级别。");
      error.set(message);
    } finally {
      if (current()) loading.set(false);
    }
  }

  void load();
  const severityClass = (line: string) => {
    const marker = line.match(/^(?:\d{4}-\d{2}-\d{2}(?:T| )\S+\s+)?(ERROR|WARN|INFO|DEBUG|TRACE)(?=\s|$)/)?.[1];
    switch (marker) {
      case "ERROR": return "text-destructive";
      case "WARN": return "text-amber-600 dark:text-amber-400";
      case "INFO": return "text-primary";
      case "DEBUG":
      case "TRACE": return "text-muted-foreground";
      default: return "text-foreground";
    }
  };
  return <View class="flex-1 gap-3 p-4">
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Text class="font-semibold text-foreground">{t("Gateway logs", "Gateway 日志")}</Text>
      <Button onPress={() => void load()} disabled={loading()}><Text>{t("Refresh Gateway logs", "刷新 Gateway 日志")}</Text></Button>
    </View>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-2">
        <Text class="text-muted-foreground">{t("Level", "级别")}</Text>
        <RadioGroup accessibilityLabel={t("Log level", "日志级别")} class="flex-row flex-wrap gap-2">
          <Each of={LEVELS} key={(option) => option}>
            {(option) => <Radio checked={level() === option()} accessibilityLabel={t(`${option()} level`, `${LEVEL_LABELS_ZH[option()]}级`)} onChange={({ checked }) => {
              if (checked && level() !== option()) {
                level.set(option());
                void load();
              }
            }}><Text>{t(option(), LEVEL_LABELS_ZH[option()])}</Text></Radio>}
          </Each>
        </RadioGroup>
        <Text class="text-muted-foreground">{t("Lines", "行数")}</Text>
        <RadioGroup accessibilityLabel={t("Log lines", "日志行数")} class="flex-row flex-wrap gap-2">
          <Each of={LIMITS} key={(option) => option}>
            {(option) => <Radio checked={limit() === option()} accessibilityLabel={t(`${option()} log lines`, `${option()} 行日志`)} onChange={({ checked }) => {
              if (checked && limit() !== option()) {
                limit.set(option());
                void load();
              }
            }}><Text>{option()}</Text></Radio>}
          </Each>
        </RadioGroup>
        <If when={loading()}><Text class="text-muted-foreground">{t("Loading Gateway logs…", "正在加载 Gateway 日志…")}</Text></If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <If when={data()}>{(tail) => <View class="gap-2">
          <If when={tail().file}><Text class="text-muted-foreground">{tail().file}</Text></If>
          <If when={tail().logs.length === 0}><Text class="text-muted-foreground">{t("No log entries.", "没有日志条目。")}</Text></If>
          <Each of={tail().logs.map((line, index) => ({ line, index }))} key={(entry) => entry.index}>
            {(entry) => <Text class={severityClass(entry().line)}>{entry().line}</Text>}
          </Each>
        </View>}</If>
      </View>
    </Scroll>
  </View>;
}
