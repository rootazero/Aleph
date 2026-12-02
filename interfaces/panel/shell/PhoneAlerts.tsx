import { Overlay, Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type createExecutionApprovals, ExecutionApprovalList } from "../modules/chat/ExecutionApprovals";
import type { PanelSdk } from "./sdk";
import { TelecomApprovals } from "./TelecomApprovals";

export function PhoneAlerts(props: {
  approvals: ReturnType<typeof createExecutionApprovals>;
  sdk: PanelSdk;
  back: () => void;
  close: () => void;
}) {
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      <View class="w-full max-w-sm gap-3 rounded-xl border border-border bg-card p-5 shadow-xl">
        <View class="flex-row items-center justify-between gap-2">
          <Button accessibilityLabel="Back to more" onPress={props.back}><Text>‹</Text></Button>
          <Text class="text-lg font-semibold">Alerts</Text>
          <Button accessibilityLabel="Close alerts" onPress={props.close}><Text>×</Text></Button>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <View accessibilityLabel="Phone execution approvals">
            <ExecutionApprovalList state={props.approvals} />
          </View>
          <TelecomApprovals sdk={props.sdk} />
        </Scroll>
      </View>
    </Overlay>
  );
}
