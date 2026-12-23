import { type Translator, type MessageRef, messageSignal } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PANEL_PAGE_BODY, PanelAction, PanelEmpty, PanelHeader, PanelSelect, PanelStatus } from "../ui";
import { RpcError, type PanelSdk } from "../shell/sdk";

const LEVELS = ["All", "Error", "Warn", "Info", "Debug", "Trace"] as const;
const LIMITS = ["50", "100", "200", "500"] as const;
const LIMIT_ITEMS = LIMITS.map(value => ({ value, title: value }));
type Level = (typeof LEVELS)[number];
type Limit = (typeof LIMITS)[number];
type LogTail = { logs: string[]; file?: string | null };
const levelLabels: Record<Level, (t: Translator) => string> = {
  All: t => t("operations.panel.all"), Error: t => t("operations.panel.error"), Warn: t => t("operations.panel.warn"), Info: t => t("operations.panel.info"), Debug: t => t("operations.panel.debug"), Trace: t => t("operations.panel.trace"),
};

export function GatewayLogs(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const level = signal<Level>("All");
  const limit = signal<Limit>("100");
  const data = signal<LogTail | null>(null);
  const loading = signal(false);
  const error = messageSignal(props.t);
  let version = 0;
  cleanup(() => { version += 1; });

  async function load(keepRows = false) {
    if (!sdk.active()) return;
    const request = ++version;
    const current = () => version === request && sdk.active();
    const filter = level();
    if (!keepRows) data.set(null);
    loading.set(true);
    error.set("");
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
      const message: MessageRef = failure instanceof RpcError && failure.code === -32000
        ? { key: "operations.panel.gateway_logs_require_administrator_permission", args: undefined }
        : { key: "operations.panel.could_not_load_gateway_logs_request_fewer_lines_or_choose", args: undefined };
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
    <PanelHeader title={t("operations.panel.server_logs")}>
      <PanelAction onPress={() => void load(true)} disabled={loading()} label={t("operations.panel.refresh_gateway_logs")} />
    </PanelHeader>
    <View class={PANEL_PAGE_BODY}>
      <Text class="text-sm text-muted-foreground">{t("operations.panel.view_recent_log_output_from_aleph_core")}</Text>
      <View class="shrink-0 flex-row flex-wrap items-end gap-3">
        <View class="min-w-32 gap-1">
          <Text class="text-xs text-muted-foreground">{t("operations.panel.level")}</Text>
          <PanelSelect label={t("operations.panel.log_level")} value={level()} disabled={false}
            items={LEVELS.map(value => ({ value, title: levelLabels[value](t) }))} onChange={value => {
              const selected = LEVELS.find(option => option === value);
              if (selected && selected !== level()) {
                level.set(selected);
                void load();
              }
            }} />
        </View>
        <View class="min-w-24 gap-1">
          <Text class="text-xs text-muted-foreground">{t("operations.panel.lines")}</Text>
          <PanelSelect label={t("operations.panel.log_lines")} value={limit()} disabled={false} items={LIMIT_ITEMS}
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
      {/* The log is an inset well on the pane: muted ground, no card border. */}
      <Scroll class="min-h-0 min-w-0 flex-1 rounded-(--radius) bg-muted" scrollbar>
        <View class="min-w-0 gap-1 p-3" selectable>
          <If when={loading()}><PanelStatus message={t("operations.panel.loading_gateway_logs")} /></If>
          <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
          <If when={data()}>{(tail) => <>
            <If when={tail().logs.length === 0}><PanelEmpty text={t("operations.panel.no_log_entries")} /></If>
            <Each of={tail().logs.map((line, index) => ({ line, index }))} key={(entry) => entry.index}>
              {(entry) => <Text class={`min-w-0 font-mono text-xs ${severityClass(entry().line)}`}>{entry().line}</Text>}
            </Each>
          </>}</If>
        </View>
      </Scroll>
    </View>
  </>;
}
