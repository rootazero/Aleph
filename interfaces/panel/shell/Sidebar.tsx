// The fixed left column: one entry per menu slot (the user's layout, from
// `PanelModel.view`), then the connection state and Settings at the bottom.
// Settings is not a tab: it stays reachable with no Gateway and no layout.
import { computed, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { ListFilter, type FilterFocusRegistration } from "./ListFilter";
import { DENSITY_CLASSES, type Density } from "./prefs";
import type { ConnectionState } from "./sdk";
import type { PanelView } from "./view";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";
import { glassChrome } from "./prefs";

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

const CONNECTION_DOTS: Record<ConnectionState["state"], string> = {
  connecting: "bg-muted-foreground",
  connected: "bg-primary",
  disconnected: "bg-destructive",
  unavailable: "bg-destructive",
};

type SidebarModulesProps = {
  view: () => PanelView | null;
  settingsOpen: () => boolean;
  compact: () => boolean;
  density: () => Density;
  chinese: () => boolean;
  onOpen: (key: string) => void;
  registerFilterFocus?: FilterFocusRegistration;
};

export function SidebarModules(props: SidebarModulesProps) {
  const query = signal("");
  const label = (key: string) => (props.chinese() ? CHINESE_TABS[key] : undefined)
    ?? props.view()?.tabs.find((tab) => tab.key === key)?.label ?? key;
  const slots = computed(() => {
    const rows = props.view()?.slots ?? [];
    const search = props.compact() ? "" : query().trim().toLowerCase();
    if (!search) return rows;
    const labels = new Map(props.view()?.tabs.map((tab) => [tab.key, tab.label]));
    return rows.filter(({ key }) => [labels.get(key), CHINESE_TABS[key], key]
      .some((text) => text?.toLowerCase().includes(search)));
  });
  const shown = (text: string) => (props.compact() ? text.slice(0, 1).toUpperCase() : text);
  const row = () => `rounded-(--radius) ${DENSITY_CLASSES[props.density()].row}`;
  return (
    <View class={`flex-1 min-h-0 ${DENSITY_CLASSES[props.density()].gap}`}>
      <If when={!props.compact()}>
        <ListFilter label={props.chinese() ? "搜索标签页" : "Search tabs"} value={query} onChange={query.set}
          registerFocus={props.registerFilterFocus} />
      </If>
      <Scroll class="flex-1">
        <View class={DENSITY_CLASSES[props.density()].gap}>
          <Each of={slots()} key={(slot) => `${slot.key}#${slot.state}`}>
          {(slot) => (
            <If when={slot().state === "live"}
              else={<Text class={`${row()} text-muted-foreground`}>{shown(`${slot().key} · unavailable`)}</Text>}>
              <Button
                onPress={() => props.onOpen(slot().key)}
                accessibilityLabel={`${props.chinese() ? "打开" : "Open "}${label(slot().key)}`}
                class={`${row()} ${!props.settingsOpen() && slot().key === props.view()?.layout.active ? "bg-sidebar-accent" : "active:bg-muted"}`}
              >
                <Text class="text-sidebar-foreground">{shown(label(slot().key))}</Text>
              </Button>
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
  connection: () => ConnectionState;
  onSettings: () => void;
  onMore: () => void;
  theme: ThemePickerProps;
  pendingApprovals: () => number;
  onWidth?: (width: number) => void;
}) {
  const moreText = () => props.chinese() ? "更多" : "More";
  const settingsText = () => props.chinese() ? "设置" : "Settings";
  const connectionLabel = () => (props.chinese() ? CHINESE_CONNECTION_LABELS : CONNECTION_LABELS)[props.connection().state];
  const shown = (text: string) => props.compact() ? text.slice(0, 1).toUpperCase() : text;
  const row = () => `rounded-(--radius) ${DENSITY_CLASSES[props.density()].row}`;
  const moreLabel = () => {
    const count = props.pendingApprovals();
    if (!count) return moreText();
    if (props.chinese()) return `更多，${count} 项待批准的执行请求`;
    return `More, ${count} execution ${count === 1 ? "approval" : "approvals"} pending`;
  };

  return (
    <View
      class={`${props.compact() ? "w-14" : "w-52"} border-r border-sidebar-border bg-sidebar p-2 ${DENSITY_CLASSES[props.density()].gap}`}
      style={glassChrome(props.theme.mode(), props.theme.material())}
      onLayout={({ bounds }) => props.onWidth?.(bounds.size.width)}
    >
      <SidebarModules view={props.view} settingsOpen={props.settingsOpen} compact={props.compact}
        density={props.density} chinese={props.chinese} onOpen={props.onOpen} registerFilterFocus={props.registerFilterFocus} />
      <If when={props.compact() && props.view()?.slots.some((slot) => slot.state === "live")}>
        <Button onPress={props.onMore} accessibilityLabel={moreLabel()} class={row()}>
          <Text class="text-sidebar-foreground">{shown(moreText())}</Text>
          <If when={props.pendingApprovals() > 0}>
            <Text class="text-xs font-semibold text-primary">{props.pendingApprovals()}</Text>
          </If>
        </Button>
      </If>
      <View
        class={`flex-row items-center gap-2 ${row()}`}
        accessibilityLabel={`${props.chinese() ? "连接：" : "Connection: "}${connectionLabel()}`}
      >
        <View class={`size-2 rounded-full ${CONNECTION_DOTS[props.connection().state]}`} />
        <If when={!props.compact()}>
          <Text class="text-muted-foreground">{connectionLabel()}</Text>
        </If>
      </View>
      <ThemePicker {...props.theme} placement="top" />
      <Button onPress={props.onSettings} accessibilityLabel={settingsText()}
        class={`${row()} ${props.settingsOpen() ? "bg-sidebar-accent" : "active:bg-muted"}`}>
        <Text class="text-sidebar-foreground">{shown(settingsText())}</Text>
      </Button>
    </View>
  );
}
