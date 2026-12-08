import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelHeader } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
import { RpcError, type PanelSdk } from "../shell/sdk";

const LEVELS = ["All", "Error", "Warn", "Info", "Debug", "Trace"] as const;
const LIMITS = ["50", "100", "200", "500"] as const;
const LIMIT_ITEMS = LIMITS.map(value => ({ value, title: value }));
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
  const limit = signal<Limit>("100");
  const data = signal<LogTail | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let version = 0;
  cleanup(() => { version += 1; });

  async function load(keepRows = false) {
    if (!sdk.active()) return;
    const request = ++version;
    const current = () => version === request && sdk.active();
    const filter = level();
    if (!keepRows) data.set(null);
    loading.set(true);
    error.set(null);
    try {
      const lines = Number(limit());
      const result = await sdk.invoke("daemon.logs", filter === "All"
        ? { lines } : { lines, level: filter.toLowerCase() }) as LogTail | null;
      if (!current()) return;
      if (!Array.isArray(result?.logs)) throw new Error("Missing Gateway logs");
      data.set(result);
    } catch (failure) {
      if (!current()) return;
      data.set(null);
      const message = failure instanceof RpcError && failure.code === -32000
        ? t("Gateway logs require administrator permission.", "查看 Gateway 日志需要管理员权限。")
        : t("Could not load Gateway logs. Request fewer lines or choose a specific level.", "无法加载 Gateway 日志。请减少查询行数或选择具体级别。");
      error.set(message);
    } finally {
      if (current()) loading.set(false);
    }
  }

  cleanup(sdk.on("connection.stale", () => void load()));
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
  return <>
    <PanelHeader title={t("Server Logs", "服务器日志")}>
      <PanelAction onPress={() => void load(true)} disabled={loading()}><Text>{t("Refresh Gateway logs", "刷新 Gateway 日志")}</Text></PanelAction>
    </PanelHeader>
    <View class={PANEL_PAGE_BODY}>
      <Text class="text-muted-foreground">{t("View recent log output from Aleph Core.", "查看 Aleph Core 的最近日志输出。")}</Text>
      <View class="shrink-0 flex-row flex-wrap items-end gap-3">
        <View class="min-w-32 gap-1">
          <Text class="text-xs text-muted-foreground">{t("Level", "级别")}</Text>
          <SettingsSelect label={t("Log level", "日志级别")} value={level()} disabled={false}
            items={LEVELS.map(value => ({ value, title: t(value, LEVEL_LABELS_ZH[value]) }))} onChange={value => {
              const selected = LEVELS.find(option => option === value);
              if (selected && selected !== level()) {
                level.set(selected);
                void load();
              }
            }} />
        </View>
        <View class="min-w-24 gap-1">
          <Text class="text-xs text-muted-foreground">{t("Lines", "行数")}</Text>
          <SettingsSelect label={t("Log lines", "日志行数")} value={limit()} disabled={false} items={LIMIT_ITEMS}
            onChange={value => {
              const selected = LIMITS.find(option => option === value);
              if (selected && selected !== limit()) {
                limit.set(selected);
                void load();
              }
            }} />
        </View>
      </View>
      <If when={data()?.file}>{(file) => <Text class="shrink-0 font-mono text-xs text-muted-foreground">{file()}</Text>}</If>
      <Scroll class={`${PANEL_CARD} min-h-0 min-w-0 flex-1 bg-muted`} scrollbar>
        <View class="min-w-0 gap-1 p-3" selectable>
          <If when={loading()}><Text class="text-muted-foreground">{t("Loading Gateway logs…", "正在加载 Gateway 日志…")}</Text></If>
          <If when={error()}><Text class="text-destructive">{error()}</Text></If>
          <If when={data()}>{(tail) => <>
            <If when={tail().logs.length === 0}><Text class="text-muted-foreground">{t("No log entries.", "没有日志条目。")}</Text></If>
            <Each of={tail().logs.map((line, index) => ({ line, index }))} key={(entry) => entry.index}>
              {(entry) => <Text class={`min-w-0 font-mono text-xs ${severityClass(entry().line)}`}>{entry().line}</Text>}
            </Each>
          </>}</If>
        </View>
      </Scroll>
    </View>
  </>;
}
