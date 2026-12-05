// Rust owns the layout. The editor derives affordances only while mounted.
import { computed, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CONTROL, tabLabel } from "./panelLook";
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
  return (
    <View class="gap-3">
      <Text class="text-sm text-muted-foreground">
        {t("Change which tabs appear in the switcher and in what order.", "调整切换器中的页签显隐和顺序。")}
      </Text>
      <View class="gap-1 rounded-(--radius) border border-border bg-card p-2">
        <Each of={rows()} key={(row) => row.key}>
          {(row) => {
            const label = () => tabLabel(row().key, row().label, props.chinese());
            const visibilityLabel = () => row().hidden
              ? t(`Show ${label()}`, `显示 ${label()}`)
              : t(`Hide ${label()}`, `隐藏 ${label()}`);
            const labelClass = () => row().available && !row().hidden ? "text-foreground" : "text-muted-foreground";
            return (
              <View class="flex-row flex-wrap items-center gap-2 rounded-(--radius) px-2 py-1">
                <View class="min-w-32 flex-1 gap-0.5">
                  <Text class={labelClass()}>{label()}</Text>
                  <If when={!row().available}>
                    <Text class="text-xs text-muted-foreground">{t("Unavailable", "暂不可用")}</Text>
                  </If>
                </View>
                <Button accessibilityLabel={t(`Move ${label()} up`, `上移 ${label()}`)}
                  class={PANEL_CONTROL}
                  disabled={!row().canMoveUp || props.save() === "unread"} onPress={() => props.onMove(row().key, true)}>
                  <Text class="text-foreground">{t("Up", "上移")}</Text>
                </Button>
                <Button accessibilityLabel={t(`Move ${label()} down`, `下移 ${label()}`)}
                  class={PANEL_CONTROL}
                  disabled={!row().canMoveDown || props.save() === "unread"} onPress={() => props.onMove(row().key, false)}>
                  <Text class="text-foreground">{t("Down", "下移")}</Text>
                </Button>
                <Button accessibilityLabel={visibilityLabel()}
                  class={PANEL_CONTROL}
                  disabled={props.save() === "unread"} onPress={() => props.onHidden(row().key, !row().hidden)}>
                  <Text class="text-foreground">{row().hidden ? t("Show", "显示") : t("Hide", "隐藏")}</Text>
                </Button>
              </View>
            );
          }}
        </Each>
      </View>
      <If when={props.save() === "saving"}>
        <Text class="text-sm text-muted-foreground">{t("Saving tab layout…", "正在保存页签布局…")}</Text>
      </If>
      <If when={props.save() === "saved"}>
        <Text class="text-sm text-muted-foreground">{t("Tab layout saved", "页签布局已保存")}</Text>
      </If>
      <If when={props.save() === "failed" || props.save() === "unread"}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Text class="text-sm text-destructive">{props.save() === "unread"
            ? t("The device could not read the tab layout.", "此设备未能读取页签布局。")
            : t("The device could not save the tab layout.", "此设备未能保存页签布局。")}</Text>
          <Button onPress={props.onRetry} class={PANEL_CONTROL}>
            <Text class="text-foreground">{props.save() === "unread"
              ? t("Retry loading tab layout", "重新读取页签布局")
              : t("Retry saving tab layout", "重新保存页签布局")}</Text>
          </Button>
        </View>
      </If>
    </View>
  );
}
