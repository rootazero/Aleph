import { Overlay, Scroll, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelFloat } from "../ui";
import type { Density } from "./prefs";
import { tabLabel, type PanelView } from "./view";

export type MoreModulesProps = {
  view: () => PanelView | null;
  chinese: () => boolean;
  density: () => Density;
  settingsOpen: () => boolean;
  navigate: (key: string) => void;
  openSettings: () => void;
  openAlerts: () => void;
  pendingApprovals: () => number;
  alertCount: () => number;
};

export function MoreModules(props: MoreModulesProps & { showUnavailable?: boolean; hideSettings?: boolean }) {
  const slots = () => props.view()?.slots.filter((slot) => props.showUnavailable || slot.state === "live") ?? [];
  const label = (key: string) => tabLabel(props.view(), key, props.chinese());
  const moreLabel = (text: string) => `${props.chinese() ? "更多：" : "More: "}${text}`;
  const settings = () => props.chinese() ? "设置" : "Settings";
  const alerts = () => props.chinese() ? "提醒" : "Alerts";
  return (
    <View>
      <If when={!props.hideSettings}>
        <NavigationRow label={moreLabel(settings())} selected={props.settingsOpen()} density={props.density()} onPress={props.openSettings}>
          <Text class="text-sm text-sidebar-foreground">{settings()}</Text>
        </NavigationRow>
      </If>
      <NavigationRow label={moreLabel(alerts())} selected={false} density={props.density()} onPress={props.openAlerts}>
        <Text class="text-sm text-sidebar-foreground">{alerts()}</Text>
        <If when={props.pendingApprovals() > 0}>
          <Text class="text-xs font-semibold text-primary">{props.chinese() ? `${props.pendingApprovals()} 项待批准` : `${props.pendingApprovals()} pending`}</Text>
        </If>
        <If when={props.alertCount() > 0}>
          <Text class="text-xs font-semibold text-primary">{props.chinese() ? `${props.alertCount()} 项活动提醒` : `${props.alertCount()} active`}</Text>
        </If>
      </NavigationRow>
      <Each of={slots()} key={(slot) => slot.key}>
        {(slot) => (
          <If when={slot().state === "live"} else={
            <Text class="px-2 py-1 text-sm text-muted-foreground">{slot().key} · {props.chinese() ? "不可用" : "unavailable"}</Text>
          }>
            <NavigationRow label={moreLabel(label(slot().key))} density={props.density()}
              selected={!props.settingsOpen() && props.view()?.layout.active === slot().key}
              onPress={() => props.navigate(slot().key)}>
              <Text class="text-sm text-sidebar-foreground">{label(slot().key)}</Text>
            </NavigationRow>
          </If>
        )}
      </Each>
    </View>
  );
}

export function MoreDrawer(props: MoreModulesProps & { close: () => void }) {
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      <PanelFloat class="w-full max-w-sm gap-3 p-5">
        <View class="flex-row items-center justify-between">
          <Text class="text-base font-semibold text-foreground">{props.chinese() ? "更多模块" : "More modules"}</Text>
          <PanelAction tone="quiet" icon accessibilityLabel={props.chinese() ? "关闭更多" : "Close more"} onPress={props.close}>
            <Text accessibilityElementsHidden class="text-base text-muted-foreground">×</Text>
          </PanelAction>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <MoreModules {...props} />
        </Scroll>
      </PanelFloat>
    </Overlay>
  );
}
