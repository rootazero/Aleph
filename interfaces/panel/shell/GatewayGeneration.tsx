import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type Preset = { id: string; display_name: string; provider_type: string; base_url?: string; default_model: string; modalities: string[] };
type ProviderConfig = {
  provider_type: string;
  models: string[];
  enabled: boolean;
  base_url?: string;
  edit_url?: string;
  voices_url?: string;
  timeout_seconds?: number;
  capabilities?: string[];
  verified?: boolean;
  defaults?: { voice?: string; speed?: number; language?: string; [key: string]: unknown };
};
type Provider = { name: string; config: ProviderConfig; generation_type?: string; is_default_for?: string[]; has_api_key: boolean };
type Settings = { output_dir: string | null; auto_paste_threshold_mb: number; background_task_threshold_seconds: number };
type Draft = {
  existing: Provider | null;
  name: string;
  modality: string;
  offeredModalities: string[];
  providerType: string;
  endpoint: string;
  editEndpoint: string;
  voicesEndpoint: string;
  models: string;
  timeout: string;
  voice: string;
  speed: string;
  language: string;
  enabled: boolean;
  secret: string;
};
type Voice = { id: string; name: string };
const modalities = ["image", "video", "music", "speech", "transcription"];

function positiveNumber(raw: string, integer = true) {
  const value = Number(raw);
  if (!Number.isFinite(value) || value <= 0 || (integer && !Number.isSafeInteger(value))) {
    throw new Error(integer ? "Enter a positive whole number." : "Enter a positive number.");
  }
  return value;
}

