import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox } from "nsh/base";
import { modelSettingsCheck, modelSettingsIndicator } from "./ModelSettingsLayout";
import { RpcError, type PanelSdk } from "./sdk";
import {
  capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting,
  type CapabilitySetting,
} from "./capabilitySettings";

export function createCapabilitySettings(sdk: PanelSdk) {
  const items = signal<CapabilitySetting[]>([]);
  const loading = signal(true);
  const loadError = signal("");
  const unsupported = signal(false);
  const writing = signal<string | null>(null);
  const notice = signal<{ id: string; text: string; failed?: boolean } | null>(null);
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
    if (!item.editable || writing() || loading() || loadError()) return;
    writing.set(item.id);
    notice.set(null);
    ++revision;
    try {
      const receipt = await setCapabilitySetting(sdk, item, enabled);
      if (!active) return;
      items.set(items().map((current) => current.id === receipt.item.id ? receipt.item : current));
      notice.set({ id: item.id, text: capabilityReceiptMessage(receipt), failed: receipt.outcome === "apply_failed" });
    } catch (error) {
      if (!active) return;
      const conflict = capabilityRevisionConflict(error);
      notice.set({ id: item.id, failed: true,
        text: conflict ? "This setting changed. Review its current value and try again." : error instanceof Error ? error.message : String(error) });
      reloadPending = true;
      loading.set(true);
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

const runtimeChinese: Record<string, string> = {
  available: "可用", disabled: "已停用", failed: "失败", ready: "就绪", starting: "启动中", stopping: "停止中",
  "restart required": "需要重启",
};
const noticeChinese: Record<string, string> = {
  "Saved.": "已保存。",
  "Already saved.": "已保存，无需更改。",
  "Saved. Restart the Gateway to apply this change.": "已保存。重启网关后生效。",
  "Saved. The Gateway could not apply this change.": "已保存。网关无法应用此更改。",
};

export function CapabilityActivation(props: {
  model: CapabilitySettingsModel;
  kinds: readonly string[];
  title?: string;
  filter?: (item: CapabilitySetting) => boolean;
  chinese?: () => boolean;
}) {
  const selected = () => props.model.items().filter((item) => props.kinds.includes(item.kind) && (props.filter?.(item) ?? true));
  const text = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const label = (item: CapabilitySetting) => item.kind === "memory" ? text(item.label, "记忆与 Nebula") : item.label;
  const state = (item: CapabilitySetting) => {
    const observed = item.configured_enabled !== item.effective_enabled
      ? (item.effective_enabled ? text("Currently enabled", "当前已启用") : text("Currently disabled", "当前已停用"))
      : undefined;
    const runtime = item.runtime_state.replaceAll("_", " ");
    return [item.origin, ...item.aliases, props.chinese?.() ? (runtimeChinese[runtime] ?? runtime) : runtime,
      observed, item.blocked_reason].filter(Boolean).join(" · ");
  };
  return (
    <View class="gap-2">
      <If when={props.title}><Text class="text-lg text-foreground">{props.title}</Text></If>
      <If when={props.model.loading()}><Text class="text-muted-foreground">{text("Loading capability settings…", "正在加载能力设置…")}</Text></If>
      <If when={props.model.unsupported() && props.chinese}>
        <Text class="text-muted-foreground">{text("This Gateway does not expose capability settings.", "此网关未提供能力设置。")}</Text>
      </If>
      <If when={props.model.loadError() && !props.model.unsupported()}>
        <View class="gap-1">
          <Text class="text-muted-foreground">{props.model.loadError()}</Text>
          <Button onPress={() => void props.model.refresh()}><Text>{text("Retry capability settings", "重试加载能力设置")}</Text></Button>
        </View>
      </If>
      <Each of={selected()} key={(item) => item.id}>
        {(item) => (
          <View class="gap-1">
            <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator}
              accessibilityLabel={label(item())} checked={item().configured_enabled}
              disabled={!item().editable || props.model.writing() !== null || props.model.loading() || !!props.model.loadError()}
              onChange={({ checked }) => void props.model.set(item(), checked)}>
              <Text>{label(item())}</Text>
            </Checkbox>
            <Text class="text-muted-foreground">{state(item())}</Text>
            <If when={props.model.notice()?.id === item().id}>
              {() => {
                const notice = props.model.notice()?.text ?? "";
                return <Text class="text-muted-foreground">{props.chinese?.() ? (noticeChinese[notice] ?? notice) : notice}</Text>;
              }}
            </If>
          </View>
        )}
      </Each>
    </View>
  );
}
