import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";
import { MemoryDiagnostics } from "./MemoryDiagnostics";

type MemorySettings = {
  enabled: boolean;
  compression: { turn_threshold: number; background_interval_seconds: number };
  memory_decay: { half_life_days: number; min_strength: number; protected_types?: string[] };
} & Record<string, unknown>;
type MemorySummary = { enabled?: boolean };

function wholeNumber(value: string, label: string) {
  const parsed = Number(value);
  if (!value.trim() || !Number.isInteger(parsed) || parsed < 0 || parsed > 0xffffffff) {
    throw new Error(`Enter a whole number between 0 and 4294967295 for ${label}.`);
  }
  return parsed;
}

type MemoryValue = string | number | boolean | string[];
const ADVANCED_GROUPS = [
  { title: "Memory decay", section: "memory_decay", fields: [["protected_types", "Protected memory categories"]] },
  { title: "Dreaming", section: "dreaming", fields: [
    ["enabled", "Enable Dreaming"], ["window_start_local", "Dreaming start (HH:MM)"],
    ["window_end_local", "Dreaming end (HH:MM)"], ["max_duration_seconds", "Maximum Dreaming duration (seconds)"],
  ] },
  { title: "Retrieval ranking", section: "", fields: [["rrf_k", "RRF constant"], ["bm25_bonus_weight", "BM25 bonus weight"]] },
  { title: "Retrieval scoring", section: "retrieval_scoring", fields: [
    ["recency_enabled", "Score recent memories"], ["recency_half_life_days", "Recency half-life (days)"],
    ["recency_weight", "Recency weight"], ["reinforcement_enabled", "Score frequently recalled memories"],
    ["reinforcement_weight", "Reinforcement weight"], ["mmr_enabled", "Diversify near-duplicate results"],
    ["mmr_lambda", "Relevance versus diversity"],
  ] },
] as const;

