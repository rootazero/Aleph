import { Text, View, type JSX } from "nsh";
import { Switch } from "nsh/base";
import { PANEL_CARD } from "./panelLook";
import { SettingsButton, SettingsGroup } from "./SettingsControls";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import { capabilityBadge, capabilityBadgeLabel } from "./capabilityRows";
import type { CapabilitySetting } from "./capabilitySettings";

export function SettingsSection(props: { title: string; children: JSX.Element }) {
  return <SettingsGroup title={props.title} gap="gap-0">{props.children}</SettingsGroup>;
}

export function SettingsRow(props: { title: string; divided?: boolean; control?: JSX.Element; children: JSX.Element }) {
  return <View class={`flex-row items-start gap-3 px-3 py-2.5 ${props.divided ? "border-t border-border" : ""}`}>
    <View class="min-w-0 flex-1 gap-1">
      <Text class="font-medium text-foreground">{props.title}</Text>
      {props.children}
    </View>
    {props.control}
  </View>;
}

export function SettingsBadge(props: { label: string; tone?: "positive" | "error" }) {
  const colors = () => props.tone === "error" ? "text-destructive" : props.tone === "positive" ? "text-primary" : "text-muted-foreground";
  return <Text class={`self-start rounded-(--radius) bg-muted px-1.5 py-0.5 text-xs ${colors()}`}>{props.label}</Text>;
}

export function SettingsEmptyState(props: { text: string }) {
  return <View class="items-center rounded-(--radius) border border-dashed border-border px-4 py-6">
    <Text class="text-center text-sm text-muted-foreground">{props.text}</Text>
  </View>;
}

export function CapabilitySettingsStatus(props: { model: CapabilitySettingsModel; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  return <>
    <If when={props.model.loading()}>
      <Text class="text-sm text-muted-foreground">{t("Loading capability settings…", "正在加载能力设置…")}</Text>
    </If>
    <If when={!props.model.loading() && props.model.unsupported()}>
      <SettingsEmptyState text={t("This Gateway does not support capability settings.", "此 Gateway 尚不支持能力设置。")} />
    </If>
    <If when={!props.model.loading() && props.model.loadError() && !props.model.unsupported()}>
      <View class={`${PANEL_CARD} items-start gap-2 p-3`}>
        <Text class="text-sm text-destructive">{props.model.loadError()}</Text>
        <SettingsButton label={t("Retry capability settings", "重试加载能力设置")} onPress={() => void props.model.refresh()} />
      </View>
    </If>
  </>;
}

export function CapabilitySettingRow(props: {
  item: () => CapabilitySetting;
  model: CapabilitySettingsModel;
  chinese: () => boolean;
  divided?: boolean;
  lockedHint?: string;
  children: JSX.Element;
}) {
  const badge = () => capabilityBadge(props.item());
  return <SettingsRow title={props.item().label} divided={props.divided} control={
    <Switch accessibilityLabel={props.item().label} accessibilityHint={props.lockedHint}
      checked={props.item().configured_enabled}
      disabled={!props.item().editable || props.model.loading() || props.model.writing() !== null || !!props.model.loadError()}
      onChange={({ checked }) => void props.model.set(props.item(), checked)}
      hitSlop={6} class="mt-0.5 shrink-0 rounded-full focus-visible:outline focus-visible:outline-ring disabled:opacity-50"
      trackClass={`h-5 w-9 flex-row rounded-full p-0.5 ${props.item().configured_enabled ? "justify-end bg-primary" : "bg-muted"}`}
      thumbClass="size-4 rounded-full bg-background" />
  }>
    <SettingsBadge label={capabilityBadgeLabel(badge(), props.chinese())}
      tone={badge() === "failed" || badge() === "blocked" ? "error" : badge() === "enabled" ? "positive" : undefined} />
    {props.children}
    <If when={props.lockedHint}>
      <Text class="text-sm text-muted-foreground">{props.lockedHint}</Text>
    </If>
    <If when={props.item().blocked_reason}>
      <Text class="text-sm text-destructive">{props.item().blocked_reason}</Text>
    </If>
    <If when={props.model.notice()?.id === props.item().id}>
      <Text class="text-sm text-muted-foreground" accessibilityLiveRegion="polite">{props.model.notice()?.text(props.chinese())}</Text>
    </If>
  </SettingsRow>;
}
