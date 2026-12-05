import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type RerankingPreset = { key: string; name: string; endpoint: string; model: string };
type RerankingConfig = {
  enabled: boolean;
  provider: string;
  api_base: string;
  models: string[];
  timeout_ms: number;
  rerank_weight: number;
  verified: boolean;
  has_api_key: boolean;
};
type Draft = {
  config: RerankingConfig;
  endpoint: string;
  models: string;
  timeout: string;
  weight: string;
  secret: string;
};

export function GatewayReranking(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const presets = PanelModel.rerankingPresets() as RerankingPreset[];
  const draft = signal<Draft | null>(null);
  const saved = signal<RerankingConfig | null>(null);
  const pending = signal(false);
  const uncertain = signal(false);
  const message = signal<string | null>(null);
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function run(operation: () => Promise<void>) {
    if (pending() || disposed) return;
    pending.set(true);
    message.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!disposed) message.set(failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (!disposed) pending.set(false);
    }
  }

  async function load(preset?: RerankingPreset) {
    const config = await props.sdk.invoke("rerank_config.get", preset ? { provider: preset.key } : undefined) as RerankingConfig;
    if (!config || typeof config.provider !== "string" || !Array.isArray(config.models)) {
      throw new Error("Gateway returned unreadable reranking settings.");
    }
    if (disposed) return;
    saved.set(config);
    const usePreset = preset && preset.key !== config.provider;
    draft.set({
      config: usePreset ? { ...config, provider: preset.key, verified: false } : config,
      endpoint: usePreset ? preset.endpoint : config.api_base,
      models: (usePreset ? [preset.model] : config.models).join(", "),
      timeout: String(config.timeout_ms),
      weight: String(config.rerank_weight),
      secret: "",
    });
    uncertain.set(false);
  }

  const disabled = () => pending() || uncertain();
  function canTest(current: Draft) {
    const persisted = saved();
    return !!persisted && current.config.provider === persisted.provider && !current.secret &&
      current.endpoint.trim() === persisted.api_base && current.models === persisted.models.join(", ") &&
      Number(current.timeout) === persisted.timeout_ms;
  }

  function patch(fields: Partial<Draft>) {
    const current = draft();
    if (current && !disabled()) draft.set({ ...current, ...fields });
  }

  function save(test: boolean) {
    void run(async () => {
      const current = draft();
      if (!current || uncertain() || (test && !canTest(current))) return;
      const timeout = Number(current.timeout);
      const weight = Number(current.weight);
      if (!Number.isSafeInteger(timeout) || timeout < 1 || !current.weight.trim() || !Number.isFinite(weight) || weight < 0 || weight > 1) {
        throw new Error("Enter a positive whole timeout and a weight between 0 and 1.");
      }
      const models = current.models.split(",").map((model) => model.trim()).filter(Boolean);
      if (models.length === 0) throw new Error("Enter at least one reranking model.");
      const params = {
        provider: current.config.provider,
        enabled: current.config.enabled,
        api_base: current.endpoint.trim(),
        models,
        timeout_ms: timeout,
        rerank_weight: weight,
        ...(current.secret ? { api_key: current.secret } : {}),
      };
      uncertain.set(true);
      const result = await props.sdk.invoke(test ? "rerank_config.test" : "rerank_config.update", {
        ...params,
        idempotency_key: newIdempotencyKey(),
      }) as { success?: boolean; error?: string };
      if (disposed) return;
      if (result?.success !== true) {
        if (result?.success === false) uncertain.set(false);
        throw new Error(result?.error ?? "Gateway did not confirm the reranking operation. Refresh the settings.");
      }
      await load();
      if (!disposed && test && (saved()?.provider !== current.config.provider || !saved()?.verified)) {
        throw new Error("Gateway did not report the saved provider as verified.");
      }
      if (!disposed) message.set(test ? "Reranking connection verified." : "Reranking settings saved.");
    });
  }

  void run(load);
  return <View class="gap-2">
    <Text class="text-lg text-foreground">Reranking providers</Text>
    <Button disabled={pending()} onPress={() => { void run(load); }}><Text>Refresh reranking settings</Text></Button>
    <If when={message()}>{(value) => <Text accessibilityLiveRegion="polite">{value()}</Text>}</If>
    <If when={draft()}>{(current) => <View class="gap-2">
      <Text>Active provider: {presets.find((preset) => preset.key === saved()?.provider)?.name ?? saved()?.provider}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Each of={presets} key={(preset) => preset.key}>{(preset) => <Button
          disabled={disabled() || current().config.provider === preset().key}
          onPress={() => { void run(() => load(preset())); }}><Text>{preset().name}</Text></Button>}</Each>
      </View>
      <Checkbox checked={current().config.enabled} disabled={disabled()}
        onChange={({ checked }) => patch({ config: { ...current().config, enabled: checked } })}><Text>Enable reranking</Text></Checkbox>
      <Text>Reranking endpoint</Text>
      <Input accessibilityLabel="Reranking endpoint" value={current().endpoint} disabled={disabled()} onChange={({ value }) => patch({ endpoint: value })} />
      <Text>Reranking models, comma-separated</Text>
      <Input accessibilityLabel="Reranking models" value={current().models} disabled={disabled()} onChange={({ value }) => patch({ models: value })} />
      <Text>Reranking timeout, in milliseconds</Text>
      <Input accessibilityLabel="Reranking timeout" value={current().timeout} disabled={disabled()} onChange={({ value }) => patch({ timeout: value })} />
      <Text>Reranking weight, from 0 to 1</Text>
      <Input accessibilityLabel="Reranking weight" value={current().weight} disabled={disabled()} onChange={({ value }) => patch({ weight: value })} />
      <Text>{current().config.has_api_key ? "API key stored in Gateway" : "API key"}</Text>
      <Input accessibilityLabel="Reranking API key" masked value={current().secret} disabled={disabled()} onChange={({ value }) => patch({ secret: value })} />
      <Text>{current().config.verified ? "Verified" : "Unverified"}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={disabled()} onPress={() => save(false)}><Text>Save reranking settings</Text></Button>
        <Button disabled={disabled() || !canTest(current())} onPress={() => save(true)}><Text>Test reranking connection</Text></Button>
      </View>
    </View>}</If>
  </View>;
}
