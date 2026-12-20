// The fixed left column: one entry per menu slot (the user's layout, from
// `PanelModel.view`), then the connection state and Settings at the bottom.
// Settings is not a tab: it stays reachable with no Gateway and no layout.
import { computed, Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { DesktopUpdateAction, type DesktopUpdate } from "./desktopUpdate";
import { ListFilter, type FilterFocusRegistration } from "./ListFilter";
import { NavigationRow, PaneFrame } from "../ui";
import { compactSidebarInset } from "../ui/titleBandModel";
import { DENSITY_CLASSES, type Density } from "./prefs";
import type { ConnectionState } from "./sdk";
import { CHINESE_TABS, tabLabel, type PanelView } from "./view";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";
import { WorkbenchIcon, type WorkbenchIconName } from "./WorkbenchIcon";

const MODULE_ICONS: Readonly<Record<string, WorkbenchIconName>> = {
  "aleph:overview": "overview",
  "aleph:chat": "chat",
  "aleph:agents": "agents",
  "aleph:memory-nebula": "memory",
  "aleph:projects": "projects",
  "aleph:teams": "teams",
  "aleph:terminal": "terminal",
};

const CONNECTION_LABELS: Record<ConnectionState["state"], string> = {
  connecting: "Connecting",
  connected: "Connected",
  disconnected: "Disconnected",
  unavailable: "Unavailable",
};

const CHINESE_CONNECTION_LABELS: Record<ConnectionState["state"], string> = {
  connecting: "连接中",
  connected: "已连接",
  disconnected: "已断开",
  unavailable: "不可用",
};

const CONNECTION_DOTS: Record<ConnectionState["state"], string> = {
  connecting: "bg-muted-foreground",
  connected: "bg-primary",
  disconnected: "bg-destructive",
  unavailable: "bg-destructive",
};

export function ConnectionBadge(props: {
  connection: () => ConnectionState;
  chinese: () => boolean;
  compact?: () => boolean;
  class?: string;
}) {
  const label = () => (props.chinese() ? CHINESE_CONNECTION_LABELS : CONNECTION_LABELS)[props.connection().state];
  return <View class={`flex-row items-center gap-2 ${props.class ?? ""}`}
    accessibilityLabel={`${props.chinese() ? "连接：" : "Connection: "}${label()}`}>
    <View class={`size-1.5 rounded-full ${CONNECTION_DOTS[props.connection().state]}`} />
    <If when={!props.compact?.()}><Text class="text-xs text-muted-foreground">{label()}</Text></If>
  </View>;
}

type SidebarModulesProps = {
  view: () => PanelView | null;
  settingsOpen: () => boolean;
  compact: () => boolean;
  density: () => Density;
  chinese: () => boolean;
  onOpen: (key: string) => void;
  registerFilterFocus?: FilterFocusRegistration;
  compactActions?: () => JSX.Element;
  activeChildren?: () => (() => JSX.Element) | null;
};

export function SidebarModules(props: SidebarModulesProps) {
  const query = signal("");
  const label = (key: string) => tabLabel(props.view(), key, props.chinese());
  const slots = computed(() => {
    const rows = props.view()?.slots ?? [];
    const search = props.compact() ? "" : query().trim().toLowerCase();
    if (!search) return rows;
    const labels = new Map(props.view()?.tabs.map((tab) => [tab.key, tab.label]));
    const activeWithChildren = props.activeChildren?.() ? props.view()?.layout.active : undefined;
    return rows.filter(({ key }) => key === activeWithChildren || [labels.get(key), CHINESE_TABS[key], key]
      .some((text) => text?.toLowerCase().includes(search)));
  });
  const shown = (text: string) => (props.compact() ? text.slice(0, 1).toUpperCase() : text);
  const row = () => `rounded-(--radius) ${DENSITY_CLASSES[props.density()].row}`;
  const actions = () => props.compact() ? props.compactActions : undefined;
  return (
    <View class={`flex-1 min-h-0 ${DENSITY_CLASSES[props.density()].gap}`}
      style={{ marginTop: actions() ? compactSidebarInset() : 0 }}>
      <If when={!props.compact()}>
        <ListFilter label={props.chinese() ? "搜索标签页" : "Search tabs"} value={query} onChange={query.set}
          registerFocus={props.registerFilterFocus} />
      </If>
      <Scroll class="flex-1">
        <View class={DENSITY_CLASSES[props.density()].gap}>
          <If when={actions()}>{render => render()()}</If>
          <Each of={slots()} key={(slot) => `${slot.key}#${slot.state}`}>
          {(slot) => (
            <If when={slot().state === "live"}
              else={<Text class={`${row()} text-muted-foreground`}>{shown(`${slot().key} · ${props.chinese() ? "不可用" : "unavailable"}`)}</Text>}>
              <NavigationRow
                onPress={() => props.onOpen(slot().key)}
                label={`${props.chinese() ? "打开" : "Open "}${label(slot().key)}`}
                density={props.density()}
                class={props.compact() ? "justify-center" : undefined}
                selected={!props.settingsOpen() && slot().key === props.view()?.layout.active}
              >
                <If when={MODULE_ICONS[slot().key]}>{(name) => <WorkbenchIcon name={name()} />}</If>
                <If when={!props.compact() || !MODULE_ICONS[slot().key]}>
                  <Text class="text-sidebar-foreground">{shown(label(slot().key))}</Text>
                </If>
              </NavigationRow>
              <If when={slot().key === props.view()?.layout.active ? props.activeChildren?.() : null}>{(render) => (
                <View class="pl-5 pr-1">{render()()}</View>
              )}</If>
            </If>
          )}
          </Each>
          <If when={!props.compact() && query().trim() && slots().length === 0}>
            <Text class="px-2 text-sm text-muted-foreground">{props.chinese() ? "没有匹配的标签页" : "No matching tabs"}</Text>
          </If>
        </View>
      </Scroll>
    </View>
  );
}

export function Sidebar(props: SidebarModulesProps & {
  update?: DesktopUpdate;
  connection: () => ConnectionState;
  hideModules?: () => boolean;
  onSettings: () => void;
  onMore: () => void;
  moreOpen: () => boolean;
  moreTriggerRef: (ref: ViewRef) => void;
  theme: ThemePickerProps;
  pendingApprovals: () => number;
}) {
  const moreText = () => props.chinese() ? "更多" : "More";
  const settingsText = () => props.chinese() ? "设置" : "Settings";
  const row = () => `rounded-(--radius) ${DENSITY_CLASSES[props.density()].row}`;
  const moreLabel = () => {
    const count = props.pendingApprovals();
    if (!count) return moreText();
    if (props.chinese()) return `更多，${count} 项待批准的执行请求`;
    return `More, ${count} execution ${count === 1 ? "approval" : "approvals"} pending`;
  };

  return (
    <PaneFrame role="navigation" column
      class={`${props.compact() ? "w-16" : "w-52"} p-2 ${DENSITY_CLASSES[props.density()].gap}`}
    >
      <If when={!props.hideModules?.()} else={<View class="flex-1" />}>
        <SidebarModules view={props.view} settingsOpen={props.settingsOpen} compact={props.compact}
          density={props.density} chinese={props.chinese} onOpen={props.onOpen} registerFilterFocus={props.registerFilterFocus}
          compactActions={props.compactActions} activeChildren={props.activeChildren} />
      </If>
      <If when={props.compact() && props.view()?.slots.some((slot) => slot.state === "live")}>
        <NavigationRow onPress={props.onMore} label={moreLabel()} density={props.density()} selected={false}
          class="justify-center gap-0.5" expanded={props.moreOpen()} buttonRef={props.moreTriggerRef}>
          <WorkbenchIcon name="more" />
          <If when={props.pendingApprovals() > 0}>
            <Text class="text-xs font-semibold text-primary">{props.pendingApprovals()}</Text>
          </If>
        </NavigationRow>
      </If>
      <DesktopUpdateAction update={props.update} chinese={props.chinese} compact={props.compact} />
      <ConnectionBadge connection={props.connection} chinese={props.chinese} compact={props.compact} class={row()} />
      <ThemePicker {...props.theme} placement="top" />
      <NavigationRow onPress={props.onSettings} label={settingsText()} density={props.density()} selected={props.settingsOpen()}
        class={props.compact() ? "justify-center" : undefined}>
        <WorkbenchIcon name="settings" />
        <If when={!props.compact()}><Text class="text-sm text-sidebar-foreground">{settingsText()}</Text></If>
      </NavigationRow>
    </PaneFrame>
  );
}
