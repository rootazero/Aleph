import { computed, Text, View } from "nsh";
import { PanelSection, PanelStatus } from "../ui";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { memberLabel, memberOutcomeLabel, memberRows, memberState } from "./capabilityRows";
import { CapabilitySettingRow, CapabilitySettingsStatus, SettingsBadge, SettingsEmptyState, SettingsRow } from "./SettingsRows";

export function CapabilityGroupsSettings(props: { model: CapabilitySettingsModel; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const items = computed(() => props.model.items().filter((item) => item.kind === "group"));
  return <View class="gap-3">
    <Text class="text-sm text-muted-foreground">{t("Switch a capability group on or off and inspect how its members are running.", "启用或停用能力组，并查看组内成员的运行状态。")}</Text>
    <CapabilitySettingsStatus model={props.model} chinese={props.chinese} />
    <If when={!props.model.loading() && !props.model.loadError()}>
      <If when={items().length === 0}>
        <SettingsEmptyState text={t("No capability groups have been configured.", "尚未配置能力组。")} />
      </If>
      <Each of={items()} key={(item) => item.id}>
        {(item) => <PanelSection gap="gap-0">
          <CapabilitySettingRow item={item} model={props.model} chinese={props.chinese}>
            <If when={memberRows(item()).length === 0}>
              <Text class="text-sm text-muted-foreground">{t("No member details were reported.", "Gateway 未返回成员明细。")}</Text>
            </If>
          </CapabilitySettingRow>
          <Each of={memberRows(item())} key={(member) => member.id}>
            {(member) => <SettingsRow title={memberLabel(member().id, props.chinese())} divided>
              <View class="flex-row flex-wrap gap-1">
                <SettingsBadge label={member().native_enabled ? t("Member on", "成员已启用") : t("Member off", "成员已停用")} />
                <SettingsBadge label={member().effective_enabled ? t("Effective: on", "生效状态：开") : t("Effective: off", "生效状态：关")} />
                <If when={memberOutcomeLabel(member(), props.chinese())}>
                  <SettingsBadge label={memberOutcomeLabel(member(), props.chinese()) ?? ""}
                    tone={member().outcome === "failed" ? "error" : undefined} />
                </If>
              </View>
              <Text class="text-sm text-muted-foreground">{memberState(member(), props.chinese())}</Text>
              <If when={member().error}><PanelStatus error message={member().error ?? ""} /></If>
            </SettingsRow>}
          </Each>
        </PanelSection>}
      </Each>
    </If>
  </View>;
}
