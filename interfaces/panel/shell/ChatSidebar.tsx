import { type Translator } from "../i18n";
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
  return (
    <PaneFrame role="navigation" column class="w-[230px] gap-1.5 px-2 pb-1" testID="desktop-chat-sidebar">
      <View class="flex-row items-center gap-2 px-1 py-1">
        <View class="size-5 items-center justify-center rounded-full bg-sidebar-primary">
          <Text class="text-sm text-primary-foreground" accessibilityElementsHidden>{props.t("shell.panel.aleph_mark")}</Text>
        </View>
        <Text class="flex-1 text-base font-semibold text-sidebar-foreground">{props.t("shell.panel.aleph")}</Text>
        <If when={touchLayout()}>
          <WorkbenchAlertsButton t={props.t} openAlerts={props.openAlerts}
            pendingApprovals={props.pendingApprovals} alertCount={props.alertCount} />
        </If>
        <ThemePicker {...props.theme} />
        <PanelAction tone="quiet" icon accessibilityLabel={props.t("shell.panel.appearance_settings")} onPress={props.toggleSettings}>
          <WorkbenchIcon name="settings" />
        </PanelAction>
      </View>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-1.5">
          <View class="gap-0.5">
            <If when={live("aleph:teams")}>{chat().createTeam()}</If>
            <If when={live("aleph:projects")}>
              <NavigationRow label={props.t("shell.panel.manage_projects")} selected={false} density={props.density()} onPress={() => props.navigate("aleph:projects")}>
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
          </View>
          <View class="flex-row items-start gap-1.5">
            {chat().agent()}
            <PanelAction tone="primary" icon accessibilityLabel={props.t("shell.panel.start_new_conversation")} disabled={chat().disabled()}
              onPress={() => chat().newConversation()}>
              <WorkbenchIcon name="plus" color="primary-foreground" />
            </PanelAction>
          </View>
          {chat().sessions()}
        </View>}
      </If>
      <DesktopUpdateAction update={props.update} t={props.t} />
      <View class="flex-row items-center gap-1.5 border-t border-sidebar-border px-1 py-2">
        <View class={props.connected ? "size-1.5 rounded-full bg-emerald-600" : "size-1.5 rounded-full bg-muted-foreground"} />
        <Text class="flex-1 text-xs text-muted-foreground">{props.connected ? props.t("shell.panel.connected") : props.t("shell.panel.not_connected")}</Text>
        <If when={props.connected && props.runningSessions !== null}>
          <Text class="text-xs text-muted-foreground" testID="sidebar-running-sessions">
            {props.t("shell.panel.active_sessions", { count: props.runningSessions ?? 0 })}
          </Text>
        </If>
      </View>
      <View onLayout={({ bounds }) => menuWidth.set(bounds.size.width)}>
        <PanelPopover open={menuOpen()} setOpen={(open) => menuOpen.set(open)} placement="top"
          returnFocus={() => menuTrigger} popupStyle={{ width: menuWidth() }}
          trigger={
            <NavigationRow label={props.t("shell.panel.chat_tools_and_pages")} selected={false}
              expanded={menuOpen()} density={props.density()} buttonRef={(ref) => { menuTrigger = ref; }}>
              <Text class="flex-1 text-sm text-sidebar-foreground">{props.currentLabel() ?? props.t("shell.panel.tab_chat")}</Text>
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
