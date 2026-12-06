import { SettingsButton } from "./SettingsControls";
import { cleanup, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";
import {
  capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting,
  type CapabilitySetting,
} from "./capabilitySettings";

export function createCapabilitySettings(sdk: PanelSdk, chinese: () => boolean = () => false, observeGroups = false) {
  const items = signal<CapabilitySetting[]>([]);
  const loading = signal(true);
  const loadError = signal("");
  const unsupported = signal(false);
  const writing = signal<string | null>(null);
  const notice = signal<{ id: string; text: string } | null>(null);
  let active = true;
  let revision = 0;
  let reloadPending = false;
  const refresh = async () => {
    if (writing()) {
      reloadPending = true;
      return;
    }
    const request = ++revision;
    if (loadError()) loading.set(true);
    try {
      const result = await capabilitySettings(sdk);
      if (!active || request !== revision) return;
      items.set(result);
      loadError.set("");
      unsupported.set(false);
    } catch (error) {
      if (active && request === revision) {
        unsupported.set(error instanceof RpcError && error.code === -32601);
        loadError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (active && request === revision) loading.set(false);
    }
  };
  const set = async (item: CapabilitySetting, enabled: boolean) => {
    if (!item.editable || writing() || loadError()) return;
    writing.set(item.id);
    notice.set(null);
    ++revision;
    try {
      const receipt = await setCapabilitySetting(sdk, item, enabled);
      if (!active) return;
      items.set(items().map((current) => current.id === receipt.item.id ? receipt.item : current));
      notice.set({ id: item.id, text: capabilityReceiptMessage(receipt, chinese()) });
      return true;
    } catch (error) {
      if (!active) return;
      const conflict = capabilityRevisionConflict(error);
      const conflictMessage = chinese()
        ? "此设置已更改。请查看当前值后重试。"
        : "This setting changed. Review its current value and try again.";
      notice.set({ id: item.id, text: conflict ? conflictMessage : error instanceof Error ? error.message : String(error) });
      reloadPending = true;
    } finally {
      if (active) {
        writing.set(null);
        if (reloadPending) {
          reloadPending = false;
          void refresh();
        }
      }
    }
  };
  const unsubscribe = sdk.on("config.changed", () => void refresh());
  const unsubscribeStale = sdk.on("connection.stale", () => void refresh());
  const unsubscribeGroup = observeGroups ? sdk.on("capability.group.changed", () => void refresh()) : undefined;
  cleanup(() => {
    active = false;
    unsubscribe();
    unsubscribeStale();
    unsubscribeGroup?.();
  });
  void refresh();
  return { items, loading, loadError, unsupported, writing, notice, refresh, set };
}

export type CapabilitySettingsModel = ReturnType<typeof createCapabilitySettings>;

export function CapabilityActivation(props: {
  model: CapabilitySettingsModel;
  kinds: readonly string[];
  title?: string;
  filter?: (item: CapabilitySetting) => boolean;
  chinese?: () => boolean;
  disabled?: () => boolean;
  onApplied?: () => void;
}) {
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const selected = () => props.model.items().filter((item) => props.kinds.includes(item.kind) && (props.filter?.(item) ?? true));
  const state = (item: CapabilitySetting) => {
    const observed = item.configured_enabled !== item.effective_enabled
      ? (item.effective_enabled ? t("Currently enabled", "当前已启用") : t("Currently disabled", "当前未启用"))
      : undefined;
    return [item.origin, ...item.aliases, item.runtime_state.replaceAll("_", " "), observed, item.blocked_reason].filter(Boolean).join(" · ");
  };
  return (
    <View class="gap-2">
      <If when={props.title}><Text class="text-lg text-foreground">{props.title}</Text></If>
      <If when={props.model.loading()}><Text class="text-muted-foreground">{t("Loading capability settings…", "正在加载能力设置…")}</Text></If>
      <If when={props.model.loadError() && !props.model.unsupported()}>
        <View class="gap-1">
          <Text class="text-muted-foreground">{props.model.loadError()}</Text>
          <SettingsButton onPress={() => void props.model.refresh()} label={t("Retry capability settings", "重试加载能力设置")} />
        </View>
      </If>
      <Each of={selected()} key={(item) => item.id}>
        {(item) => (
          <View class="gap-1">
            <Checkbox checked={item().configured_enabled} disabled={props.disabled?.() || !item().editable || props.model.writing() !== null || !!props.model.loadError()}
              onChange={({ checked }) => void props.model.set(item(), checked).then(applied => { if (applied) props.onApplied?.(); })}>
              <Text>{item().label}</Text>
            </Checkbox>
            <Text class="text-muted-foreground">{state(item())}</Text>
            <If when={props.model.notice()?.id === item().id}>
              <Text class="text-muted-foreground">{props.model.notice()?.text}</Text>
            </If>
          </View>
        )}
      </Each>
    </View>
  );
}