function settingsSection(config: MemorySettings, section: string): Record<string, unknown> {
  if (!section) return config;
  const value = config[section];
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function editable(value: unknown): value is MemoryValue {
  return typeof value === "boolean" || typeof value === "string" || typeof value === "number" ||
    (Array.isArray(value) && value.every((entry) => typeof entry === "string"));
}

function parseAdvanced(value: MemoryValue, edit: string | boolean, key: string, label: string): MemoryValue {
  if (typeof edit === "boolean") return edit;
  if (Array.isArray(value)) return [...new Set(edit.split(",").map((part) => part.trim()).filter(Boolean))];
  if (typeof value === "string") {
    if (!/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(edit)) throw new Error(`Use HH:MM for ${label}.`);
    return edit;
  }
  if (key === "rrf_k" || key === "max_duration_seconds") return wholeNumber(edit, label);
  const number = Number(edit);
  if (!edit.trim() || !Number.isFinite(number) || Math.abs(number) > 3.4028234663852886e38) {
    throw new Error(`Enter a finite number for ${label}.`);
  }
  return number;
}

function formatSetting(value: unknown) {
  return Array.isArray(value) ? value.join(", ") : String(value);
}

function sameSetting(saved: unknown, requested: MemoryValue, key: string) {
  return typeof saved === "number" && typeof requested === "number" &&
    key !== "rrf_k" && key !== "max_duration_seconds"
    ? Math.fround(saved) === Math.fround(requested)
    : JSON.stringify(saved) === JSON.stringify(requested);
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
  const edits = signal<Partial<Record<string, string | boolean>>>({});
  const editField = (section: string, key: string, value: string | boolean) =>
    edits.set({ ...edits(), [`${section}.${key}`]: value });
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
        typeof summary?.enabled !== "boolean") {
      throw new Error("The Gateway returned unreadable memory settings.");
    }
    config.set(settings);
    effective.set(summary.enabled);
    turnThreshold.set(String(settings.compression.turn_threshold));
    compressionInterval.set(String(settings.compression.background_interval_seconds));
    decayHalfLife.set(String(settings.memory_decay.half_life_days));
    decayMinimum.set(String(settings.memory_decay.min_strength));
    edits.set({});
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
    if (configured !== enabled) throw new Error("The Gateway reports a different memory setting.");
    feedback.set(isEffective === configured
      ? `Memory configuration saved. Memory is ${configured ? "enabled" : "disabled"} in the effective configuration.`
      : "Memory configuration saved. Its capability group keeps memory disabled.");
  }

  async function saveSettings() {
    const previous = config();
    if (!previous) return;
    const halfLife = Number(decayHalfLife());
    const minimum = Number(decayMinimum());
    if (!Number.isFinite(halfLife) || halfLife <= 0 || !decayMinimum().trim() || minimum < 0 || minimum > 1 || !Number.isFinite(minimum)) {
      throw new Error("Enter a positive half-life and a minimum strength between 0 and 1.");
    }
    const compression = {
      turn_threshold: wholeNumber(turnThreshold(), "compression turn threshold"),
      background_interval_seconds: wholeNumber(compressionInterval(), "compression interval"),
    };
    const memoryDecay: Record<string, MemoryValue> = { half_life_days: halfLife, min_strength: minimum };
    const patch: Record<string, unknown> = { compression, memory_decay: memoryDecay };
    const changed: { section: string; key: string; value: MemoryValue }[] = [];
    for (const group of ADVANCED_GROUPS) {
      for (const [key, label] of group.fields) {
        const edit = edits()[`${group.section}.${key}`];
        const initial = settingsSection(previous, group.section)[key];
        if (edit === undefined || !editable(initial)) continue;
        const value = parseAdvanced(initial, edit, key, label);
        if (!group.section) patch[key] = value;
        else {
          const fields = (patch[group.section] ??= {}) as Record<string, MemoryValue>;
          fields[key] = value;
        }
        changed.push({ section: group.section, key, value });
      }
    }
    const receipt = await sdk.invoke("memory_config.update", patch) as { success?: boolean } | null;
    if (!active()) return;
    if (receipt?.success !== true) throw new Error("The Gateway did not confirm the memory settings.");
    await load();
    if (!active()) return;
    const saved = config();
    if (saved?.compression.turn_threshold !== compression.turn_threshold ||
        saved.compression.background_interval_seconds !== compression.background_interval_seconds ||
        Math.fround(saved.memory_decay.half_life_days) !== Math.fround(halfLife) ||
        Math.fround(saved.memory_decay.min_strength) !== Math.fround(minimum) ||
        changed.some(({ section, key, value }) => !sameSetting(settingsSection(saved, section)[key], value, key))) {
      throw new Error("The Gateway reports different memory settings.");
    }
    feedback.set("Memory settings saved.");
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Gateway memory</Text>
      <If when={config()} else={
        <Button disabled={busy()} onPress={() => void run(load)}><Text>Open Gateway memory settings</Text></Button>
      }>
        {(settings) => <View class="gap-2">
          <Text>{`Memory is configured ${settings().enabled ? "on" : "off"}.`}</Text>
          <Text>{`Effective memory configuration is ${effective() ? "on" : "off"}.`}</Text>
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
          <Each of={ADVANCED_GROUPS} key={(group) => group.title}>
            {(group) => {
              const available = () => group().fields.filter(([key]) => editable(settingsSection(settings(), group().section)[key]));
              return <If when={available().length > 0}>
                <View class="gap-2">
                  <If when={group().section !== "memory_decay"}><Text class="text-lg text-foreground">{group().title}</Text></If>
                  <Each of={available()} key={(field) => field[0]}>
                    {(field) => {
                      const section = () => group().section;
                      const initial = () => settingsSection(settings(), section())[field()[0]];
                      const value = () => edits()[`${section()}.${field()[0]}`] ?? initial();
                      return <View class="gap-1">
                        <If when={typeof initial() === "boolean"} else={
                          <View class="gap-1">
                            <Text>{field()[1]}</Text>
                            <Input accessibilityLabel={field()[1]} value={formatSetting(value())}
                              disabled={busy()} onChange={({ value: next }) => editField(section(), field()[0], next)} />
                          </View>
                        }>
                          <Button accessibilityLabel={field()[1]} disabled={busy()}
                            onPress={() => editField(section(), field()[0], value() !== true)}>
                            <Text>{`${field()[1]} · ${value() === true ? "On" : "Off"}`}</Text>
                          </Button>
                        </If>
                      </View>;
                    }}
                  </Each>
                </View>
              </If>;
            }}
          </Each>
          <Button disabled={busy()} onPress={() => void run(saveSettings)}><Text>Save memory settings</Text></Button>
        </View>}
      </If>
      <If when={feedback()}><Text accessibilityLiveRegion="polite">{feedback()}</Text></If>
      <MemoryDiagnostics sdk={sdk} />
    </View>
  );
}
