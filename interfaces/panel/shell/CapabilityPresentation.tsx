import type { Translator } from "../i18n";
import { Text, type JSX } from "nsh";
import { PanelAction, PanelBadge, PanelDetailRow, PanelEmpty, PanelSection, PanelSwitch } from "../ui";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { capabilityBadge, capabilityBadgeLabel } from "./capabilityRows";
import type { CapabilitySetting } from "./capabilitySettings";

export function CapabilitySettingsStatus(props: { model: CapabilitySettingsModel; t: Translator }) {
  return <>
    <If when={props.model.loading()}>
      <Text class="text-sm text-muted-foreground">{props.t("capabilities.panel.loading_capability_settings")}</Text>
    </If>
    <If when={!props.model.loading() && props.model.unsupported()}>
      <PanelEmpty text={props.t("capabilities.panel.this_gateway_does_not_support_capability_settings")} />
    </If>
    <If when={!props.model.loading() && props.model.loadError() && !props.model.unsupported()}>
      <PanelSection>
        <Text class="text-sm text-destructive">{props.model.loadError()}</Text>
        <PanelAction tone="neutral" class="self-start" label={props.t("capabilities.panel.retry_capability_settings")}
          onPress={() => void props.model.refresh()} />
      </PanelSection>
    </If>
  </>;
}

export function CapabilitySettingRow(props: {
  item: () => CapabilitySetting;
  model: CapabilitySettingsModel;
  t: Translator;
  divided?: boolean;
  lockedHint?: string;
  children: JSX.Element;
}) {
  const badge = () => capabilityBadge(props.item());
  return <PanelDetailRow title={props.item().label} divided={props.divided} control={
    <PanelSwitch bare label={props.item().label} hint={props.lockedHint} class="shrink-0"
      checked={props.item().configured_enabled}
      disabled={!props.item().editable || props.model.loading() || props.model.writing() !== null || !!props.model.loadError()}
      change={(checked) => props.model.set(props.item(), checked)} />
  }>
    <PanelBadge label={capabilityBadgeLabel(badge(), props.t)}
      tone={badge() === "failed" || badge() === "blocked" ? "error" : badge() === "enabled" ? "positive" : undefined} />
    {props.children}
    <If when={props.lockedHint}>
      <Text class="text-sm text-muted-foreground">{props.lockedHint}</Text>
    </If>
    <If when={props.item().blocked_reason}>
      <Text class="text-sm text-destructive">{props.item().blocked_reason}</Text>
    </If>
    <If when={props.model.notice()?.id === props.item().id}>
      <Text class="text-sm text-muted-foreground" accessibilityLiveRegion="polite">{props.model.notice()?.text(props.t)}</Text>
    </If>
  </PanelDetailRow>;
}
