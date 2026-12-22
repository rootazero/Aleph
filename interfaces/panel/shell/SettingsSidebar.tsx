import { createTranslator, localeOptions, resolveLocale, type Translator } from "../i18n";
import { signal, Text, View } from "nsh";
import { ListFilter, type FilterFocusRegistration } from "./ListFilter";
import { NavigationRow, PanelScroll } from "../ui";
import type { Density } from "./prefs";
import { SETTINGS_GROUPS, settingsPage, type SettingsSection } from "./settingsSections";

export function SettingsSidebar(props: {
  section: () => SettingsSection;
  t: Translator;
  select: (section: SettingsSection) => void;
  inline?: boolean;
  density?: () => Density;
  registerFilterFocus?: FilterFocusRegistration;
}) {
  const query = signal("");
  const translations = localeOptions.map(option => createTranslator(() => resolveLocale(option.tag)));
  const searchLabel = () => props.t("settings.panel.settings_sidebar_search_settings");
  const groups = () => {
    const search = query().trim().toLowerCase();
    return SETTINGS_GROUPS.map(({ id, title, pages }) => ({ id, title, pages: pages.filter((page) =>
      !search || page[0].includes(search) || translations.some(t =>
        title(t).toLowerCase().includes(search) || page[1](t).toLowerCase().includes(search)),
    ) })).filter(({ pages }) => pages.length > 0);
  };
  const pageList = () => <View class="gap-3 pb-2">
        <Each of={groups()} key={(group) => group.id}>
          {(group) => <View class="gap-0.5">
            <Text class="px-2 text-xs font-semibold text-muted-foreground">{group().title(props.t)}</Text>
            <Each of={group().pages} key={(page) => page[0]}>
              {(page) => {
                const active = () => settingsPage(props.section())?.[0] === page()[0];
                const label = () => page()[1](props.t);
                return <NavigationRow label={props.t("settings.panel.page_label", { name: String(label()) })}
                  selected={active()} density={props.density?.()} onPress={() => props.select(page()[0])}>
                  <Text class="text-sm text-sidebar-foreground">{label()}</Text>
                </NavigationRow>;
              }}
            </Each>
          </View>}
        </Each>
        <If when={groups().length === 0}>
          <Text class="px-2 text-sm text-muted-foreground">{props.t("settings.panel.settings_sidebar_no_matching_settings")}</Text>
        </If>
  </View>;

  return <View class={props.inline ? "gap-2" : "flex-1 min-h-0 gap-2"}>
    <If when={!props.inline}>
      <NavigationRow label={props.t("settings.panel.settings_sidebar_settings_page_overview")}
        selected={props.section() === "all"} density={props.density?.()} onPress={() => props.select("all")}>
        <Text class="text-sm text-sidebar-foreground">{props.t("settings.panel.settings_sidebar_overview")}</Text>
      </NavigationRow>
    </If>
    <ListFilter label={searchLabel()} value={query} onChange={query.set} registerFocus={props.registerFilterFocus} />
    <If when={props.inline} else={<PanelScroll belowHeader restoreKey="settings-sidebar" class="flex-1 min-h-0">{pageList()}</PanelScroll>}>
      {pageList()}
    </If>
  </View>;
}
