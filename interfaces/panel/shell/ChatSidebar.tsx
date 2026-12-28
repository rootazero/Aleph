import { pixelRatio, Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { DesktopUpdateAction, type DesktopUpdate } from "./desktopUpdate";
import { MoreModules, type MoreModulesProps } from "./MoreDrawer";
import { AlephMark } from "../ui/AlephMark";
import { PanelRailHeader } from "../ui/TitleBand";
import { NavigationRow, PaneFrame, PanelAction, PanelConnectionMark, PanelPopover, touchLayout } from "../ui";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";
import { WorkbenchIcon } from "./WorkbenchIcon";

export type ChatSidebarContent = {
  createTeam: () => JSX.Element;
  sessions: () => JSX.Element;
  compactActions: () => JSX.Element;
  newConversation: () => void;
  disabled: () => boolean;
};

export function WorkbenchAlertsButton(props: Pick<MoreModulesProps, "t" | "openAlerts" | "pendingApprovals" | "alertCount"> & {
  disabled?: boolean;
  buttonRef?: (node: ViewRef) => void;
}) {
  const label = () => props.t("shell.panel.notifications");
  const count = () => props.pendingApprovals() + props.alertCount();
  return <PanelAction tone="quiet" icon ref={props.buttonRef} accessibilityLabel={label()} tooltip={label()} disabled={props.disabled}
    onPress={props.openAlerts} accessibilityDescription={props.t("shell.panel.pending_alerts", { pending: String(props.t("shell.panel.pending_approvals", { count: props.pendingApprovals() })), alerts: String(props.t("shell.panel.alerts_count", { count: props.alertCount() })) })} class="relative">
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
  const menuOpen = signal(false);
  const menuWidth = signal(0);
  let menuTrigger: ViewRef | undefined;
  const closeMenu = () => menuOpen.set(false);
  const live = (key: string) => props.view()?.slots.some((slot) => slot.key === key && slot.state === "live");
  const settings = () => <PanelAction tone="quiet" icon accessibilityLabel={props.t("shell.panel.appearance_settings")} onPress={props.toggleSettings}>
    <WorkbenchIcon name="settings" />
  </PanelAction>;
  const status = () => {
    if (!props.connected) return props.t("shell.panel.not_connected");
    const count = props.runningSessions;
    const connected = props.t("shell.panel.connected");
    return count === null ? connected : `${connected} · ${props.t("shell.panel.active_sessions", { count })}`;
  };
  const more = (chat: boolean) => <View onLayout={({ bounds }) => menuWidth.set(bounds.size.width)}>
    <PanelPopover open={menuOpen()} setOpen={(open) => menuOpen.set(open)} placement={chat ? "bottom" : "top"}
      class={chat ? "bg-background" : ""} returnFocus={() => menuTrigger} popupStyle={{ width: menuWidth() }}
      trigger={
        <NavigationRow label={chat ? props.t("shell.panel.more") : props.t("shell.panel.chat_tools_and_pages")} selected={false}
          expanded={menuOpen()} density={props.density()} buttonRef={(ref) => { menuTrigger = ref; }}>
          <If when={chat}><WorkbenchIcon name="capabilities" color="muted-foreground" /></If>
          <Text class="flex-1 text-sm text-sidebar-foreground">{chat ? props.t("shell.panel.more") : props.currentLabel() ?? props.t("shell.panel.tab_chat")}</Text>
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
    <PaneFrame role="navigation" column class="gap-2 px-2 pb-1" testID="desktop-chat-sidebar"
      style={{ width: props.rail || 230, marginLeft: -offset() }}>
      <If when={props.rail > 0}>
        <View testID="desktop-rail-divider" class="pointer-events-none absolute inset-y-0 right-0 bg-border"
          style={{ width: 1 / pixelRatio() }} />
      </If>
      <PanelRailHeader offset={offset()}>
        <AlephMark class="size-5" />
        <Text class="flex-1 text-base font-medium text-sidebar-foreground">{props.t("shell.panel.aleph")}</Text>
        <If when={touchLayout()}>
          <WorkbenchAlertsButton t={props.t} openAlerts={props.openAlerts}
            pendingApprovals={props.pendingApprovals} alertCount={props.alertCount} />
        </If>
        <ThemePicker {...props.theme} />
        <If when={!props.rail}>{settings()}</If>
      </PanelRailHeader>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-3">
          <View class="gap-0.5">
            <NavigationRow label={props.t("shell.panel.start_new_conversation")} density={props.density()}
              disabled={chat().disabled()} onPress={() => chat().newConversation()}>
              <WorkbenchIcon name="compose" color="muted-foreground" />
              <Text class="text-sm text-sidebar-foreground">{props.t("shell_navigation.panel.new_chat")}</Text>
            </NavigationRow>
            <If when={live("aleph:teams")}>{chat().createTeam()}</If>
            <If when={live("aleph:projects")}>
              <NavigationRow label={props.t("shell.panel.manage_projects")} selected={false}
                density={props.density()} onPress={() => props.navigate("aleph:projects")}>
                <WorkbenchIcon name="projects" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">{props.t("shell.panel.manage_projects")}</Text>
              </NavigationRow>
            </If>
            <If when={live("aleph:overview")}>
              <NavigationRow label={props.t("shell.panel.aleph_hub")} selected={false} density={props.density()} onPress={props.openHub}>
                <WorkbenchIcon name="overview" color="muted-foreground" />
                <Text class="text-sm text-sidebar-foreground">{props.t("shell.panel.aleph_hub")}</Text>
              </NavigationRow>
            </If>
            {more(true)}
          </View>
          {chat().sessions()}
        </View>}
      </If>
      <DesktopUpdateAction update={props.update} t={props.t} />
      <If when={!props.chat()}>{more(false)}</If>
      <View class="flex-row items-center gap-2 px-2 py-2">
        <View class="relative flex-1 min-w-0 justify-center">
          {props.identity()}
          <PanelConnectionMark label={status()} connected={props.connected} />
        </View>
        <If when={props.rail > 0}>{settings()}</If>
      </View>
    </PaneFrame>
  );
}