export function GatewayGeneration(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const providers = signal<Provider[] | null>(null);
  const presets = signal<Preset[]>([]);
  const draft = signal<Draft | null>(null);
  const voices = signal<Voice[]>([]);
  const busy = signal(false);
  const uncertain = signal(false);
  const confirming = signal(false);
  const status = signal<string | null>(null);
  const settings = signal<Settings | null>(null);
  const output = signal("");
  const paste = signal("");
  const background = signal("");
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function run(operation: () => Promise<void>) {
    if (busy() || disposed) return;
    status.set(null);
    busy.set(true);
    try {
      await operation();
    } catch (error) {
      if (!disposed) status.set(error instanceof Error ? error.message : String(error));
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  async function refresh() {
    const [rows, catalogue, config] = await Promise.all([
      props.sdk.invoke("generation_providers.list"),
      props.sdk.invoke("generation_providers.list_presets"),
      props.sdk.invoke("generation_config.get"),
    ]) as [Provider[], Preset[], Settings];
    if (!Array.isArray(rows) || !Array.isArray(catalogue) || typeof config?.auto_paste_threshold_mb !== "number") {
      throw new Error("Gateway returned unreadable generation settings.");
    }
    if (disposed) return;
    providers.set(rows);
    presets.set(catalogue);
    settings.set(config);
    output.set(config.output_dir ?? "");
    paste.set(String(config.auto_paste_threshold_mb));
    background.set(String(config.background_task_threshold_seconds));
    uncertain.set(false);
  }

  function edit(row: Provider | null, preset?: Preset) {
    const config = row?.config;
    voices.set([]);
    confirming.set(false);
    draft.set({
      existing: row,
      name: row?.name ?? preset?.id ?? "",
      modality: row?.generation_type ?? config?.capabilities?.[0] ?? preset?.modalities[0] ?? "image",
      offeredModalities: preset?.modalities ?? modalities,
      providerType: config?.provider_type ?? preset?.provider_type ?? "",
      endpoint: config?.base_url ?? preset?.base_url ?? "",
      editEndpoint: config?.edit_url ?? "",
      voicesEndpoint: config?.voices_url ?? "",
      models: config?.models.join(", ") ?? preset?.default_model ?? "",
      timeout: config?.timeout_seconds == null ? "" : String(config.timeout_seconds),
      voice: config?.defaults?.voice ?? "",
      speed: config?.defaults?.speed == null ? "" : String(config.defaults.speed),
      language: config?.defaults?.language ?? "",
      enabled: config?.enabled ?? true,
      secret: "",
    });
  }

  const disabled = () => busy() || uncertain();
  function patch(fields: Partial<Draft>) {
    const current = draft();
    if (current && !disabled()) draft.set({ ...current, ...fields });
  }
  function open(name: string) {
    void run(async () => {
      const row = await props.sdk.invoke("generation_providers.get", { name }) as Provider;
      if (row?.name !== name) throw new Error("Gateway returned an unreadable generation provider.");
      if (!disposed) edit(row);
    });
  }
  async function change(method: string, params: Record<string, unknown>, done: string, close = false) {
    if (uncertain()) return;
    uncertain.set(true);
    await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    await refresh();
    if (disposed) return;
    if (close) draft.set(null);
    confirming.set(false);
    status.set(done);
  }
  function saveProvider() {
    void run(async () => {
      const current = draft();
      if (!current) return;
      const name = current.name.trim();
      const providerType = current.providerType.trim();
      if (!name || !providerType) throw new Error("Enter a provider name and type.");
      const previous = current.existing?.config;
      const speech = current.modality === "speech" || current.modality === "transcription";
      const config = {
        ...previous,
        provider_type: providerType,
        base_url: current.endpoint.trim() || null,
        edit_url: current.editEndpoint.trim() || null,
        voices_url: current.voicesEndpoint.trim() || null,
        models: current.models.split(",").map((model) => model.trim()).filter(Boolean),
        enabled: current.enabled,
        capabilities: [current.modality],
        timeout_seconds: current.timeout.trim() ? positiveNumber(current.timeout) : null,
        defaults: !speech ? previous?.defaults ?? {} : {
          ...previous?.defaults,
          voice: current.voice.trim() || null,
          speed: current.speed.trim() ? positiveNumber(current.speed, false) : null,
          language: current.language.trim() || null,
        },
        ...(current.secret ? { api_key: current.secret } : {}),
      };
      await change(current.existing ? "generation_providers.update" : "generation_providers.create",
        { name, config, generation_type: current.modality }, "Generation provider saved.", true);
    });
  }
  function testProvider() {
    void run(async () => {
      const current = draft();
      if (!current || uncertain()) return;
      const result = await props.sdk.invoke("generation_providers.test", {
        name: current.existing?.name,
        provider_type: current.providerType.trim(),
        api_key: current.secret || null,
        base_url: current.endpoint.trim() || null,
        idempotency_key: newIdempotencyKey(),
      }) as { success?: boolean; message?: string };
      if (disposed) return;
      const existing = current.existing;
      if (existing) {
        const updated = await props.sdk.invoke("generation_providers.get", { name: existing.name }) as Provider;
        if (disposed) return;
        if (updated?.name !== existing.name) throw new Error("Gateway returned an unreadable generation provider.");
        draft.set({ ...current, existing: updated });
      }
      status.set(result.message ?? (result.success ? "Provider connection verified." : "Provider connection failed."));
    });
  }
  function readVoices(name: string) {
    void run(async () => {
      const result = await props.sdk.invoke("generation_providers.voices", { provider_id: name }) as Voice[];
      if (!Array.isArray(result)) throw new Error("Gateway returned an unreadable voice list.");
      if (!disposed) {
        voices.set(result);
        if (!result.length) status.set("No voices returned by the provider.");
      }
    });
  }

  void run(refresh);
  return <View class="gap-2">
    <Text class="text-lg text-foreground">Generation providers</Text>
    <Button disabled={busy()} onPress={() => { void run(async () => { await refresh(); if (!disposed) draft.set(null); }); }}>
      <Text>Refresh generation settings</Text>
    </Button>
    <If when={status()}>{(message) => <Text accessibilityLiveRegion="polite">{message()}</Text>}</If>
    <If when={providers()}>{(rows) => <View class="gap-2">
      <Text>Configured providers</Text>
      <Each of={rows()} key={(row) => row.name}>{(row) => <Button disabled={disabled()} onPress={() => open(row().name)}>
        <Text>{`Edit generation provider ${row().name}`}</Text>
      </Button>}</Each>
      <Button disabled={disabled()} onPress={() => edit(null)}><Text>Add custom generation provider</Text></Button>
      <Text>Provider catalogue</Text>
      <View class="flex-row flex-wrap gap-2">
        <Each of={presets()} key={(preset) => preset.id}>{(preset) =>
          <If when={!rows().some((row) => row.name === preset().id)}>
            <Button disabled={disabled()} onPress={() => edit(null, preset())}><Text>{preset().display_name}</Text></Button>
          </If>}
        </Each>
      </View>
    </View>}</If>
    <If when={draft()}>{(current) => <View class="gap-2">
      <Text>{current().existing ? `Edit ${current().name}` : "New generation provider"}</Text>
      <Text>Generation provider name</Text>
      <Input accessibilityLabel="Generation provider name" value={current().name} disabled={disabled() || !!current().existing} onChange={({ value }) => patch({ name: value })} />
      <Text>Generation provider type</Text>
      <Input accessibilityLabel="Generation provider type" value={current().providerType} disabled={disabled()} onChange={({ value }) => patch({ providerType: value })} />
      <Text>Modality: {current().modality}</Text>
      <If when={!current().existing}><View class="flex-row flex-wrap gap-2">
        <Each of={current().offeredModalities} key={(modality) => modality}>{(modality) =>
          <Button disabled={disabled() || modality() === current().modality} onPress={() => patch({ modality: modality() })}><Text>{modality()}</Text></Button>}
        </Each>
      </View></If>
      <Text>Generation API base URL</Text>
      <Input accessibilityLabel="Generation API base URL" value={current().endpoint} disabled={disabled()} onChange={({ value }) => patch({ endpoint: value })} />
      <Text>Image edit URL</Text>
      <Input accessibilityLabel="Image edit URL" value={current().editEndpoint} disabled={disabled()} onChange={({ value }) => patch({ editEndpoint: value })} />
      <Text>Generation models, comma-separated</Text>
      <Input accessibilityLabel="Generation models" value={current().models} disabled={disabled()} onChange={({ value }) => patch({ models: value })} />
      <Text>Generation timeout, in seconds</Text>
      <Input accessibilityLabel="Generation timeout" value={current().timeout} disabled={disabled()} onChange={({ value }) => patch({ timeout: value })} />
      <Text>{current().existing?.has_api_key ? "API key stored in Gateway" : "API key"}</Text>
      <Input accessibilityLabel="Generation API key" masked value={current().secret} disabled={disabled()} onChange={({ value }) => patch({ secret: value })} />
      <Checkbox checked={current().enabled} disabled={disabled()} onChange={({ checked }) => patch({ enabled: checked })}><Text>Enable generation provider</Text></Checkbox>
      <If when={current().modality === "speech" || current().modality === "transcription"}>
        <Text>Default voice</Text>
        <Input accessibilityLabel="Default voice" value={current().voice} disabled={disabled()} onChange={({ value }) => patch({ voice: value })} />
        <Text>Voice speed</Text>
        <Input accessibilityLabel="Voice speed" value={current().speed} disabled={disabled()} onChange={({ value }) => patch({ speed: value })} />
        <Text>Language</Text>
        <Input accessibilityLabel="Generation language" value={current().language} disabled={disabled()} onChange={({ value }) => patch({ language: value })} />
        <Text>Voice catalogue URL</Text>
        <Input accessibilityLabel="Voice catalogue URL" value={current().voicesEndpoint} disabled={disabled()} onChange={({ value }) => patch({ voicesEndpoint: value })} />
        <If when={current().existing && current().modality === "speech"}>
          <Button disabled={disabled()} onPress={() => readVoices(current().name)}><Text>Load available voices</Text></Button>
        </If>
        <Each of={voices()} key={(voice) => voice.id}>{(voice) => <Button disabled={disabled()} onPress={() => patch({ voice: voice().id })}><Text>{voice().name}</Text></Button>}</Each>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={disabled()} onPress={saveProvider}><Text>Save generation provider</Text></Button>
        <Button disabled={disabled() || !current().providerType.trim()} onPress={testProvider}><Text>Test generation connection</Text></Button>
        <If when={current().existing}>
          <Text>{current().existing?.config.verified ? "Verified" : "Unverified"}</Text>
          <If when={current().existing?.is_default_for?.includes(current().modality)}><Text>Default provider</Text></If>
          <Button disabled={disabled() || !current().existing?.config.verified || current().existing?.is_default_for?.includes(current().modality)} onPress={() => {
            const { name, modality } = current();
            void run(() => change("generation_providers.setDefault", { name, generation_type: modality }, "Default generation provider saved.", true));
          }}><Text>Set default generation provider</Text></Button>
          <Button disabled={disabled()} onPress={() => confirming.set(true)}><Text>Remove generation provider</Text></Button>
        </If>
        <Button disabled={busy()} onPress={() => { confirming.set(false); draft.set(null); }}><Text>Close generation provider</Text></Button>
      </View>
      <If when={confirming()}><View class="flex-row gap-2">
        <Text>{`Remove ${current().name}?`}</Text>
        <Button disabled={disabled()} onPress={() => {
          const name = current().name;
          void run(() => change("generation_providers.delete", { name }, "Generation provider removed.", true));
        }}><Text>Confirm generation provider removal</Text></Button>
        <Button disabled={busy()} onPress={() => confirming.set(false)}><Text>Cancel removal</Text></Button>
      </View></If>
    </View>}</If>
    <If when={settings()}>{(config) => <View class="gap-2">
      <Text class="text-foreground">Generated media</Text>
      <Text>Output directory</Text>
      <Input accessibilityLabel="Generation output directory" value={output()} disabled={disabled()} onChange={({ value }) => output.set(value)} />
      <Text>Attachment threshold, in MB</Text>
      <Input accessibilityLabel="Generation attachment threshold" value={paste()} disabled={disabled()} onChange={({ value }) => paste.set(value)} />
      <Text>Background task threshold, in seconds</Text>
      <Input accessibilityLabel="Generation background threshold" value={background()} disabled={disabled()} onChange={({ value }) => background.set(value)} />
      <Button disabled={disabled()} onPress={() => { void run(() => change("generation_config.update", {
        ...config(),
        output_dir: output().trim() || null,
        auto_paste_threshold_mb: positiveNumber(paste()),
        background_task_threshold_seconds: positiveNumber(background()),
      }, "Generated media settings saved.")); }}><Text>Save generated media settings</Text></Button>
    </View>}</If>
  </View>;
}
