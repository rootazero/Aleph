import { cleanup, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { SettingsButton } from "./SettingsControls";
import { RpcError, type PanelSdk } from "./sdk";
import {
  capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting,
  type CapabilitySetting,
} from "./capabilitySettings";

export function createCapabilitySettings(sdk: PanelSdk, chinese: () => boolean = () => false) {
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
      const message = conflict
        ? (chinese() ? "此设置已变更。请查看当前值后重试。" : "This setting changed. Review its current value and try again.")
        : error instanceof Error ? error.message : String(error);
      notice.set({ id: item.id, text: message });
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
  cleanup(() => {
    active = false;
    unsubscribe();
    unsubscribeStale();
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
  connecting: "正在连接", disconnected: "未连接", cold: "未连接", starting: "正在启动",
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
      <Checkbox accessibilityLabel={props.label ?? props.item.label} checked={props.item.configured_enabled}
        disabled={props.disabled || !props.item.editable || props.model.writing() !== null || !!props.model.loadError()}
        onChange={({ checked }) => void props.model.set(props.item, checked).then((applied) => {
          if (applied) props.onApplied?.();
        })}>
        <Text>{props.label ?? props.item.label}</Text>
      </Checkbox>
      <Text class="text-muted-foreground">{state()}</Text>
      <If when={props.model.notice()?.id === props.item.id}>
        <Text class="text-muted-foreground">{props.model.notice()?.text}</Text>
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
      <Each of={selected()} key={(item) => item.id}>
        {(item) => <CapabilityToggle model={props.model} item={item()} chinese={props.chinese?.()}
          disabled={props.disabled?.()} onApplied={props.onApplied} />}
      </Each>
    </View>
  );
}
