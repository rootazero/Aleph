import { cleanup, openUrl, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "./sdk";
import type { SettingsSection } from "./settingsSections";
import { PANEL_HEADING } from "./panelLook";

const CHECKS = [
  {
    section: "providers",
    title: ["Model providers", "模型提供商"],
    action: ["Configure model providers", "配置模型提供商"],
    method: "providers.list",
    ready(value: unknown) {
      const result = value as { providers?: { enabled?: boolean; has_api_key?: boolean; verified?: boolean }[] } | null;
      if (!Array.isArray(result?.providers)) throw new Error("Provider directory unavailable");
      return result.providers.some((row) => row.enabled && (row.has_api_key || row.verified));
    },
  },
  {
    section: "generation-providers",
    title: ["Generation", "内容生成"],
    action: ["Configure generation", "配置内容生成"],
    method: "generation_providers.list",
    ready(value: unknown) {
      if (!Array.isArray(value)) throw new Error("Generation directory unavailable");
      return value.length > 0;
    },
  },
  {
    section: "memory",
    title: ["Memory", "记忆"],
    action: ["Configure memory", "配置记忆"],
    method: "memory_config.summary",
    ready(value: unknown) {
      const summary = value as { enabled?: boolean } | null;
      if (typeof summary?.enabled !== "boolean") throw new Error("Memory configuration unavailable");
      return summary.enabled;
    },
  },
] as const;

const HELP = [
  { url: "https://heyaleph.com", label: ["Aleph website", "Aleph 官网"] },
  { url: "https://docs.heyaleph.com", label: ["Documentation", "使用文档"] },
  { url: "https://github.com/rootazero/Aleph/issues/", label: ["Report an issue", "报告问题"] },
] as const;

type Status = "loading" | "ready" | "setup" | "unavailable" | "offline";
const STATUS_TEXT: Record<Status, readonly [string, string]> = {
  loading: ["Checking…", "正在检查…"],
  ready: ["Configured", "已配置"],
  setup: ["Setup needed", "待设置"],
  unavailable: ["Status unavailable", "无法读取状态"],
  offline: ["Gateway disconnected", "Gateway 未连接"],
};

export function SettingsOverview(props: {
  sdk: PanelSdk | null;
  chinese: () => boolean;
  openSection: (section: SettingsSection) => void;
}) {
  const sdk = props.sdk;
  const language = () => props.chinese() ? 1 : 0;
  const statuses = signal<Partial<Record<SettingsSection, Status>>>({});
  const linkFailed = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  if (sdk) {
    for (const check of CHECKS) {
      void sdk.invoke(check.method)
        .then((result) => update(check.section, check.ready(result) ? "ready" : "setup"))
        .catch(() => update(check.section, "unavailable"));
    }
  }

  function update(section: SettingsSection, status: Status) {
    if (mounted && sdk?.active()) statuses.set({ ...statuses(), [section]: status });
  }

  async function openHelp(url: string) {
    const opened = await openUrl(url).then((result) => result.opened, () => false);
    if (mounted) linkFailed.set(!opened);
  }

  return <View class="gap-4">
    <Text accessibilityLabel={props.chinese() ? "设置概览" : "Settings overview"} class={PANEL_HEADING}>
      {props.chinese() ? "设置概览" : "Settings overview"}
    </Text>
    <Each of={CHECKS} key={(check) => check.section}>
      {(check) => <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-card p-4">
        <View class="gap-1">
          <Text class="font-semibold text-foreground">{check().title[language()]}</Text>
          <Text class="text-sm text-muted-foreground">
            {STATUS_TEXT[statuses()[check().section] ?? (sdk ? "loading" : "offline")][language()]}
          </Text>
        </View>
        <Button accessibilityLabel={check().action[language()]} onPress={() => props.openSection(check().section)}>
          <Text>{check().action[language()]}</Text>
        </Button>
      </View>}
    </Each>
    <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
      <Text class="font-semibold text-foreground">{props.chinese() ? "帮助" : "Help"}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Each of={HELP} key={(item) => item.url}>
          {(item) => <Button onPress={() => void openHelp(item().url)}><Text>{item().label[language()]}</Text></Button>}
        </Each>
      </View>
      <If when={linkFailed()}>
        <Text class="text-destructive">{props.chinese() ? "无法打开链接。" : "Could not open the link."}</Text>
      </If>
    </View>
  </View>;
}
