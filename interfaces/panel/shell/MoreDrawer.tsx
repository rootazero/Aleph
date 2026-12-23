import { type Translator } from "../i18n";
import { Overlay, Scroll, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelFloat } from "../ui";
import type { Density } from "./prefs";
import { tabLabel, type PanelView } from "./view";

export type MoreModulesProps = {
  view: () => PanelView | null;
  t: Translator;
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
  const label = (key: string) => tabLabel(props.view(), key, props.t);
  const moreLabel = (text: string) => props.t("shell.panel.more_text", { text: String(text) });
  const settings = () => props.t("shell.panel.settings");
  const alerts = () => props.t("shell.panel.alerts");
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
          <Text class="text-xs font-semibold text-primary">{props.t("shell.panel.count_pending", { count: String(props.pendingApprovals()) })}</Text>
        </If>
        <If when={props.alertCount() > 0}>
          <Text class="text-xs font-semibold text-primary">{props.t("shell.panel.count_active", { count: String(props.alertCount()) })}</Text>
        </If>
      </NavigationRow>
      <Each of={slots()} key={(slot) => slot.key}>
        {(slot) => (
          <If when={slot().state === "live"} else={
            <Text class="px-2 py-1 text-sm text-muted-foreground">{slot().key} · {props.t("shell.panel.unavailable")}</Text>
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
          <Text class="text-base font-semibold text-foreground">{props.t("shell.panel.more_modules")}</Text>
          <PanelAction tone="quiet" icon accessibilityLabel={props.t("shell.panel.close_more")} onPress={props.close}>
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
