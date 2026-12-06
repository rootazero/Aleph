import { cleanup, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { modelSettingsCheck, modelSettingsIndicator } from "./ModelSettingsLayout";
import { SettingsButton } from "./SettingsControls";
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
  const notice = signal<{ id: string; text(chinese?: boolean): string; failed: boolean } | null>(null);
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
      notice.set({ id: item.id, text: (chinese) => capabilityReceiptMessage(receipt, chinese), failed: receipt.outcome === "apply_failed" });
      return { kind: "confirmed", receipt };
    } catch (error) {
      if (!active()) return { kind: "ignored" };
      const conflict = capabilityRevisionConflict(error);
      const text = conflict ? "This setting changed. Review its current value and try again."
        : error instanceof Error ? error.message : String(error);
      notice.set({ id: item.id, failed: true,
        text: (chinese) => conflict && chinese ? "此设置已变更。请核对当前值后重试。" : text });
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
  const unsubscribeGroup = observeGroups ? sdk.on("capability.group.changed", () => void refresh()) : undefined;
  cleanup(() => {
    mounted = false;
    unsubscribe?.();
    unsubscribeStale?.();
    unsubscribeGroup?.();
  });
  void refresh();
  return { items, loading, loadError, unsupported, writing, notice, refresh, set };
}

export type CapabilitySettingsModel = ReturnType<typeof createCapabilitySettings>;

export function CapabilityStatus(props: { model: CapabilitySettingsModel; chinese?: boolean }) {
  return (
    <>
      <If when={props.model.loading()}>
        <Text class="text-muted-foreground">{props.chinese ? "正在加载能力设置…" : "Loading capability settings…"}</Text>
      </If>
      <If when={props.model.loadError() && !props.model.unsupported()}>
        <View class="gap-1">
          <Text class="text-destructive">{props.model.loadError()}</Text>
          <SettingsButton onPress={() => void props.model.refresh()} label={props.chinese ? "重试能力设置" : "Retry capability settings"} />
        </View>
      </If>
    </>
  );
}

const chineseRuntime: Record<string, string> = {
  available: "可用", disabled: "已停用", failed: "失败", ready: "已就绪", pending: "待处理",
  connecting: "正在连接", disconnected: "未连接", cold: "未连接", starting: "正在启动", stopping: "正在停止",
  retryable_error: "可重试", connected: "已连接", unavailable: "不可用", restart_required: "需要重启",
};

export function CapabilityToggle(props: {
  model: CapabilitySettingsModel;
  item: CapabilitySetting;
  label?: string;
  chinese?: boolean;
  disabled?: boolean;
  onApplied?: () => void;
}) {
  const label = () => props.label ?? (props.chinese && props.item.kind === "memory" ? "记忆与 Nebula" : props.item.label);
  const state = () => {
    const item = props.item;
    const observed = item.configured_enabled === item.effective_enabled ? undefined
      : item.effective_enabled ? (props.chinese ? "当前已启用" : "Currently enabled")
      : (props.chinese ? "当前已停用" : "Currently disabled");
    const runtime = (props.chinese ? chineseRuntime[item.runtime_state] : undefined) ?? item.runtime_state.replaceAll("_", " ");
    return [item.origin, ...item.aliases, runtime, observed, item.blocked_reason].filter(Boolean).join(" · ");
  };
  return (
    <View class="gap-1">
      <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator}
        accessibilityLabel={label()} checked={props.item.configured_enabled}
        disabled={props.disabled || !props.item.editable || props.model.loading() || props.model.writing() !== null || !!props.model.loadError()}
        onChange={({ checked }) => void props.model.set(props.item, checked).then((result) => {
          if (result.kind === "confirmed") props.onApplied?.();
        })}>
        <Text>{label()}</Text>
      </Checkbox>
      <Text class="text-muted-foreground">{state()}</Text>
      <If when={props.model.notice()?.id === props.item.id}>
        <Text class="text-muted-foreground" accessibilityLiveRegion="polite">{props.model.notice()?.text(props.chinese)}</Text>
      </If>
    </View>
  );
}

export function CapabilityActivation(props: {
  model: CapabilitySettingsModel;
  kinds: readonly string[];
  title?: string;
  filter?: (item: CapabilitySetting) => boolean;
  chinese?: () => boolean;
  disabled?: () => boolean;
  onApplied?: () => void;
}) {
  const selected = () => props.model.items().filter((item) => props.kinds.includes(item.kind) && (props.filter?.(item) ?? true));
  return (
    <View class="gap-2">
      <If when={props.title}><Text class="text-lg text-foreground">{props.title}</Text></If>
      <CapabilityStatus model={props.model} chinese={props.chinese?.()} />
      <If when={props.model.unsupported() && props.kinds.includes("memory")}>
        <Text class="text-muted-foreground">
          {props.chinese?.() ? "此网关未提供能力设置。" : "This Gateway does not expose capability settings."}
        </Text>
      </If>
      <Each of={selected()} key={(item) => item.id}>
        {(item) => <CapabilityToggle model={props.model} item={item()} chinese={props.chinese?.()}
          disabled={props.disabled?.()} onApplied={props.onApplied} />}
      </Each>
    </View>
  );
}
