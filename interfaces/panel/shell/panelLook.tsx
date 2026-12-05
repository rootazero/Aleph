import { Text, type JSX, type Theme } from "nsh";
import { Button } from "nsh/base";

// Frame roles shared by the desktop workbench and compact navigation.
export const PANEL_NAVIGATION = "shrink-0 border-r border-sidebar-border bg-sidebar";
export const PANEL_CONTENT = "min-w-0 flex-1 bg-background";
export const PANEL_HEADING = "text-2xl font-semibold text-foreground";
export const PANEL_FIELD = "rounded-(--radius) border border-input bg-background px-2 py-1.5 text-sm text-foreground focus-visible:border-ring";
export const PANEL_CONTROL = "rounded-(--radius) border border-border px-2 py-1 text-foreground hover:bg-accent focus-visible:border-ring disabled:opacity-40";

export function SidebarAction(props: {
  label: string;
  onPress: () => void;
  selected?: boolean;
  class?: string;
  children: JSX.Element;
}) {
  return <Button accessibilityLabel={props.label} selected={props.selected}
    onPress={props.onPress} class={`w-full justify-start rounded-(--radius) border border-transparent px-2 py-1.5 focus-visible:border-ring ${props.class ?? ""} ${
      props.selected ? "bg-sidebar-accent" : "hover:bg-muted active:bg-muted"
    }`}>
    {props.children}
  </Button>;
}

export function SidebarLabel(props: { children: string }) {
  return <Text class="text-[13px] text-sidebar-foreground">{props.children}</Text>;
}

const CHINESE_TABS: Record<string, string> = {
  "aleph:overview": "概览",
  "aleph:chat": "对话",
  "aleph:sessions": "会话",
  "aleph:projects": "项目",
  "aleph:agents": "智能体",
  "aleph:teams": "团队",
  "aleph:memory-nebula": "记忆",
  "aleph:capabilities": "能力",
  "aleph:terminal": "终端",
  "aleph:voice": "语音",
};

function rgb(value: string | number | undefined) {
  return typeof value === "string" && /^#[\da-f]{6}$/i.test(value) ? Number.parseInt(value.slice(1), 16) : undefined;
}

export function windowTopColors(theme: Theme | undefined, dark: boolean) {
  const tokens = theme?.cssVars[dark ? "dark" : "light"];
  const background = rgb(tokens?.background);
  const sidebar = rgb(tokens?.sidebar);
  const divider = rgb(tokens?.["sidebar-border"]);
  if (background === undefined || sidebar === undefined || divider === undefined) return undefined;
  return { background, sidebar, divider };
}

export function tabLabel(key: string, label: string, chinese: boolean) {
  return (chinese ? CHINESE_TABS[key] : undefined) ?? label;
}
