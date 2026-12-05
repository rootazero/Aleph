import { Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { PANEL_FIELD, SidebarAction, SidebarLabel } from "./panelLook";
import { SETTINGS_GROUPS, settingsPage, type SettingsSection } from "./settingsSections";

export function SettingsSidebar(props: {
  section: () => SettingsSection;
  chinese: () => boolean;
  select: (section: SettingsSection) => void;
  inline?: boolean;
}) {
  const query = signal("");
  const locale = () => props.chinese() ? 1 : 0;
  const searchLabel = () => props.chinese() ? "搜索设置" : "Search settings";
  const groups = () => {
    const search = query().trim().toLowerCase();
    return SETTINGS_GROUPS.map(({ title, pages }) => ({ title, pages: pages.filter((page) =>
      !search || [...title, ...page].some((text) => text.toLowerCase().includes(search)),
    ) })).filter(({ pages }) => pages.length > 0);
  };
  const pageList = () => <View class="gap-3 pb-2">
        <Each of={groups()} key={(group) => group.title[0]}>
          {(group) => <View class="gap-0.5">
            <Text class="px-2 text-xs font-semibold text-muted-foreground">{group().title[locale()]}</Text>
            <Each of={group().pages} key={(page) => page[0]}>
              {(page) => {
                const active = () => settingsPage(props.section())?.[0] === page()[0];
                const label = () => page()[locale() + 1];
                return <SidebarAction label={`${props.chinese() ? "设置页：" : "Settings page: "}${label()}`}
                  selected={active()} onPress={() => props.select(page()[0])}>
                  <SidebarLabel>{label()}</SidebarLabel>
                </SidebarAction>;
              }}
            </Each>
          </View>}
        </Each>
        <If when={groups().length === 0}>
          <Text class="px-2 text-sm text-muted-foreground">{props.chinese() ? "没有匹配的设置" : "No matching settings"}</Text>
        </If>
  </View>;

  return <View class={props.inline ? "gap-2" : "flex-1 min-h-0 gap-2"}>
    <If when={!props.inline}>
      <SidebarAction label={props.chinese() ? "设置页：概览" : "Settings page: Overview"}
        selected={props.section() === "all"} onPress={() => props.select("all")}>
        <SidebarLabel>{props.chinese() ? "概览" : "Overview"}</SidebarLabel>
      </SidebarAction>
    </If>
    <Input class={PANEL_FIELD}
      accessibilityLabel={searchLabel()} placeholder={searchLabel()} value={query()} onChange={({ value }) => query.set(value)} />
    <If when={props.inline} else={<Scroll class="flex-1 min-h-0" scrollbar>{pageList()}</Scroll>}>
      {pageList()}
    </If>
  </View>;
}
