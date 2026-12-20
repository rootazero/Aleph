import { pixelRatio, Scroll, signal, Text, View, windowSize, type JSX, type ViewRef } from "nsh";
import { DesktopUpdateAction, type DesktopUpdate } from "./desktopUpdate";
import { MoreModules, type MoreModulesProps } from "./MoreDrawer";
import { AlephMark } from "../ui/AlephMark";
import { PanelRailHeader } from "../ui/TitleBand";
import { NavigationRow, PaneFrame, PanelAction, PanelConnectionMark, PanelPopover, touchLayout } from "../ui";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";
import { WorkbenchIcon } from "./WorkbenchIcon";

export type ChatSidebarContent = {
  createTeam: (rowClass: () => string) => JSX.Element;
  sessions: () => JSX.Element;
  compactActions: () => JSX.Element;
  newConversation: () => void;
  disabled: () => boolean;
};

export function WorkbenchAlertsButton(props: Pick<MoreModulesProps, "chinese" | "openAlerts" | "pendingApprovals" | "alertCount"> & {
  disabled?: boolean;
  buttonRef?: (node: ViewRef) => void;
}) {
  const label = () => props.chinese() ? "通知" : "Alerts";
  const count = () => props.pendingApprovals() + props.alertCount();
  return <PanelAction tone="quiet" icon ref={props.buttonRef} accessibilityLabel={label()} tooltip={label()} disabled={props.disabled}
    onPress={props.openAlerts} accessibilityDescription={props.chinese()
      ? `${props.pendingApprovals()} 项待批准，${props.alertCount()} 条提醒`
      : `${props.pendingApprovals()} pending approvals, ${props.alertCount()} alerts`} class="relative">
    <WorkbenchIcon name="alerts" />
    <If when={count() > 0}>
      <Text accessibilityElementsHidden
        class="absolute -right-0.5 -top-0.5 min-w-3.5 rounded-full bg-primary px-1 text-center text-2xs font-semibold tabular-nums text-primary-foreground">
        {count()}
      </Text>
    </If>
  </PanelAction>;
}

export function ChatSidebar(props: MoreModulesProps & {
  rail: number;
  edge: number;
  chat: () => ChatSidebarContent | null;
  identity: () => JSX.Element;
  currentLabel: () => string | undefined;
  openHub: () => void;
  toggleSettings: () => void;
  theme: ThemePickerProps;
  update?: DesktopUpdate;
  runningSessions: number | null;
  connected: boolean;
  children: JSX.Element;
}) {
  const offset = () => props.rail - props.edge;
  const rowClass = () => windowSize().height < 650
    ? "" : ({ compact: "min-h-9", cozy: "min-h-10", spacious: "min-h-11" })[props.density()];
  const menuOpen = signal(false);
  const menuWidth = signal(0);
  let menuTrigger: ViewRef | undefined;
  const closeMenu = () => menuOpen.set(false);
  const live = (key: string) => props.view()?.slots.some((slot) => slot.key === key && slot.state === "live");
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const settings = () => <PanelAction tone="quiet" icon accessibilityLabel={label("外观与设置", "Settings")} onPress={props.toggleSettings}>
    <WorkbenchIcon name="settings" />
  </PanelAction>;
  const status = () => {
    if (!props.connected) return label("未连接", "Disconnected");
    const count = props.runningSessions;
    const connected = label("已连接", "Connected");
    return count === null ? connected : `${connected} · ${label(`${count} 个会话运行中`, `${count} active ${count === 1 ? "session" : "sessions"}`)}`;
  };
  const more = (chat: boolean) => <View onLayout={({ bounds }) => menuWidth.set(bounds.size.width)}>
    <PanelPopover open={menuOpen()} setOpen={(open) => menuOpen.set(open)} placement={chat ? "bottom" : "top"}
      class={chat ? "bg-background" : ""} returnFocus={() => menuTrigger} popupStyle={{ width: menuWidth() }}
      trigger={
        <NavigationRow label={chat ? label("更多", "More") : label("聊天工具与页面", "Chat tools and pages")} selected={false}
          class={chat ? rowClass() : ""} expanded={menuOpen()} density={props.density()} buttonRef={(ref) => { menuTrigger = ref; }}>
          <If when={chat}><WorkbenchIcon name="capabilities" color="muted-foreground" /></If>
          <Text class="flex-1 text-sm text-sidebar-foreground">{chat ? label("更多", "More") : props.currentLabel() ?? label("对话", "Chat")}</Text>
          <WorkbenchIcon name={menuOpen() === chat ? "expand" : "collapse"} color="muted-foreground" />
        </NavigationRow>
      }>
      <Scroll class="max-h-80" scrollbar>
        <MoreModules {...props} showUnavailable hideSettings
          openAlerts={() => { closeMenu(); props.openAlerts(); }}
          navigate={(key) => { closeMenu(); props.navigate(key); }} />
      </Scroll>
    </PanelPopover>
  </View>;
  return (
    <PaneFrame role="navigation" column class="gap-1.5 px-2 pb-1" testID="desktop-chat-sidebar"
      style={{ width: props.rail || 230, marginLeft: -offset() }}>
      <If when={props.rail > 0}>
        <View testID="desktop-rail-divider" class="pointer-events-none absolute inset-y-0 right-0 bg-border"
          style={{ width: 1 / pixelRatio() }} />
      </If>
      <PanelRailHeader offset={offset()}>
        <AlephMark class="size-5" />
        <Text class="flex-1 text-base font-semibold text-sidebar-foreground">Aleph</Text>
        <If when={touchLayout()}>
          <WorkbenchAlertsButton chinese={props.chinese} openAlerts={props.openAlerts}
            pendingApprovals={props.pendingApprovals} alertCount={props.alertCount} />
        </If>
        <ThemePicker {...props.theme} />
        <If when={!props.rail}>{settings()}</If>
      </PanelRailHeader>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-1.5">
          <View class="gap-0.5">
            <NavigationRow label={label("新建聊天", "Start new conversation")} class={rowClass()} density={props.density()}
              disabled={chat().disabled()} onPress={() => chat().newConversation()}>
              <WorkbenchIcon name="compose" color="muted-foreground" />
              <Text class="text-sm text-sidebar-foreground">{label("新建聊天", "New chat")}</Text>
            </NavigationRow>
            <If when={live("aleph:teams")}>{chat().createTeam(rowClass)}</If>
            <If when={live("aleph:projects")}>
              <NavigationRow label={label("项目管理", "Projects")} selected={false} class={rowClass()}
                density={props.density()} onPress={() => props.navigate("aleph:projects")}>
                <WorkbenchIcon name="projects" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">{label("项目管理", "Projects")}</Text>
              </NavigationRow>
            </If>
            <If when={live("aleph:overview")}>
              <NavigationRow label="Aleph Hub" selected={false} class={rowClass()} density={props.density()} onPress={props.openHub}>
                <WorkbenchIcon name="overview" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">Aleph Hub</Text>
              </NavigationRow>
            </If>
            {more(true)}
          </View>
          {chat().sessions()}
        </View>}
      </If>
      <DesktopUpdateAction update={props.update} chinese={props.chinese} />
      <If when={!props.chat()}>{more(false)}</If>
      <View class="flex-row items-center gap-1.5 pl-1 py-2">
        <View class="relative flex-1 min-w-0 justify-center">
          {props.identity()}
          <PanelConnectionMark label={status()} connected={props.connected} />
        </View>
        <If when={props.rail > 0}>{settings()}</If>
      </View>
    </PaneFrame>
  );
}
