import { Scroll, signal, Text, View, type JSX } from "nsh";
import { Button, Popover } from "nsh/base";
import { MoreModules, type MoreModulesProps } from "./MoreDrawer";
import { workbenchPalette } from "./workbenchPalette";
import { glassChrome } from "./prefs";
import { ThemePicker, type ThemePickerProps } from "./ThemePicker";

export type ChatSidebarContent = {
  agent: () => JSX.Element;
  sessions: () => JSX.Element;
  newConversation: () => void;
  disabled: () => boolean;
};

export function ChatSidebar(props: MoreModulesProps & {
  chinese: () => boolean;
  chat: () => ChatSidebarContent | null;
  currentLabel: () => string | undefined;
  openHub: () => void;
  openSettings: () => void;
  toggleSettings: () => void;
  theme: ThemePickerProps;
  settingsOpen: () => boolean;
  onWidth: (width: number) => void;
  children: JSX.Element;
}) {
  const menuOpen = signal(false);
  const menuWidth = signal(0);
  const closeMenu = () => menuOpen.set(false);
  const live = (key: string) => props.view()?.slots.some((slot) => slot.key === key && slot.state === "live");
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const row = "flex-row items-center justify-start gap-2 rounded-lg px-2 py-1 hover:bg-muted focus-visible:bg-muted";
  return (
    <View class="w-[230px] shrink-0 gap-1.5 border-r border-sidebar-border bg-sidebar px-2 pb-1" style={glassChrome(props.theme.mode(), props.theme.material()) ?? workbenchPalette(props.theme.material())?.sidebar}
      onLayout={({ bounds }) => props.onWidth(bounds.size.width)} testID="desktop-chat-sidebar">
      <View class="flex-row items-center gap-2 px-1 py-1">
        <View class="size-5 items-center justify-center rounded-full" style={{ backgroundColor: "#2874b6" }}>
          <Text class="text-sm text-primary-foreground" accessibilityElementsHidden>א</Text>
        </View>
        <Text class="flex-1 text-base font-semibold text-sidebar-foreground">Aleph</Text>
        <ThemePicker {...props.theme} />
        <Button accessibilityLabel={label("外观与设置", "Settings")} onPress={props.toggleSettings}
          class="rounded-md p-1 hover:bg-muted focus-visible:bg-muted">
          <Text class="text-base text-sidebar-foreground" accessibilityElementsHidden>⚙</Text>
        </Button>
      </View>
      <If when={props.chat()} else={props.children}>
        {(chat) => <View class="flex-1 gap-1.5">
          <View class="gap-0.5">
            <If when={live("aleph:teams")}>
              <Button class={row} onPress={() => props.navigate("aleph:teams")}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>♧</Text>
                <Text class="text-sm text-sidebar-foreground">{label("团队群聊", "Team chats")}</Text>
              </Button>
            </If>
            <If when={live("aleph:projects")}>
              <Button class={row} onPress={() => props.navigate("aleph:projects")}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>▱</Text>
                <Text class="text-sm text-sidebar-foreground">{label("项目管理", "Projects")}</Text>
              </Button>
            </If>
            <If when={live("aleph:overview")}>
              <Button class={row} onPress={props.openHub}>
                <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>◇</Text>
                <Text class="text-sm text-sidebar-foreground">Aleph Hub</Text>
              </Button>
            </If>
          </View>
          <View class="flex-row items-start gap-1.5">
            {chat().agent()}
            <Button accessibilityLabel={label("开始新对话", "Start new conversation")} disabled={chat().disabled()}
              onPress={() => chat().newConversation()} class="size-8 items-center justify-center rounded-lg bg-primary disabled:opacity-40">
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
        <Popover open={menuOpen()} onOpenChange={({ open }) => menuOpen.set(open)}
          placement="top" align="start" offset={4} margin={4}
          popupClass="rounded-lg border border-sidebar-border bg-popover p-1 shadow-lg"
          popupStyle={{ width: menuWidth(), ...glassChrome(props.theme.mode(), props.theme.material()) }}
          trigger={
            <Button class={row} accessibilityLabel={label("聊天工具与页面", "Chat tools and pages")}>
              <Text class="flex-1 text-sm text-sidebar-foreground">{props.currentLabel() ?? label("聊天", "Chat")}</Text>
              <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>{menuOpen() ? "⌄" : "⌃"}</Text>
            </Button>
          }>
          <Scroll class="max-h-80" scrollbar onMouseLeave={closeMenu}>
            <Button class={`w-full justify-start ${props.settingsOpen() ? "bg-muted" : "active:bg-muted"}`}
              accessibilityLabel={label("更多：设置", "More: Settings")}
              onPress={() => { closeMenu(); props.openSettings(); }}>
              <Text>{label("设置", "Settings")}</Text>
            </Button>
            <MoreModules view={props.view} pendingApprovals={props.pendingApprovals} alertCount={props.alertCount}
              settingsOpen={props.settingsOpen}
              openAlerts={() => { closeMenu(); props.openAlerts(); }}
              navigate={(key) => { closeMenu(); props.navigate(key); }} />
          </Scroll>
        </Popover>
      </View>
    </View>
  );
}
