import { cleanup, createAnimatedValue, effect, reduceMotion, Text, View, type JSX, type Theme } from "nsh";
import { Button, Tab, Tabs } from "nsh/base";

// Frame roles shared by the desktop workbench and compact navigation.
export const PANEL_NAVIGATION = "shrink-0 border-r border-sidebar-border bg-sidebar";
export const PANEL_CONTENT = "min-w-0 flex-1 bg-background";
export const PANEL_TRAILING_PANE = "min-h-0 min-w-0 flex-1 bg-background";
export const PANEL_HEADING = "text-2xl font-semibold text-foreground";
export const PANEL_FIELD = "rounded-(--radius) border border-input bg-background px-2 py-1.5 text-sm text-foreground focus-visible:border-ring";
export const PANEL_CONTROL = "rounded-(--radius) border border-border px-2 py-1 hover:bg-accent focus-visible:border-ring disabled:opacity-40";
export const PANEL_PAGE_BODY = "min-h-0 min-w-0 flex-1 gap-3 p-4";
export const PANEL_CARD = "rounded-(--radius) border border-border bg-card";
export const PANEL_DIVIDER = "border-border";
export const PANEL_POPOVER = "rounded-(--radius) border border-border bg-popover shadow-lg";

export function PanelWorkspace(props: { title: () => string; children: JSX.Element }) {
  return (
    <View class="min-h-0 min-w-0 flex-1 bg-background">
      <View role="header" accessible accessibilityLevel={1} accessibilityLabel={props.title()}
        class="shrink-0 flex-row items-center border-b border-border bg-sidebar px-4 py-2.5">
        <Text class="truncate text-sm font-semibold text-foreground">{props.title()}</Text>
      </View>
      {props.children}
    </View>
  );
}

export function PanelTabs<Key extends string>(props: {
  label: string;
  items: readonly { key: Key; label: string; accessibilityLabel?: string }[];
  selected: Key;
  select: (key: Key) => void;
}) {
  return (
    <Tabs orientation="horizontal" accessibilityLabel={props.label}
      class="flex-row flex-wrap gap-1" indicatorClass="bottom-0 h-0.5 bg-primary">
      <Each of={props.items} key={(item) => item.key}>
        {(item) => <Tab selected={props.selected === item().key} accessibilityLabel={item().accessibilityLabel}
          onPress={() => props.select(item().key)}
          class="rounded-(--radius) border border-transparent px-3 py-2 hover:bg-muted focus-visible:border-ring">
          <Text class={props.selected === item().key ? "text-sm font-semibold text-foreground" : "text-sm text-muted-foreground"}>
            {item().label}
          </Text>
        </Tab>}
      </Each>
    </Tabs>
  );
}

// Only the mounted surface animates. Native springs settle without a JS frame loop.
export function PanelOverlaySurface(props: { class: string; children: JSX.Element }) {
  const position = createAnimatedValue(6);
  effect(() => {
    if (reduceMotion()) position.set(0);
    else position.spring(0, { stiffness: 420, damping: 35 });
  });
  cleanup(() => void position.stop());
  return (
    <View class={`${PANEL_POPOVER} ${props.class}`} style={{ transform: [{ translateY: position }] }}>
      {props.children}
    </View>
  );
}

export function SidebarAction(props: {
  label: string;
  onPress: () => void;
  selected?: boolean;
  disabled?: boolean;
  class?: string;
  children: JSX.Element;
}) {
  return <Button accessibilityLabel={props.label} selected={props.selected} disabled={props.disabled}
    onPress={props.onPress} class={`w-full justify-start rounded-(--radius) border border-transparent px-2 py-1.5 focus-visible:border-ring disabled:opacity-40 ${props.class ?? ""} ${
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
