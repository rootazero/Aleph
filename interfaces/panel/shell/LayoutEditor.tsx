import { type Translator } from "../i18n";
// Rust owns the layout. The editor derives affordances only while mounted.
import { computed, Text, View } from "nsh";
import { PanelAction, PanelSection, PanelStatus } from "../ui";
import { localizedTabLabel, type LayoutSave, type PanelView } from "./view";

export function LayoutEditor(props: {
  view: PanelView;
  t: Translator;
  save: () => LayoutSave;
  onRetry: () => void;
  onMove: (key: string, forward: boolean) => void;
  onHidden: (key: string, hidden: boolean) => void;
}) {
  const { t } = props;
  const rows = computed(() => {
    const { tabs, layout } = props.view;
    const byKey = new Map(tabs.map((tab) => [tab.key, tab]));
    const hidden = new Set(layout.hidden);
    return layout.order.map((key, index) => ({
      key, label: byKey.get(key)?.label ?? key, hidden: hidden.has(key),
      available: byKey.get(key)?.status === "enabled",
      canMoveUp: index > 0, canMoveDown: index + 1 < layout.order.length,
    }));
  });
  const locked = () => props.save() === "unread";
  return (
    <View class="gap-3">
      <Text class="text-xs text-muted-foreground">
        {t("shell.panel.change_which_tabs_appear_in_the_switcher_and_in_what")}
      </Text>
      <PanelSection gap="gap-0">
        <Each of={rows()} key={(row) => row.key}>
          {(row) => {
            const label = () => localizedTabLabel(row().key, row().label, props.t);
            const visibilityLabel = () => row().hidden
              ? t("shell.panel.show_label", { label: String(label()) })
              : t("shell.panel.hide_label", { label: String(label()) });
            const labelClass = () => row().available && !row().hidden ? "text-foreground" : "text-muted-foreground";
            const divider = () => row().key === rows()[0]?.key ? "" : "border-t border-border";
            return (
              <View class={`min-h-9 flex-row items-center gap-1 ${divider()}`}>
                <View class="min-w-0 flex-1 flex-row items-baseline gap-2">
                  <Text class={`truncate text-sm ${labelClass()}`}>{label()}</Text>
                  <If when={!row().available}>
                    <Text class="text-xs text-muted-foreground">{t("shell.panel.layout_unavailable")}</Text>
                  </If>
                </View>
                <PanelAction tone="quiet" icon accessibilityLabel={t("shell.panel.move_label_up", { label: String(label()) })}
                  disabled={!row().canMoveUp || locked()} onPress={() => props.onMove(row().key, true)}>
                  <Text accessibilityElementsHidden class="text-sm text-muted-foreground">↑</Text>
                </PanelAction>
                <PanelAction tone="quiet" icon accessibilityLabel={t("shell.panel.move_label_down", { label: String(label()) })}
                  disabled={!row().canMoveDown || locked()} onPress={() => props.onMove(row().key, false)}>
                  <Text accessibilityElementsHidden class="text-sm text-muted-foreground">↓</Text>
                </PanelAction>
                <PanelAction tone="quiet" accessibilityLabel={visibilityLabel()} class="w-14"
                  disabled={locked()} onPress={() => props.onHidden(row().key, !row().hidden)}>
                  <Text class="text-xs text-primary">{row().hidden ? t("shell.panel.show") : t("shell.panel.hide")}</Text>
                </PanelAction>
              </View>
            );
          }}
        </Each>
      </PanelSection>
      <If when={props.save() === "saving"}>
        <PanelStatus message={t("shell.panel.saving_tab_layout")} />
      </If>
      <If when={props.save() === "saved"}>
        <PanelStatus message={t("shell.panel.tab_layout_saved")} />
      </If>
      <If when={props.save() === "failed" || locked()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus error message={locked()
            ? t("shell.panel.the_device_could_not_read_the_tab_layout")
            : t("shell.panel.the_device_could_not_save_the_tab_layout")} />
          <PanelAction tone="neutral" onPress={props.onRetry} label={locked()
            ? t("shell.panel.retry_loading_tab_layout")
            : t("shell.panel.retry_saving_tab_layout")} />
        </View>
      </If>
    </View>
  );
}
