import { Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { Button, Popover } from "nsh/base";
import { MoreModules, type MoreModulesProps } from "./MoreDrawer";
import { NavigationRow, PaneFrame } from "./PanelChrome";
import { PANEL_POPOVER } from "./panelLook";
import { glassChrome } from "./prefs";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";

export type ChatSidebarContent = {
  agent: () => JSX.Element;
  sessions: () => JSX.Element;
  newConversation: () => void;
  disabled: () => boolean;
};

export function ChatSidebar(props: MoreModulesProps & {
  chat: () => ChatSidebarContent | null;
  currentLabel: () => string | undefined;
  openHub: () => void;
  toggleSettings: () => void;
  theme: ThemePickerProps;
  onWidth: (width: number) => void;
  children: JSX.Element;
}) {
  const menuOpen = signal(false);
  const menuWidth = signal(0);
  let menuTrigger: ViewRef | undefined;
  const closeMenu = () => menuOpen.set(false);
  const live = (key: string) => props.view()?.slots.some((slot) => slot.key === key && slot.state === "live");
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  return (
    <PaneFrame role="navigation" class="w-[230px] gap-1.5 px-2 pb-1" style={glassChrome(props.theme.mode(), props.theme.material())}
      onLayout={({ bounds }) => props.onWidth(bounds.size.width)} testID="desktop-chat-sidebar">
      <View class="flex-row items-center gap-2 px-1 py-1">
        <View class="size-5 items-center justify-center rounded-full bg-sidebar-primary">
          <Text class="text-sm text-primary-foreground" accessibilityElementsHidden>א</Text>
        </View>
        <Text class="flex-1 text-base font-semibold text-sidebar-foreground">Aleph</Text>
        <Button accessibilityLabel={label("通知", "Alerts")} onPress={props.openAlerts}
          accessibilityDescription={label(`${props.pendingApprovals()} 项待批准，${props.alertCount()} 条提醒`,
            `${props.pendingApprovals()} pending approvals, ${props.alertCount()} alerts`)}
          class="flex-row items-center gap-1 rounded-(--radius) px-1 py-1 hover:bg-muted focus-visible:bg-muted">
          <Text class="text-xs text-sidebar-foreground">{label("通知", "Alerts")}</Text>
          <If when={props.pendingApprovals() + props.alertCount() > 0}>
            <Text accessibilityElementsHidden class="text-xs font-semibold text-primary">{props.pendingApprovals() + props.alertCount()}</Text>
          </If>
        </Button>
        <ThemePicker {...props.theme} />
        <Button accessibilityLabel={label("外观与设置", "Settings")} onPress={props.toggleSettings}
          class="rounded-(--radius) p-1 hover:bg-muted focus-visible:bg-muted">
          <Text class="text-base text-sidebar-foreground" accessibilityElementsHidden>⚙</Text>
        </Button>
      </View>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-1.5">
          <View class="gap-0.5">
            <If when={live("aleph:teams")}>
              <NavigationRow label={label("团队群聊", "Team chats")} selected={false} density={props.density()} onPress={() => props.navigate("aleph:teams")}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>♧</Text>
                <Text class="text-sm text-sidebar-foreground">{label("团队群聊", "Team chats")}</Text>
              </NavigationRow>
            </If>
            <If when={live("aleph:projects")}>
              <NavigationRow label={label("项目管理", "Projects")} selected={false} density={props.density()} onPress={() => props.navigate("aleph:projects")}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>▱</Text>
                <Text class="text-sm text-sidebar-foreground">{label("项目管理", "Projects")}</Text>
              </NavigationRow>
            </If>
            <If when={live("aleph:overview")}>
              <NavigationRow label="Aleph Hub" selected={false} density={props.density()} onPress={props.openHub}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>◇</Text>
                <Text class="text-sm text-sidebar-foreground">Aleph Hub</Text>
              </NavigationRow>
            </If>
          </View>
          <View class="flex-row items-start gap-1.5">
            {chat().agent()}
            <Button accessibilityLabel={label("开始新对话", "Start new conversation")} disabled={chat().disabled()}
              onPress={() => chat().newConversation()} class="size-8 items-center justify-center rounded-(--radius) bg-primary disabled:opacity-40">
              <Text class="text-xl text-primary-foreground" accessibilityElementsHidden>+</Text>
            </Button>
          </View>
          {chat().sessions()}
        </View>}
      </If>
      <View class="flex-row items-center gap-1.5 border-t border-sidebar-border px-1 py-2">
        <View class="size-1.5 rounded-full bg-emerald-600" />
        <Text class="text-xs text-muted-foreground">{label("正常", "Connected")}</Text>
      </View>
      <View onLayout={({ bounds }) => menuWidth.set(bounds.size.width)}>
        <Popover open={menuOpen()} onOpenChange={({ open, reason }) => {
          menuOpen.set(open);
          if (!open && reason === "cancel") requestAnimationFrame(() => menuTrigger?.focus());
        }}
          placement="top" align="start" offset={4} margin={4}
          popupClass={`${PANEL_POPOVER} p-1`}
          popupStyle={{ width: menuWidth(), ...glassChrome(props.theme.mode(), props.theme.material()) }}
          trigger={
            <NavigationRow label={label("聊天工具与页面", "Chat tools and pages")} selected={false}
              expanded={menuOpen()} density={props.density()} buttonRef={(ref) => { menuTrigger = ref; }}>
              <Text class="flex-1 text-sm text-sidebar-foreground">{props.currentLabel() ?? label("对话", "Chat")}</Text>
              <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>{menuOpen() ? "⌄" : "⌃"}</Text>
            </NavigationRow>
          }>
          <Scroll class="max-h-80" scrollbar onMouseLeave={closeMenu}>
            <MoreModules {...props}
              openSettings={() => { closeMenu(); props.openSettings(); }}
              openAlerts={() => { closeMenu(); props.openAlerts(); }}
              navigate={(key) => { closeMenu(); props.navigate(key); }} />
          </Scroll>
        </Popover>
      </View>
    </PaneFrame>
  );
}
