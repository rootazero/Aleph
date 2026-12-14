import { Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { DesktopUpdateAction, type DesktopUpdate } from "./desktopUpdate";
import { MoreModules, type MoreModulesProps } from "./MoreDrawer";
import { NavigationRow, PaneFrame, PanelAction, PanelPopover, touchLayout } from "../ui";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";
import { WorkbenchIcon } from "./WorkbenchIcon";

export type ChatSidebarContent = {
  agent: () => JSX.Element;
  createTeam: () => JSX.Element;
  sessions: () => JSX.Element;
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
  chat: () => ChatSidebarContent | null;
  currentLabel: () => string | undefined;
  openHub: () => void;
  toggleSettings: () => void;
  theme: ThemePickerProps;
  update?: DesktopUpdate;
  runningSessions: number | null;
  connected: boolean;
  children: JSX.Element;
}) {
  const menuOpen = signal(false);
  const menuWidth = signal(0);
  let menuTrigger: ViewRef | undefined;
  const closeMenu = () => menuOpen.set(false);
  const live = (key: string) => props.view()?.slots.some((slot) => slot.key === key && slot.state === "live");
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  return (
    <PaneFrame role="navigation" column class="w-[230px] gap-1.5 px-2 pb-1" testID="desktop-chat-sidebar">
      <View class="flex-row items-center gap-2 px-1 py-1">
        <View class="size-5 items-center justify-center rounded-full bg-sidebar-primary">
          <Text class="text-sm text-primary-foreground" accessibilityElementsHidden>א</Text>
        </View>
        <Text class="flex-1 text-base font-semibold text-sidebar-foreground">Aleph</Text>
        <If when={touchLayout()}>
          <WorkbenchAlertsButton chinese={props.chinese} openAlerts={props.openAlerts}
            pendingApprovals={props.pendingApprovals} alertCount={props.alertCount} />
        </If>
        <ThemePicker {...props.theme} />
        <PanelAction tone="quiet" icon accessibilityLabel={label("外观与设置", "Settings")} onPress={props.toggleSettings}>
          <WorkbenchIcon name="settings" />
        </PanelAction>
      </View>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-1.5">
          <View class="gap-0.5">
            <If when={live("aleph:teams")}>{chat().createTeam()}</If>
            <If when={live("aleph:projects")}>
              <NavigationRow label={label("项目管理", "Projects")} selected={false} density={props.density()} onPress={() => props.navigate("aleph:projects")}>
                <WorkbenchIcon name="projects" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">{label("项目管理", "Projects")}</Text>
              </NavigationRow>
            </If>
            <If when={live("aleph:overview")}>
              <NavigationRow label="Aleph Hub" selected={false} density={props.density()} onPress={props.openHub}>
                <WorkbenchIcon name="overview" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">Aleph Hub</Text>
              </NavigationRow>
            </If>
          </View>
          <View class="flex-row items-start gap-1.5">
            {chat().agent()}
            <PanelAction tone="primary" icon accessibilityLabel={label("开始新对话", "Start new conversation")} disabled={chat().disabled()}
              onPress={() => chat().newConversation()}>
              <WorkbenchIcon name="plus" color="primary-foreground" />
            </PanelAction>
          </View>
          {chat().sessions()}
        </View>}
      </If>
      <DesktopUpdateAction update={props.update} chinese={props.chinese} />
      <View class="flex-row items-center gap-1.5 border-t border-sidebar-border px-1 py-2">
        <View class={props.connected ? "size-1.5 rounded-full bg-emerald-600" : "size-1.5 rounded-full bg-muted-foreground"} />
        <Text class="flex-1 text-xs text-muted-foreground">{props.connected ? label("已连接", "Connected") : label("未连接", "Disconnected")}</Text>
        <If when={props.connected && props.runningSessions !== null}>
          <Text class="text-xs text-muted-foreground" testID="sidebar-running-sessions">
            {label(`${props.runningSessions} 个会话运行中`, `${props.runningSessions} active ${props.runningSessions === 1 ? "session" : "sessions"}`)}
          </Text>
        </If>
      </View>
      <View onLayout={({ bounds }) => menuWidth.set(bounds.size.width)}>
        <PanelPopover open={menuOpen()} setOpen={(open) => menuOpen.set(open)} placement="top"
          returnFocus={() => menuTrigger} popupStyle={{ width: menuWidth() }}
          trigger={
            <NavigationRow label={label("聊天工具与页面", "Chat tools and pages")} selected={false}
              expanded={menuOpen()} density={props.density()} buttonRef={(ref) => { menuTrigger = ref; }}>
              <Text class="flex-1 text-sm text-sidebar-foreground">{props.currentLabel() ?? label("对话", "Chat")}</Text>
              <WorkbenchIcon name={menuOpen() ? "collapse" : "expand"} color="muted-foreground" />
            </NavigationRow>
          }>
          <Scroll class="max-h-80" scrollbar onMouseLeave={closeMenu}>
            <MoreModules {...props} showUnavailable
              openSettings={() => { closeMenu(); props.openSettings(); }}
              openAlerts={() => { closeMenu(); props.openAlerts(); }}
              navigate={(key) => { closeMenu(); props.navigate(key); }} />
          </Scroll>
        </PanelPopover>
      </View>
    </PaneFrame>
  );
}
