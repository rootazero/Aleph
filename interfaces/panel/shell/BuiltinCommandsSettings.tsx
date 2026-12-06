import { computed, signal, Text, View } from "nsh";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { builtinGroups, builtinSummary, lockReason } from "./capabilityRows";
import { SettingsInput } from "./SettingsControls";
import { CapabilitySettingRow, CapabilitySettingsStatus, SettingsBadge, SettingsEmptyState, SettingsSection } from "./SettingsRows";

export function BuiltinCommandsSettings(props: { model: CapabilitySettingsModel; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const query = signal("");
  const items = computed(() => props.model.items().filter((item) => item.kind === "builtin"));
  const summary = computed(() => builtinSummary(items()));
  const groups = computed(() => builtinGroups(items(), query(), props.chinese()));
  const ready = () => !props.model.loading() && !props.model.loadError();
  return <View class="gap-3">
    <Text class="text-sm text-muted-foreground">{t("Choose which built-in commands are available.", "选择可以使用的内置命令。")}</Text>
    <CapabilitySettingsStatus model={props.model} chinese={props.chinese} />
    <If when={ready() && summary().total === 0}>
      <SettingsEmptyState text={t("No built-in commands are available.", "没有可用的内置命令。")} />
    </If>
    <If when={ready() && summary().total > 0}>
      <SettingsInput accessibilityLabel={t("Search built-in commands", "搜索内置命令")}
        placeholder={t("Search by name, alias, or description", "按名称、别名或描述搜索")}
        value={query()} onChange={({ value }) => query.set(value)} />
      <Text class="text-sm text-muted-foreground">{t(
        `${summary().total} ${summary().total === 1 ? "command" : "commands"} · ${summary().disabled} disabled`,
        `共 ${summary().total} 条 · ${summary().disabled} 条已停用`,
      )}</Text>
      <If when={groups().length === 0}>
        <SettingsEmptyState text={t("No commands match your search.", "没有匹配的命令。")} />
      </If>
      <Each of={groups()} key={(group) => group.key}>
        {(group) => <SettingsSection title={`${group().title} (${group().rows.length})`}>
          <Each of={group().rows} key={(item) => item.id}>
            {(item, index) => <CapabilitySettingRow item={item} model={props.model} chinese={props.chinese}
              divided={index() > 0} lockedHint={lockReason(item(), props.chinese())}>
              <If when={item().description}>
                <Text class="text-sm text-muted-foreground">{item().description}</Text>
              </If>
              <If when={item().param_hint}>
                <Text class="font-mono text-xs text-muted-foreground">{item().param_hint}</Text>
              </If>
              <View class="flex-row flex-wrap gap-1">
                <Each of={item().aliases} key={(alias) => alias}>
                  {(alias) => <SettingsBadge label={alias()} />}
                </Each>
              </View>
            </CapabilitySettingRow>}
          </Each>
        </SettingsSection>}
      </Each>
    </If>
  </View>;
}
