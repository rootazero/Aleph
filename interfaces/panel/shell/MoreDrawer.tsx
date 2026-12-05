import { Overlay, Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelOverlaySurface, SidebarAction, SidebarLabel, tabLabel } from "./panelLook";
import type { PanelView } from "./view";

export type MoreModulesProps = {
  chinese: () => boolean;
  view: () => PanelView | null;
  navigate: (key: string) => void;
  openAlerts: () => void;
  pendingApprovals: () => number;
  alertCount: () => number;
};

export function MoreModules(props: MoreModulesProps & { settingsOpen?: () => boolean }) {
  const slots = () => props.view()?.slots.filter((slot) => slot.state === "live") ?? [];
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const label = (key: string) => tabLabel(key, props.view()?.tabs.find((tab) => tab.key === key)?.label ?? key, props.chinese());
  const moreLabel = (name: string) => `${t("More: ", "更多：")}${name}`;
  return (
    <View>
      <SidebarAction label={moreLabel(t("Alerts", "提醒"))} onPress={props.openAlerts}>
        <View class="flex-row items-center gap-2">
          <SidebarLabel>{t("Alerts", "提醒")}</SidebarLabel>
          <If when={props.pendingApprovals() > 0}>
            <Text class="text-xs font-semibold text-primary">{t(`${props.pendingApprovals()} pending`, `${props.pendingApprovals()} 待处理`)}</Text>
          </If>
          <If when={props.alertCount() > 0}>
            <Text class="text-xs font-semibold text-primary">{t(`${props.alertCount()} active`, `${props.alertCount()} 未读`)}</Text>
          </If>
        </View>
      </SidebarAction>
      <Each of={slots()} key={(slot) => slot.key}>
        {(slot) => (
          <SidebarAction
            selected={!props.settingsOpen?.() && props.view()?.layout.active === slot().key}
            label={moreLabel(label(slot().key))}
            onPress={() => props.navigate(slot().key)}
          >
            <SidebarLabel>{label(slot().key)}</SidebarLabel>
          </SidebarAction>
        )}
      </Each>
    </View>
  );
}

export function MoreDrawer(props: MoreModulesProps & { close: () => void }) {
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      <PanelOverlaySurface class="w-full max-w-sm gap-3 p-5">
        <View class="flex-row items-center justify-between">
          <Text class="text-lg font-semibold">{props.chinese() ? "更多模块" : "More modules"}</Text>
          <Button accessibilityLabel={props.chinese() ? "关闭更多模块" : "Close more"} onPress={props.close}>
            <Text>×</Text>
          </Button>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <MoreModules view={props.view} chinese={props.chinese} pendingApprovals={props.pendingApprovals} alertCount={props.alertCount}
            openAlerts={props.openAlerts} navigate={(key) => { props.navigate(key); props.close(); }} />
        </Scroll>
      </PanelOverlaySurface>
    </Overlay>
  );
}
