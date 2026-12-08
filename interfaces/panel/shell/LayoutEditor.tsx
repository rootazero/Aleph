// Rust owns the layout. The editor derives affordances only while mounted.
import { computed, Text, View } from "nsh";
import { PanelAction, PanelSection, PanelStatus } from "../ui";
import { tabLabel } from "./panelLook";
import type { LayoutSave, PanelView } from "./view";

export function LayoutEditor(props: {
  view: PanelView;
  chinese: () => boolean;
  save: () => LayoutSave;
  onRetry: () => void;
  onMove: (key: string, forward: boolean) => void;
  onHidden: (key: string, hidden: boolean) => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
        {t("Change which tabs appear in the switcher and in what order.", "调整切换器中的页签显隐和顺序。")}
      </Text>
      <PanelSection gap="gap-0">
        <Each of={rows()} key={(row) => row.key}>
          {(row) => {
            const label = () => tabLabel(row().key, row().label, props.chinese());
            const visibilityLabel = () => row().hidden
              ? t(`Show ${label()}`, `显示 ${label()}`)
              : t(`Hide ${label()}`, `隐藏 ${label()}`);
            const labelClass = () => row().available && !row().hidden ? "text-foreground" : "text-muted-foreground";
            const divider = () => row().key === rows()[0]?.key ? "" : "border-t border-border";
            return (
              <View class={`min-h-9 flex-row items-center gap-1 ${divider()}`}>
                <View class="min-w-0 flex-1 flex-row items-baseline gap-2">
                  <Text class={`truncate text-sm ${labelClass()}`}>{label()}</Text>
                  <If when={!row().available}>
                    <Text class="text-xs text-muted-foreground">{t("Unavailable", "暂不可用")}</Text>
                  </If>
                </View>
                <PanelAction tone="quiet" icon accessibilityLabel={t(`Move ${label()} up`, `上移 ${label()}`)}
                  disabled={!row().canMoveUp || locked()} onPress={() => props.onMove(row().key, true)}>
                  <Text accessibilityElementsHidden class="text-sm text-muted-foreground">↑</Text>
                </PanelAction>
                <PanelAction tone="quiet" icon accessibilityLabel={t(`Move ${label()} down`, `下移 ${label()}`)}
                  disabled={!row().canMoveDown || locked()} onPress={() => props.onMove(row().key, false)}>
                  <Text accessibilityElementsHidden class="text-sm text-muted-foreground">↓</Text>
                </PanelAction>
                <PanelAction tone="quiet" accessibilityLabel={visibilityLabel()} class="w-14"
                  disabled={locked()} onPress={() => props.onHidden(row().key, !row().hidden)}>
                  <Text class="text-xs text-primary">{row().hidden ? t("Show", "显示") : t("Hide", "隐藏")}</Text>
                </PanelAction>
              </View>
            );
          }}
        </Each>
      </PanelSection>
      <If when={props.save() === "saving"}>
        <PanelStatus message={t("Saving tab layout…", "正在保存页签布局…")} />
      </If>
      <If when={props.save() === "saved"}>
        <PanelStatus message={t("Tab layout saved", "页签布局已保存")} />
      </If>
      <If when={props.save() === "failed" || locked()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus error message={locked()
            ? t("The device could not read the tab layout.", "此设备未能读取页签布局。")
            : t("The device could not save the tab layout.", "此设备未能保存页签布局。")} />
          <PanelAction tone="neutral" onPress={props.onRetry} label={locked()
            ? t("Retry loading tab layout", "重新读取页签布局")
            : t("Retry saving tab layout", "重新保存页签布局")} />
        </View>
      </If>
    </View>
  );
}
