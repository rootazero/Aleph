import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox } from "nsh/base";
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

export function createCapabilitySettings(sdk: PanelSdk, canLoad: () => boolean = () => true, observeChanges = true) {
  const items = signal<CapabilitySetting[]>([]);
  const loading = signal(true);
  const loadError = signal("");
  const unsupported = signal(false);
  const writing = signal<string | null>(null);
  const notice = signal<{ id: string; text(chinese?: boolean): string } | null>(null);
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
    if (!active() || !canLoad() || !item.editable || writing() || loadError()) return { kind: "ignored" };
    writing.set(item.id);
    notice.set(null);
    ++revision;
    try {
      const receipt = await setCapabilitySetting(sdk, item, enabled);
      if (!active()) return { kind: "ignored" };
      items.set(items().map((current) => current.id === receipt.item.id ? receipt.item : current));
      notice.set({ id: item.id, text: (chinese) => capabilityReceiptMessage(receipt, chinese) });
      return { kind: "confirmed", receipt };
    } catch (error) {
      if (!active()) return { kind: "ignored" };
      const conflict = capabilityRevisionConflict(error);
      const text = conflict ? "This setting changed. Review its current value and try again."
        : error instanceof Error ? error.message : String(error);
      notice.set({ id: item.id, text: (chinese) => conflict && chinese ? "此设置已变更。请核对当前值后重试。" : text });
      reloadPending = true;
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
  cleanup(() => {
    mounted = false;
    unsubscribe?.();
    unsubscribeStale?.();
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
  onSet?: (item: CapabilitySetting, enabled: boolean) => void | Promise<unknown>;
}) {
  const selected = () => props.model.items().filter((item) => props.kinds.includes(item.kind) && (props.filter?.(item) ?? true));
  const state = (item: CapabilitySetting) => {
    const observed = item.configured_enabled !== item.effective_enabled
      ? (item.effective_enabled ? "Currently enabled" : "Currently disabled")
      : undefined;
    return [item.origin, ...item.aliases, item.runtime_state.replaceAll("_", " "), observed, item.blocked_reason].filter(Boolean).join(" · ");
  };
  return (
    <View class="gap-2">
      <If when={props.title}><Text class="text-lg text-foreground">{props.title}</Text></If>
      <If when={props.model.loading()}><Text class="text-muted-foreground">Loading capability settings…</Text></If>
      <If when={props.model.loadError() && !props.model.unsupported()}>
        <View class="gap-1">
          <Text class="text-muted-foreground">{props.model.loadError()}</Text>
          <Button onPress={() => void props.model.refresh()}><Text>Retry capability settings</Text></Button>
        </View>
      </If>
      <Each of={selected()} key={(item) => item.id}>
        {(item) => (
          <View class="gap-1">
            <Checkbox checked={item().configured_enabled} disabled={!item().editable || props.model.writing() !== null || !!props.model.loadError()} onChange={({ checked }) => { if (props.onSet) void props.onSet(item(), checked); else void props.model.set(item(), checked); }}>
              <Text>{item().label}</Text>
            </Checkbox>
            <Text class="text-muted-foreground">{state(item())}</Text>
            <If when={props.model.notice()?.id === item().id}>
              <Text class="text-muted-foreground">{props.model.notice()?.text()}</Text>
            </If>
          </View>
        )}
      </Each>
    </View>
  );
}
