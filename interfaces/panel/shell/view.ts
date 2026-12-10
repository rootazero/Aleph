// The shape `PanelModel.view` returns (`src/lib.rs`).

export type PanelTab = {
  key: string;
  label: string;
  icon: string;
  status: "enabled" | "disabled" | "incompatible" | "failed";
  statusDetail: string | null;
  permissions: string[];
  sourceKey: { plugin_id: string; tab_id: string };
  integrity: string | null;
  renderer: "tsx" | "dom";
};

export type Slot = {
  key: string;
  state: "live" | "unavailable";
  renderer: "tsx" | "dom";
};

export type LayoutSave = "idle" | "saving" | "saved" | "failed" | "unread";

export type PanelView = {
  revision: number;
  projectGeneration: number;
  voiceAvailable: boolean;
  tabs: PanelTab[];
  slots: Slot[];
  layout: { order: string[]; hidden: string[]; active: string | null };
  stored: string;
  repair: "corrupt" | "unknown_version" | null;
  projectionError: string | null;
};

export const CHINESE_TABS: Record<string, string> = {
  "aleph:overview": "仪表盘",
  "aleph:chat": "对话",
  "aleph:sessions": "会话",
  "aleph:projects": "项目",
  "aleph:agents": "智能体",
  "aleph:teams": "团队",
  "aleph:memory-nebula": "记忆",
  "aleph:capabilities": "能力",
  "aleph:terminal": "终端",
};

export function localizedTabLabel(key: string, label: string, chinese: boolean): string {
  return (chinese ? CHINESE_TABS[key] : undefined) ?? label;
}

export function tabLabel(view: PanelView | null, key: string, chinese: boolean): string {
  return localizedTabLabel(key, view?.tabs.find((tab) => tab.key === key)?.label ?? key, chinese);
}
