import { Overlay, Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelView } from "./view";

export type MoreModulesProps = {
  view: () => PanelView | null;
  navigate: (key: string) => void;
  openAlerts: () => void;
  pendingApprovals: () => number;
  alertCount: () => number;
};

export function MoreModules(props: MoreModulesProps & { settingsOpen?: () => boolean }) {
  const slots = () => props.view()?.slots.filter((slot) => slot.state === "live") ?? [];
  const label = (key: string) => props.view()?.tabs.find((tab) => tab.key === key)?.label ?? key;
  return (
    <View>
      <Button class="w-full justify-start" accessibilityLabel="More: Alerts" onPress={props.openAlerts}>
        <Text>Alerts</Text>
        <If when={props.pendingApprovals() > 0}>
          <Text class="text-xs font-semibold text-primary">{props.pendingApprovals()} pending</Text>
        </If>
        <If when={props.alertCount() > 0}>
          <Text class="text-xs font-semibold text-primary">{props.alertCount()} active</Text>
        </If>
      </Button>
      <Each of={slots()} key={(slot) => slot.key}>
        {(slot) => (
          <Button
            class={`w-full justify-start ${!props.settingsOpen?.() && props.view()?.layout.active === slot().key ? "bg-muted" : "active:bg-muted"}`}
            accessibilityLabel={`More: ${label(slot().key)}`}
            onPress={() => props.navigate(slot().key)}
          >
            <Text>{label(slot().key)}</Text>
          </Button>
        )}
      </Each>
    </View>
  );
}

export function MoreDrawer(props: MoreModulesProps & { close: () => void }) {
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      <View class="w-full max-w-sm gap-3 rounded-xl border border-border bg-card p-5 shadow-xl">
        <View class="flex-row items-center justify-between">
          <Text class="text-lg font-semibold">More modules</Text>
          <Button accessibilityLabel="Close more" onPress={props.close}>
            <Text>×</Text>
          </Button>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <MoreModules view={props.view} pendingApprovals={props.pendingApprovals} alertCount={props.alertCount}
            openAlerts={props.openAlerts} navigate={(key) => { props.navigate(key); props.close(); }} />
        </Scroll>
      </View>
    </Overlay>
  );
}
