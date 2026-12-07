import { cleanup, createAnimatedValue, effect, reduceMotion, Text, View, type JSX, type Theme } from "nsh";
import { Tab, Tabs } from "nsh/base";
import { NavigationRow, PaneFrame } from "./PanelChrome";
export { NavigationRow, PANEL_CONTENT, PANEL_DIVIDER, PANEL_NAVIGATION } from "./PanelChrome";
export { localizedTabLabel as tabLabel } from "./view";

// Frame roles shared by the desktop workbench and compact navigation.
export const PANEL_HEADING = "text-2xl font-semibold text-foreground";
export const PANEL_FIELD = "rounded-(--radius) border border-input bg-background px-2 py-1.5 text-sm text-foreground focus-visible:border-ring";
export const PANEL_CONTROL = "rounded-(--radius) border border-border px-2 py-1 text-foreground hover:bg-accent focus-visible:border-ring disabled:opacity-40";
export const PANEL_PAGE_BODY = "min-h-0 min-w-0 flex-1 gap-3 p-4";
export const PANEL_CARD = "rounded-(--radius) border border-border bg-card";
export const PANEL_DIALOG_FRAME = "h-full w-full items-center justify-center p-4";
export const PANEL_DIALOG_BODY = `${PANEL_CARD} max-h-full w-full max-w-lg gap-3 bg-background p-4`;
export const PANEL_POPOVER = "rounded-(--radius) border border-border bg-popover shadow-lg";

export function PanelHeader(props: { title: string; children?: JSX.Element }) {
  return <View role="header" accessible={!props.children} accessibilityLevel={1} accessibilityLabel={props.title}
    class="shrink-0 flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-sidebar px-4 py-2.5">
    <Text class="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">{props.title}</Text>
    {props.children}
  </View>;
}

export function PanelWorkspace(props: { title: () => string; children: JSX.Element }) {
  return (
    <PaneFrame role="page">
      <PanelHeader title={props.title()} />
      {props.children}
    </PaneFrame>
  );
}

export function PanelTabs<Key extends string>(props: {
  label: string;
  items: readonly { key: Key; label: string; accessibilityLabel?: string }[];
  selected: Key;
  select: (key: Key) => void;
}) {
  return (
    <Tabs orientation="horizontal" accessibilityLabel={props.label} class="flex-row flex-wrap gap-1">
      <Each of={props.items} key={(item) => item.key}>
        {(item) => <Tab selected={props.selected === item().key} accessibilityLabel={item().accessibilityLabel}
          onPress={() => props.select(item().key)}
          class="relative rounded-(--radius) border border-transparent px-3 py-2 hover:bg-muted focus-visible:border-ring">
          <Text class={props.selected === item().key ? "text-sm font-semibold text-foreground" : "text-sm text-muted-foreground"}>
            {item().label}
          </Text>
          <If when={props.selected === item().key}>
            <View class="pointer-events-none absolute bottom-0 left-0 right-0 h-0.5 bg-primary" />
          </If>
        </Tab>}
      </Each>
    </Tabs>
  );
}

// Only the mounted surface animates. Native springs settle without a JS frame loop.
export function PanelOverlaySurface(props: { class: string; inset?: boolean; children: JSX.Element }) {
  const position = createAnimatedValue(reduceMotion() ? 0 : 6);
  effect(() => {
    if (reduceMotion()) position.set(0);
    else position.spring(0, { stiffness: 420, damping: 35 });
  });
  cleanup(() => void position.stop());
  return (
    <View class={`${props.inset ? PANEL_CARD : PANEL_POPOVER} ${props.class}`} style={{ transform: [{ translateY: position }] }}>
      {props.children}
    </View>
  );
}

export const SidebarAction = NavigationRow;

export function SidebarLabel(props: { children: string }) {
  return <Text class="text-sm text-sidebar-foreground">{props.children}</Text>;
}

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
