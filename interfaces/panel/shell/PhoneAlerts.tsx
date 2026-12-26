import { type Translator } from "../i18n";
import { Overlay, platform, Scroll, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelFloat, PanelHeading, PanelMeta } from "../ui";
import { type createExecutionApprovals, ExecutionApprovalList } from "../modules/chat/ExecutionApprovals";
import type { PanelSdk } from "./sdk";
import { TelecomApprovals } from "./TelecomApprovals";

export type SystemAlert = { key: string; level: "info" | "warning" | "critical"; count: number | null; message: string | null };

export function PhoneAlerts(props: { t: Translator;
  alerts: () => SystemAlert[];
  tasks?: () => { tree: string; session: string; phase: string }[];
  openTask?: (session: string) => void;
  dismiss: (key: string) => void;
  dismissAll: () => void;
  approvals: ReturnType<typeof createExecutionApprovals>;
  sdk: PanelSdk;
  back?: () => void;
  close: () => void;
}) {
  function taskPhase(phase: string) {
    switch (phase) {
      case "complete": return props.t("chat.panel.completed");
      case "failed": return props.t("chat.panel.failed");
      case "approval": return props.t("chat.panel.waiting_for_approval");
      default: return phase;
    }
  }
  return (
    <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
      {/* NSH's outside press excludes the entire overlay, including its scrim. */}
      <If when={platform.os === "macos"}>
        <View class="absolute inset-0" accessibilityElementsHidden testID="alerts-scrim" onPress={props.close} />
      </If>
      <PanelFloat class="w-full max-w-sm gap-3 p-4">
        <View class="flex-row items-center justify-between gap-2">
          <If when={props.back}>
            {(back) => <PanelAction tone="quiet" icon accessibilityLabel={props.t("approval.panel.back_to_more")} onPress={back()}><Text>‹</Text></PanelAction>}
          </If>
          <Text role="header" class="text-lg font-semibold text-foreground">{props.t("approval.panel.alerts")}</Text>
          <PanelAction tone="quiet" icon accessibilityLabel={props.t("approval.panel.close_alerts")} onPress={props.close}><Text class="text-foreground">×</Text></PanelAction>
        </View>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2 pb-3" accessibilityLabel={props.t("approval.panel.system_alerts")}>
            <PanelHeading level={2}>{props.t("approval.panel.system_alerts")}</PanelHeading>
            <If when={props.alerts().length === 0}><PanelEmpty text={props.t("approval.panel.no_active_system_alerts")} /></If>
            <Each of={props.alerts()} key={(alert) => alert.key}>{(alert) => (
              <View class="flex-row items-center justify-between gap-2 py-1">
                <View class="flex-1">
                  <Text class="text-sm font-medium text-foreground">{alert().level} · {alert().key}</Text>
                  <If when={alert().message !== null}><Text class="text-sm text-muted-foreground">{alert().message}</Text></If>
                  <If when={alert().count !== null}><PanelMeta numeric>{() => props.t("approval.panel.count_count", { count: String(alert().count) })}</PanelMeta></If>
                </View>
                <PanelAction tone="quiet" accessibilityLabel={props.t("approval.panel.dismiss_name", { name: String(alert().key) })} onPress={() => props.dismiss(alert().key)}>
                  <Text class="text-sm text-foreground">{props.t("approval.panel.dismiss")}</Text>
                </PanelAction>
              </View>
            )}</Each>
            <If when={props.alerts().length > 1}>
              <PanelAction class="self-start" label={props.t("approval.panel.dismiss_all_system_alerts")} onPress={props.dismissAll} />
            </If>
          </View>
          <Each of={props.tasks?.() ?? []} key={item => item.session}>{item =>
            <PanelAction label={props.t("teams.panel.board_open_task_subject", {
              subject: `· ${item().tree.slice(0, 8)} · ${taskPhase(item().phase)}`,
            })} onPress={() => props.openTask?.(item().session)} />
          }</Each>
          <View accessibilityLabel={props.t("approval.panel.phone_execution_approvals")}>
            <ExecutionApprovalList t={props.t} state={props.approvals} showEmpty />
          </View>
          <TelecomApprovals t={props.t} sdk={props.sdk} />
        </Scroll>
      </PanelFloat>
    </Overlay>
  );
}
