import { signal, Text, View } from "nsh";
import { ListFilter, type FilterFocusRegistration } from "./ListFilter";
import { NavigationRow, PanelScroll } from "../ui";
import type { Density } from "./prefs";
import { SETTINGS_GROUPS, settingsPage, type SettingsSection } from "./settingsSections";

export function SettingsSidebar(props: {
  section: () => SettingsSection;
  chinese: () => boolean;
  select: (section: SettingsSection) => void;
  inline?: boolean;
  density?: () => Density;
  registerFilterFocus?: FilterFocusRegistration;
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
                return <NavigationRow label={`${props.chinese() ? "设置页：" : "Settings page: "}${label()}`}
                  selected={active()} density={props.density?.()} onPress={() => props.select(page()[0])}>
                  <Text class="text-sm text-sidebar-foreground">{label()}</Text>
                </NavigationRow>;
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
      <NavigationRow label={props.chinese() ? "设置页：概览" : "Settings page: Overview"}
        selected={props.section() === "all"} density={props.density?.()} onPress={() => props.select("all")}>
        <Text class="text-sm text-sidebar-foreground">{props.chinese() ? "概览" : "Overview"}</Text>
      </NavigationRow>
    </If>
    <ListFilter label={searchLabel()} value={query} onChange={query.set} registerFocus={props.registerFilterFocus} />
    <If when={props.inline} else={<PanelScroll belowHeader restoreKey="settings-sidebar" class="flex-1 min-h-0">{pageList()}</PanelScroll>}>
      {pageList()}
    </If>
  </View>;
}
