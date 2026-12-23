import type { Translator } from "../i18n";
type Page = readonly [id: string, label: (t: Translator) => string];

export const SETTINGS_GROUPS = [
  { id: "settings_sections_basic", title: (t: Translator) => t("settings.panel.settings_sections_basic"), pages: [
    ["general", (t: Translator) => t("settings.panel.page_general")], ["appearance", (t: Translator) => t("settings.panel.page_appearance")],
    ["behavior", (t: Translator) => t("settings.panel.page_behavior")], ["shortcuts", (t: Translator) => t("settings.panel.page_shortcuts")],
    ["menu", (t: Translator) => t("settings.panel.page_menu")], ["sessions", (t: Translator) => t("settings.panel.page_sessions")],
  ] },
  { id: "settings_sections_ai", title: (t: Translator) => t("settings.panel.settings_sections_ai"), pages: [
    ["providers", (t: Translator) => t("settings.panel.settings_overview_model_providers")], ["embedding-providers", (t: Translator) => t("settings.panel.page_embedding_providers")],
    ["reranking-providers", (t: Translator) => t("settings.panel.page_reranking_providers")], ["generation-providers", (t: Translator) => t("settings.panel.page_generation_providers")],
    ["search", (t: Translator) => t("settings.panel.page_search")], ["memory", (t: Translator) => t("settings.panel.settings_overview_memory")],
  ] },
  { id: "settings_sections_channels", title: (t: Translator) => t("settings.panel.settings_sections_channels"), pages: [["channels", (t: Translator) => t("settings.panel.page_channels")]] },
  { id: "settings_sections_extensions", title: (t: Translator) => t("settings.panel.settings_sections_extensions"), pages: [
    ["mcp", (t: Translator) => t("settings.panel.page_mcp")], ["plugins", (t: Translator) => t("settings.panel.page_plugins")], ["skills", (t: Translator) => t("settings.panel.page_skills")],
    ["acp", (t: Translator) => t("settings.panel.page_acp")], ["browser", (t: Translator) => t("settings.panel.page_browser")],
    ["commands", (t: Translator) => t("settings.panel.page_commands")], ["capability-groups", (t: Translator) => t("settings.panel.page_capability_groups")],
  ] },
  { id: "settings_sections_advanced", title: (t: Translator) => t("settings.panel.settings_sections_advanced"), pages: [
    ["policies", (t: Translator) => t("settings.panel.page_policies")], ["security", (t: Translator) => t("settings.panel.page_security")],
    ["execution", (t: Translator) => t("settings.panel.page_execution")], ["workspaces", (t: Translator) => t("settings.panel.page_workspaces")],
  ] },
  { id: "settings_sections_services_cluster", title: (t: Translator) => t("settings.panel.settings_sections_services_cluster"), pages: [["network", (t: Translator) => t("settings.panel.page_network")]] },
] as const satisfies readonly { id: string; title: (t: Translator) => string; pages: readonly Page[] }[];

type SettingsPage = (typeof SETTINGS_GROUPS)[number]["pages"][number];
export type SettingsSection = SettingsPage[0] | "all" | `channels/${string}`;

const pages: readonly SettingsPage[] = SETTINGS_GROUPS.flatMap(({ pages }): readonly SettingsPage[] => pages);

export function isSettingsSection(value: unknown): value is SettingsSection {
  return typeof value === "string" && (
    value === "all" || pages.some(([id]) => id === value) || /^channels\/[a-z0-9_]+$/.test(value)
  );
}

export function settingsPage(section: SettingsSection) {
  return pages.find(([id]) => id === (section.startsWith("channels/") ? "channels" : section));
}
