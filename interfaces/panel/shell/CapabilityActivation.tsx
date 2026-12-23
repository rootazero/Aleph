import { resolveMessage, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelHeading, PanelStatus } from "../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";
import {
  capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting,
  type CapabilitySetting, type CapabilitySettingReceipt,
} from "./capabilitySettings";

export type CapabilityWriteResult =
  | { kind: "ignored" }
  | { kind: "unknown"; error: string }
  | { kind: "rejected"; error: string; conflict: boolean }
  | { kind: "confirmed"; receipt: CapabilitySettingReceipt };

export function createCapabilitySettings(
  sdk: PanelSdk, canLoad: () => boolean = () => true, observeChanges = true, observeGroups = false,
) {
  const items = signal<CapabilitySetting[]>([]);
  const loading = signal(true);
  const loadError = signal("");
  const unsupported = signal(false);
  const writing = signal<string | null>(null);
  const notice = signal<{ id: string; text(t: Translator): string; failed: boolean } | null>(null);
  let mounted = true;
  const active = () => mounted && sdk.active();
  let revision = 0;
  let reloadPending = false;
  const refresh = async () => {
    if (!active() || !canLoad()) return false;
    if (writing()) {
      reloadPending = true;
      return false;
    }
    const request = ++revision;
    if (loadError()) loading.set(true);
    try {
      const result = await capabilitySettings(sdk);
      if (!active() || request !== revision) return false;
      items.set(result);
      loadError.set("");
      unsupported.set(false);
      return true;
    } catch (error) {
      if (active() && request === revision) {
        unsupported.set(error instanceof RpcError && error.code === -32601);
        loadError.set(error instanceof Error ? error.message : String(error));
      }
      return false;
    } finally {
      if (active() && request === revision) loading.set(false);
    }
  };
  const set = async (item: CapabilitySetting, enabled: boolean): Promise<CapabilityWriteResult> => {
    if (!active() || !canLoad() || !item.editable || loading() || writing() || loadError()) return { kind: "ignored" };
    writing.set(item.id);
    notice.set(null);
    ++revision;
    try {
      const receipt = await setCapabilitySetting(sdk, item, enabled);
      if (!active()) return { kind: "ignored" };
      items.set(items().map((current) => current.id === receipt.item.id ? receipt.item : current));
      notice.set({ id: item.id, text: t => resolveMessage(t, capabilityReceiptMessage(receipt)), failed: receipt.outcome === "apply_failed" });
      return { kind: "confirmed", receipt };
    } catch (error) {
      if (!active()) return { kind: "ignored" };
      const conflict = capabilityRevisionConflict(error);
      const text = conflict ? "This setting changed. Review its current value and try again."
        : error instanceof Error ? error.message : String(error);
      notice.set({ id: item.id, failed: true,
        text: t => conflict ? t("capabilities.panel.this_setting_changed_review_its_current_value_and") : text });
      reloadPending = true;
      loading.set(true);
      return !(error instanceof RpcError) || error.code === HOST_UNAVAILABLE
        ? { kind: "unknown", error: text } : { kind: "rejected", error: text, conflict };
    } finally {
      if (active()) {
        writing.set(null);
        if (reloadPending) {
          reloadPending = false;
          await refresh();
        }
      }
    }
  };
  const unsubscribe = observeChanges ? sdk.on("config.changed", () => void refresh()) : undefined;
  const unsubscribeStale = observeChanges ? sdk.on("connection.stale", () => void refresh()) : undefined;
  const unsubscribeNetwork = observeChanges ? sdk.on("gateway.network.changed", () => void refresh()) : undefined;
  const unsubscribeGroup = observeGroups ? sdk.on("capability.group.changed", () => void refresh()) : undefined;
  cleanup(() => {
    mounted = false;
    unsubscribe?.();
    unsubscribeStale?.();
    unsubscribeNetwork?.();
    unsubscribeGroup?.();
  });
  void refresh();
  return { items, loading, loadError, unsupported, writing, notice, refresh, set };
}

export type CapabilitySettingsModel = ReturnType<typeof createCapabilitySettings>;

