import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type MemorySettings = {
  enabled: boolean;
  compression: { turn_threshold: number; background_interval_seconds: number };
  memory_decay: { half_life_days: number; min_strength: number; protected_types: string[] };
};
type MemorySummary = { enabled?: boolean };

function positiveInteger(value: string, label: string) {
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 1) throw new Error(`${label} must be a positive whole number.`);
  return parsed;
}

function boundedNumber(value: string, label: string, min: number, max: number) {
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < min || parsed > max) {
    throw new Error(`${label} must be between ${min} and ${max}.`);
  }
  return parsed;
}

export function GatewayMemory(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const config = signal<MemorySettings | null>(null);
  const effective = signal<boolean | null>(null);
  const busy = signal(false);
  const feedback = signal<string | null>(null);
  const turnThreshold = signal("");
  const compressionInterval = signal("");
  const decayHalfLife = signal("");
  const decayMinimum = signal("");
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function load() {
    const [settings, summary] = await Promise.all([
      sdk.invoke("memory_config.get"),
      sdk.invoke("memory_config.summary"),
    ]) as [MemorySettings, MemorySummary];
    if (!active()) return;
    if (typeof settings?.enabled !== "boolean" ||
        !Number.isFinite(settings.compression?.turn_threshold) ||
        !Number.isFinite(settings.compression?.background_interval_seconds) ||
        !Number.isFinite(settings.memory_decay?.half_life_days) ||
        !Number.isFinite(settings.memory_decay?.min_strength) ||
        !Array.isArray(settings.memory_decay?.protected_types) ||
        typeof summary?.enabled !== "boolean") {
      throw new Error("The Gateway returned unreadable memory settings.");
    }
    config.set(settings);
    effective.set(summary.enabled);
    turnThreshold.set(String(settings.compression.turn_threshold));
    compressionInterval.set(String(settings.compression.background_interval_seconds));
    decayHalfLife.set(String(settings.memory_decay.half_life_days));
    decayMinimum.set(String(settings.memory_decay.min_strength));
  }

  async function run(operation: () => Promise<void>) {
    if (busy() || !active()) return;
    busy.set(true);
    feedback.set(null);
    try {
      await operation();
    } catch (error) {
      if (!active()) return;
      feedback.set(error instanceof RpcError && error.code === -32000
        ? "Memory settings require administrator permission."
        : error instanceof Error ? error.message : String(error));
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function updateEnabled(enabled: boolean) {
    const receipt = await sdk.invoke("memory_config.update", { enabled }) as { success?: boolean } | null;
    if (!active()) return;
    if (receipt?.success !== true) throw new Error("The Gateway did not confirm the memory configuration.");
    await load();
    if (!active()) return;
    const configured = config()?.enabled;
    const isEffective = effective();
    feedback.set(configured === isEffective
      ? `Memory is configured ${configured ? "on" : "off"}; effective ${isEffective ? "on" : "off"}.`
      : `Memory configuration saved. Configured ${configured ? "on" : "off"}; effective ${isEffective ? "on" : "off"}. Restart the Gateway to apply it.`);
  }

  async function saveSettings() {
    const current = config();
    if (!current) return;
    const receipt = await sdk.invoke("memory_config.update", {
      compression: {
        ...current.compression,
        turn_threshold: positiveInteger(turnThreshold(), "Compression turn threshold"),
        background_interval_seconds: positiveInteger(compressionInterval(), "Compression interval"),
      },
      memory_decay: {
        ...current.memory_decay,
        half_life_days: boundedNumber(decayHalfLife(), "Memory decay half-life", 0.1, 36500),
        min_strength: boundedNumber(decayMinimum(), "Memory decay minimum strength", 0, 1),
      },
    }) as { success?: boolean } | null;
    if (!active()) return;
    if (receipt?.success !== true) throw new Error("The Gateway did not confirm the memory settings.");
    await load();
    if (active()) feedback.set("Memory settings saved and read back from the Gateway.");
  }

  void run(load);
  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Gateway memory</Text>
      <If when={config()} else={
        <Button disabled={busy()} onPress={() => void run(load)}><Text>Open Gateway memory settings</Text></Button>
      }>
        {(settings) => <View class="gap-2">
          <Text>{`Memory is configured ${settings().enabled ? "on" : "off"}.`}</Text>
          <Text>{effective() === null ? "Effective memory state unavailable." : `Memory is effective ${effective() ? "on" : "off"}.`}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={busy()} onPress={() => void run(() => updateEnabled(!settings().enabled))}>
              <Text>{settings().enabled ? "Turn memory off" : "Turn memory on"}</Text>
            </Button>
            <Button disabled={busy()} onPress={() => void run(load)}><Text>Refresh memory configuration</Text></Button>
          </View>
          <Text class="text-lg text-foreground">Compression</Text>
          <Input accessibilityLabel="Compression turn threshold" value={turnThreshold()} disabled={busy()}
            onChange={({ value }) => turnThreshold.set(value)} />
          <Input accessibilityLabel="Compression interval in seconds" value={compressionInterval()} disabled={busy()}
            onChange={({ value }) => compressionInterval.set(value)} />
          <Text class="text-lg text-foreground">Memory decay</Text>
          <Input accessibilityLabel="Memory decay half-life (days)" value={decayHalfLife()} disabled={busy()}
            onChange={({ value }) => decayHalfLife.set(value)} />
          <Input accessibilityLabel="Memory decay minimum strength" value={decayMinimum()} disabled={busy()}
            onChange={({ value }) => decayMinimum.set(value)} />
          <Button disabled={busy()} onPress={() => void run(saveSettings)}><Text>Save memory settings</Text></Button>
        </View>}
      </If>
      <If when={feedback()}><Text accessibilityLiveRegion="polite">{feedback()}</Text></If>
    </View>
  );
}
