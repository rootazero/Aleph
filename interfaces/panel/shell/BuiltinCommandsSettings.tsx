import type { Translator } from "../i18n";
import { computed, signal, Text, View } from "nsh";
import { PanelBadge, PanelEmpty, PanelInput, PanelSection } from "../ui";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { CapabilitySettingRow, CapabilitySettingsStatus } from "./CapabilityPresentation";
import { builtinGroups, builtinSummary, lockReason } from "./capabilityRows";

export function BuiltinCommandsSettings(props: { model: CapabilitySettingsModel; t: Translator }) {
  const query = signal("");
  const items = computed(() => props.model.items().filter((item) => item.kind === "builtin"));
  const summary = computed(() => builtinSummary(items()));
  const groups = computed(() => builtinGroups(items(), query(), props.t));
  const ready = () => !props.model.loading() && !props.model.loadError();
  return <View class="gap-3">
    <Text class="text-sm text-muted-foreground">{props.t("capabilities.panel.choose_which_built_in_commands_are_available")}</Text>
    <CapabilitySettingsStatus model={props.model} t={props.t} />
    <If when={ready() && summary().total === 0}>
      <PanelEmpty text={props.t("capabilities.panel.no_built_in_commands_are_available")} />
    </If>
    <If when={ready() && summary().total > 0}>
      <PanelInput accessibilityLabel={props.t("capabilities.panel.search_built_in_commands")}
        placeholder={props.t("capabilities.panel.search_by_name_alias_or_description")}
        value={query()} onChange={({ value }) => query.set(value)} />
      <Text class="text-sm text-muted-foreground">{props.t("capabilities.panel.command_summary", { total: summary().total, disabled: String(summary().disabled) })}</Text>
      <If when={groups().length === 0}>
        <PanelEmpty text={props.t("capabilities.panel.no_commands_match_your_search")} />
      </If>
      <Each of={groups()} key={(group) => group.key}>
        {(group) => <PanelSection title={`${group().title} (${group().rows.length})`} gap="gap-0">
          <Each of={group().rows} key={(item) => item.id}>
            {(item, index) => <CapabilitySettingRow item={item} model={props.model} t={props.t}
              divided={index() > 0} lockedHint={lockReason(item(), props.t)}>
              <If when={item().description}>
                <Text class="text-sm text-muted-foreground">{item().description}</Text>
              </If>
              <If when={item().param_hint}>
                <Text class="font-mono text-xs text-muted-foreground">{item().param_hint}</Text>
              </If>
              <View class="flex-row flex-wrap gap-1">
                <Each of={item().aliases} key={(alias) => alias}>
                  {(alias) => <PanelBadge label={alias()} />}
                </Each>
              </View>
            </CapabilitySettingRow>}
          </Each>
        </PanelSection>}
      </Each>
    </If>
  </View>;
}
