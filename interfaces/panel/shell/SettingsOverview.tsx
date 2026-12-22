import { cleanup, openUrl, signal, Text, View } from "nsh";
import { PanelAction, PanelHeading, PanelSection, touchLayout } from "../ui";
import { claimBandTitle } from "../ui/titleBandModel";
import type { PanelSdk } from "./sdk";
import type { SettingsSection } from "./settingsSections";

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
// One glance answers "is Aleph ready?": green done, amber waiting on the
// user, grey unknown. The words beside the dot say the same for screen readers.
const STATUS_DOT: Record<Status, string> = {
  loading: "bg-muted-foreground/40",
  ready: "bg-emerald-500",
  setup: "bg-amber-500",
  unavailable: "bg-muted-foreground/40",
  offline: "bg-muted-foreground/40",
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

  const status = (section: SettingsSection): Status => statuses()[section] ?? (sdk ? "loading" : "offline");
  const title = () => props.chinese() ? "设置概览" : "Settings overview";
  claimBandTitle(title);
  return <View class="gap-3">
    <If when={touchLayout()}>
      <View accessible accessibilityLabel={title()}>
        <PanelHeading level={1}>{title()}</PanelHeading>
      </View>
    </If>
    <PanelSection gap="gap-0">
      <Each of={CHECKS} key={(check) => check.section}>
        {(check) => <View class={`min-h-10 flex-row items-center gap-2.5 ${check().section === CHECKS[0].section ? "" : "border-t border-border"}`}>
          <View accessibilityElementsHidden class={`size-1.5 shrink-0 rounded-full ${STATUS_DOT[status(check().section)]}`} />
          <Text class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">{check().title[language()]}</Text>
          <Text class="text-xs text-muted-foreground">{STATUS_TEXT[status(check().section)][language()]}</Text>
          <PanelAction tone="quiet" accessibilityLabel={check().action[language()]} onPress={() => props.openSection(check().section)}
            class="-mr-1.5">
            <Text class="text-xs text-primary">{props.chinese() ? "设置 ›" : "Set up ›"}</Text>
          </PanelAction>
        </View>}
      </Each>
    </PanelSection>
    <View class="flex-row flex-wrap items-center gap-x-1 gap-y-1">
      <Text class="mr-1 text-xs text-muted-foreground">{props.chinese() ? "帮助" : "Help"}</Text>
      <Each of={HELP} key={(item) => item.url}>
        {(item) => <PanelAction tone="quiet" accessibilityLabel={item().label[language()]} onPress={() => void openHelp(item().url)}>
          <Text class="text-xs">{item().label[language()]}</Text>
        </PanelAction>}
      </Each>
    </View>
    <If when={linkFailed()}>
      <Text accessibilityLiveRegion="polite" class="text-xs text-destructive">{props.chinese() ? "无法打开链接。" : "Could not open the link."}</Text>
    </If>
  </View>;
}
