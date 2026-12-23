import type { Translator } from "../i18n";
import { computed, Text, View } from "nsh";
import { PanelBadge, PanelDetailRow, PanelEmpty, PanelSection, PanelStatus } from "../ui";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { CapabilitySettingRow, CapabilitySettingsStatus } from "./CapabilityPresentation";
import { memberLabel, memberOutcomeLabel, memberRows, memberState } from "./capabilityRows";

export function CapabilityGroupsSettings(props: { model: CapabilitySettingsModel; t: Translator }) {
  const items = computed(() => props.model.items().filter((item) => item.kind === "group"));
  return <View class="gap-3">
    <Text class="text-sm text-muted-foreground">{props.t("capabilities.panel.switch_a_capability_group_on_or_off_and")}</Text>
    <CapabilitySettingsStatus model={props.model} t={props.t} />
    <If when={!props.model.loading() && !props.model.loadError()}>
      <If when={items().length === 0}>
        <PanelEmpty text={props.t("capabilities.panel.no_capability_groups_have_been_configured")} />
      </If>
      <Each of={items()} key={(item) => item.id}>
        {(item) => <PanelSection gap="gap-0">
          <CapabilitySettingRow item={item} model={props.model} t={props.t}>
            <If when={memberRows(item()).length === 0}>
              <Text class="text-sm text-muted-foreground">{props.t("capabilities.panel.no_member_details_were_reported")}</Text>
            </If>
          </CapabilitySettingRow>
          <Each of={memberRows(item())} key={(member) => member.id}>
            {(member) => <PanelDetailRow title={memberLabel(member().id, props.t)} divided>
              <View class="flex-row flex-wrap gap-1">
                <PanelBadge label={member().native_enabled ? props.t("capabilities.panel.member_on") : props.t("capabilities.panel.member_off")} />
                <PanelBadge label={member().effective_enabled ? props.t("capabilities.panel.effective_on") : props.t("capabilities.panel.effective_off")} />
                <If when={memberOutcomeLabel(member(), props.t)}>
                  <PanelBadge label={memberOutcomeLabel(member(), props.t) ?? ""}
                    tone={member().outcome === "failed" ? "error" : undefined} />
                </If>
              </View>
              <Text class="text-sm text-muted-foreground">{memberState(member(), props.t)}</Text>
              <If when={member().error}><PanelStatus error message={member().error ?? ""} /></If>
            </PanelDetailRow>}
          </Each>
        </PanelSection>}
      </Each>
    </If>
  </View>;
}