export function CapabilityStatus(props: { model: CapabilitySettingsModel; t: Translator }) {
  return (
    <>
      <If when={props.model.loading()}>
        <PanelStatus message={props.t("capabilities.panel.loading_capability_settings")} />
      </If>
      <If when={props.model.loadError() && !props.model.unsupported()}>
        <View class="items-start gap-1">
          <PanelStatus error message={props.model.loadError()} />
          <PanelAction onPress={() => void props.model.refresh()} label={props.t("capabilities.panel.retry_capability_settings")} />
        </View>
      </If>
    </>
  );
}

const runtimeLabels: Record<string, (t: Translator) => string> = {
  available: t => t("capabilities.panel.runtime_available"), disabled: t => t("capabilities.panel.runtime_disabled"), failed: t => t("capabilities.panel.runtime_failed"), ready: t => t("capabilities.panel.runtime_ready"), pending: t => t("capabilities.panel.runtime_pending"),
  connecting: t => t("capabilities.panel.runtime_connecting"), disconnected: t => t("capabilities.panel.runtime_disconnected"), cold: t => t("capabilities.panel.runtime_cold"), starting: t => t("capabilities.panel.runtime_starting"), stopping: t => t("capabilities.panel.runtime_stopping"),
  retryable_error: t => t("capabilities.panel.runtime_retryable_error"), connected: t => t("capabilities.panel.runtime_connected"), unavailable: t => t("capabilities.panel.runtime_unavailable"), restart_required: t => t("capabilities.panel.runtime_restart_required"),
};

export function CapabilityToggle(props: {
  model: CapabilitySettingsModel;
  item: CapabilitySetting;
  label?: string;
  t: Translator;
  disabled?: boolean;
  onApplied?: () => void;
}) {
  const label = () => {
    if (props.label) return props.label;
    if (props.item.kind === "memory") return props.t("capabilities.panel.memory_and_nebula");
    if (props.item.id === "gateway:network") return props.t("capabilities.panel.gateway_network_access");
    return props.item.label;
  };
  const state = () => {
    const item = props.item;
    const observed = item.id !== "gateway:network" || item.configured_enabled === item.effective_enabled ? undefined
      : item.effective_enabled ? (props.t("capabilities.panel.currently_enabled"))
      : (props.t("capabilities.panel.currently_disabled"));
    const runtime = Object.hasOwn(runtimeLabels, item.runtime_state) ? runtimeLabels[item.runtime_state](props.t) : item.runtime_state.replaceAll("_", " ");
    return [item.origin, ...item.aliases, runtime, observed, item.blocked_reason].filter(Boolean).join(" · ");
  };
  const apply = (enabled: boolean) => props.model.set(props.item, enabled).then((result) => {
    if (result.kind === "confirmed") props.onApplied?.();
  });
  const disabled = () => props.disabled || !props.item.editable || props.model.loading()
    || props.model.writing() !== null || !!props.model.loadError();
  return (
    <View class="gap-1">
      <PanelCheck label={label()} checked={props.item.configured_enabled}
        disabled={disabled()} change={apply} />
      <Text class="text-xs text-muted-foreground">{state()}</Text>
      <If when={props.item.id === "gateway:network" && props.item.runtime_state === "retryable_error"}>
        <PanelAction label={props.t("capabilities.panel.retry_network_access")}
          disabled={disabled()} onPress={() => void apply(true)} />
      </If>
      <If when={props.model.notice()?.id === props.item.id}>
        <PanelStatus error={props.model.notice()?.failed} message={props.model.notice()?.text(props.t) ?? ""} />
      </If>
    </View>
  );
}

export function CapabilityActivation(props: {
  model: CapabilitySettingsModel;
  kinds: readonly string[];
  title?: string;
  filter?: (item: CapabilitySetting) => boolean;
  t: Translator;
  disabled?: () => boolean;
  onApplied?: () => void;
}) {
  const selected = () => props.model.items().filter((item) => props.kinds.includes(item.kind) && (props.filter?.(item) ?? true));
  return (
    <View class="gap-2">
      <If when={props.title}><PanelHeading level={2}>{props.title ?? ""}</PanelHeading></If>
      <CapabilityStatus model={props.model} t={props.t} />
      <If when={props.model.unsupported() && props.kinds.includes("memory")}>
        <PanelStatus message={props.t("capabilities.panel.this_gateway_does_not_expose_capability_settings")} />
      </If>
      <Each of={selected()} key={(item) => item.id}>
        {(item) => <CapabilityToggle model={props.model} item={item()} t={props.t}
          disabled={props.disabled?.()} onApplied={props.onApplied} />}
      </Each>
    </View>
  );
}
