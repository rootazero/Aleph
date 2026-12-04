import { Overlay, Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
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
      <View class="w-full max-w-sm gap-3 rounded-xl border border-border bg-card p-5 shadow-xl">
        <View class="flex-row items-center justify-between gap-2">
          <If when={props.back}>
            {(back) => <Button accessibilityLabel="Back to more" onPress={back()}><Text>‹</Text></Button>}
          </If>
          <Text class="text-lg font-semibold">Alerts</Text>
          <Button accessibilityLabel="Close alerts" onPress={props.close}><Text>×</Text></Button>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2 pb-3" accessibilityLabel="System alerts">
            <Text class="font-semibold">System alerts</Text>
            <If when={props.alerts().length === 0}><Text>No active system alerts.</Text></If>
            <Each of={props.alerts()} key={(alert) => alert.key}>{(alert) => (
              <View class="flex-row items-center justify-between gap-2 py-1">
                <View class="flex-1">
                  <Text class="font-semibold">{alert().level} · {alert().key}</Text>
                  <If when={alert().message !== null}><Text>{alert().message}</Text></If>
                  <If when={alert().count !== null}><Text>Count: {alert().count}</Text></If>
                </View>
                <Button accessibilityLabel={`Dismiss ${alert().key}`} onPress={() => props.dismiss(alert().key)}><Text>Dismiss</Text></Button>
              </View>
            )}</Each>
            <If when={props.alerts().length > 1}>
              <Button onPress={props.dismissAll}><Text>Dismiss all system alerts</Text></Button>
            </If>
          </View>
          <View accessibilityLabel="Phone execution approvals">
            <ExecutionApprovalList state={props.approvals} />
          </View>
          <TelecomApprovals sdk={props.sdk} />
        </Scroll>
      </View>
    </Overlay>
  );
}
