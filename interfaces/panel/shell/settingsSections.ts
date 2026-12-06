type Page = readonly [id: string, english: string, chinese: string];

export const SETTINGS_GROUPS = [
  { title: ["Basic", "基础"], pages: [
    ["general", "General", "常规"], ["appearance", "Appearance", "外观"],
    ["behavior", "Behavior", "行为"], ["shortcuts", "Shortcuts", "快捷键"],
    ["menu", "Tab layout", "页签布局"], ["sessions", "Session history", "会话历史"],
  ] },
  { title: ["AI", "AI"], pages: [
    ["providers", "Model providers", "模型提供商"], ["embedding-providers", "Embedding", "嵌入"],
    ["reranking-providers", "Reranking", "重排序"], ["generation-providers", "Generation", "生成"],
    ["search", "Search", "搜索"], ["memory", "Memory", "记忆"],
  ] },
  { title: ["Channels", "频道"], pages: [["channels", "Channels", "频道管理"]] },
  { title: ["Extensions", "扩展"], pages: [
    ["mcp", "MCP", "MCP"], ["plugins", "Plugins", "插件"], ["skills", "Skills", "技能"],
    ["acp", "ACP", "ACP"], ["browser", "Browser", "浏览器"],
    ["commands", "Built-in commands", "内置命令"], ["capability-groups", "Capability groups", "能力组"],
  ] },
  { title: ["Advanced", "高级"], pages: [
    ["policies", "Policies", "策略"], ["security", "Security", "安全"],
    ["execution", "Execution", "执行"], ["workspaces", "Workspaces", "工作区"],
  ] },
  { title: ["Services & Cluster", "服务与集群"], pages: [["network", "Network & Cluster", "网络与集群"]] },
] as const satisfies readonly { title: readonly [string, string]; pages: readonly Page[] }[];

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
