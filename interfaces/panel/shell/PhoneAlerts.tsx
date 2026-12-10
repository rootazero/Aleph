import { Overlay, platform, Scroll, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelFloat, PanelHeading, PanelMeta } from "../ui";
import { type createExecutionApprovals, ExecutionApprovalList } from "../modules/chat/ExecutionApprovals";
import type { PanelSdk } from "./sdk";
import { TelecomApprovals } from "./TelecomApprovals";

export type SystemAlert = { key: string; level: "info" | "warning" | "critical"; count: number | null; message: string | null };

export function PhoneAlerts(props: {
  alerts: () => SystemAlert[];
  dismiss: (key: string) => void;
  dismissAll: () => void;
  approvals: ReturnType<typeof createExecutionApprovals>;
  sdk: PanelSdk;
  back?: () => void;
  close: () => void;
}) {
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      {/* NSH's outside press excludes the entire overlay, including its scrim. */}
      <If when={platform.os === "macos"}>
        <View class="absolute inset-0" accessibilityElementsHidden testID="alerts-scrim" onPress={props.close} />
      </If>
      <PanelFloat class="w-full max-w-sm gap-3 p-4">
        <View class="flex-row items-center justify-between gap-2">
          <If when={props.back}>
            {(back) => <PanelAction tone="quiet" icon accessibilityLabel="Back to more" onPress={back()}><Text>‹</Text></PanelAction>}
          </If>
          <Text role="header" class="text-lg font-semibold text-foreground">Alerts</Text>
          <PanelAction tone="quiet" icon accessibilityLabel="Close alerts" onPress={props.close}><Text class="text-foreground">×</Text></PanelAction>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2 pb-3" accessibilityLabel="System alerts">
            <PanelHeading level={2}>System alerts</PanelHeading>
            <If when={props.alerts().length === 0}><PanelEmpty text="No active system alerts." /></If>
            <Each of={props.alerts()} key={(alert) => alert.key}>{(alert) => (
              <View class="flex-row items-center justify-between gap-2 py-1">
                <View class="flex-1">
                  <Text class="text-sm font-medium text-foreground">{alert().level} · {alert().key}</Text>
                  <If when={alert().message !== null}><Text class="text-sm text-muted-foreground">{alert().message}</Text></If>
                  <If when={alert().count !== null}><PanelMeta numeric>{() => `Count: ${alert().count}`}</PanelMeta></If>
                </View>
                <PanelAction tone="quiet" accessibilityLabel={`Dismiss ${alert().key}`} onPress={() => props.dismiss(alert().key)}>
                  <Text class="text-sm text-foreground">Dismiss</Text>
                </PanelAction>
              </View>
            )}</Each>
            <If when={props.alerts().length > 1}>
              <PanelAction class="self-start" label="Dismiss all system alerts" onPress={props.dismissAll} />
            </If>
          </View>
          <View accessibilityLabel="Phone execution approvals">
            <ExecutionApprovalList state={props.approvals} />
          </View>
          <TelecomApprovals sdk={props.sdk} />
        </Scroll>
      </PanelFloat>
    </Overlay>
  );
}
