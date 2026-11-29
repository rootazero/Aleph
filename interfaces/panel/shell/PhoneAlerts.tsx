import { cleanup, Overlay, Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import { ExecutionApprovals } from "../modules/chat/ExecutionApprovals";
import type { PanelSdk } from "./sdk";

export function PhoneAlerts(props: { sdk: PanelSdk; back: () => void; close: () => void }) {
  cleanup(() => props.sdk.dispose());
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
            <ExecutionApprovals sdk={props.sdk} />
          </View>
        </Scroll>
      </View>
    </Overlay>
  );
}
