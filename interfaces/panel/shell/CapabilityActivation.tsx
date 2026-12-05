import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";
import {
  capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting,
  type CapabilitySetting,
} from "./capabilitySettings";

export function createCapabilitySettings(sdk: PanelSdk, canLoad: () => boolean = () => true, observeChanges = true) {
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
    if (!canLoad()) return;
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
  const setWithReceipt = async (item: CapabilitySetting, enabled: boolean) => {
    if (!item.editable) throw new Error("This capability setting is not editable.");
    if (writing()) throw new Error("Another capability setting is being saved.");
    if (loadError()) throw new Error(loadError());
    writing.set(item.id);
    notice.set(null);
    ++revision;
    try {
      const receipt = await setCapabilitySetting(sdk, item, enabled);
      if (!active) throw new Error("Capability settings are no longer active.");
      items.set(items().map((current) => current.id === receipt.item.id ? receipt.item : current));
      notice.set({ id: item.id, text: capabilityReceiptMessage(receipt) });
      return receipt;
    } catch (error) {
      if (active) {
        const conflict = capabilityRevisionConflict(error);
        notice.set({ id: item.id, text: conflict ? "This setting changed. Review its current value and try again." : error instanceof Error ? error.message : String(error) });
        // Only a list response can establish legacy-protocol support. A failed
        // write always reloads the authoritative modern row when available.
        reloadPending = true;
      }
      throw error;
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
  const set = async (item: CapabilitySetting, enabled: boolean) => {
    try {
      await setWithReceipt(item, enabled);
    } catch {
      // The notice and authoritative readback are owned by setWithReceipt.
    }
  };
  const unsubscribe = observeChanges ? sdk.on("config.changed", () => { if (canLoad()) void refresh(); }) : undefined;
  const unsubscribeStale = observeChanges ? sdk.on("connection.stale", () => { if (canLoad()) void refresh(); }) : undefined;
  cleanup(() => {
    active = false;
    unsubscribe?.();
    unsubscribeStale?.();
  });
  if (canLoad()) void refresh();
  return { items, loading, loadError, unsupported, writing, notice, refresh, set, setWithReceipt };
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
              <Text class="text-muted-foreground">{props.model.notice()?.text}</Text>
            </If>
          </View>
        )}
      </Each>
    </View>
  );
}
