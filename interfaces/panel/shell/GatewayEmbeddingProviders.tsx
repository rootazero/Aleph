import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { RpcError, type PanelEvent, type PanelSdk } from "./sdk";

type EmbeddingProvider = {
  id: string;
  name: string;
  preset: string;
  api_base: string;
  models: string[];
  dimensions: number;
  batch_size?: number;
  timeout_ms?: number;
  max_input_chars?: number;
  enabled: boolean;
  verified: boolean;
  is_active: boolean;
  has_api_key: boolean;
};
type Preset = { preset: string; id: string; name: string; api_base: string; model: string; dimensions: number };
type Draft = { id: string; name: string; preset: string; apiBase: string; models: string; dimensions: string; apiKey: string; enabled: boolean };
const emptyDraft = (): Draft => ({ id: "", name: "", preset: "custom", apiBase: "", models: "", dimensions: "", apiKey: "", enabled: true });

export function GatewayEmbeddingProviders(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const { sdk } = props;
  const rows = signal<EmbeddingProvider[] | null>(null);
  const presets = signal<Preset[] | null>(null);
  const draft = signal<Draft | null>(null);
  const editing = signal<string | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  const job = signal<{ id: string; phase?: string; total?: number; completed?: number } | null>(null);
  let starting = false;
  let earlyEvent: PanelEvent | undefined;
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readRows() {
    const providers = await sdk.invoke("embedding_providers.list") as EmbeddingProvider[] | null;
    if (!Array.isArray(providers)) throw new Error("Embedding provider directory unavailable");
    return providers;
  }

  async function refresh(providerId?: string) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      if (providerId) {
        const changed = await sdk.invoke("embedding_providers.setActive", { id: providerId }) as { success?: boolean } | null;
        if (changed?.success !== true) throw new Error("Embedding provider update unavailable");
      }
      const providers = await readRows();
      if (!active()) return;
      rows.set(providers);
      if (providerId) status.set(providers.some((row) => row.id === providerId && row.is_active)
        ? "Active embedding provider saved." : "The Gateway reports a different active embedding provider.");
    } catch (error) {
      if (!active()) return;
      status.set(error instanceof RpcError && error.code === -32000
        ? "Embedding provider settings require administrator permission."
        : "Could not confirm the embedding provider settings. Reload the directory to check the current selection.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function loadPresets() {
    try {
      const value = await sdk.invoke("embedding_providers.presets") as Preset[] | null;
      if (active() && Array.isArray(value)) presets.set(value);
    } catch { if (active()) presets.set(null); }
  }

  function choosePreset(presetId: string) {
    const preset = presets()?.find((item) => item.preset === presetId);
    if (!preset) return;
    draft.set({ ...(draft() ?? emptyDraft()), preset: preset.preset, id: preset.id, name: preset.name,
      apiBase: preset.api_base, models: preset.model, dimensions: String(preset.dimensions) });
  }

  function draftConfig(value: Draft) {
    const dimensions = Number(value.dimensions);
    const models = value.models.split(",").map((model) => model.trim()).filter(Boolean);
    if (!value.id.trim() || !value.name.trim() || models.length === 0 || !value.apiBase.trim() ||
        !Number.isSafeInteger(dimensions) || dimensions < 1 || dimensions > 0xffffffff) {
      throw new Error("Enter an id, name, API base URL, at least one model and a positive whole number of dimensions.");
    }
    const existing = rows()?.find((row) => row.id === editing());
    return {
      id: value.id.trim(), name: value.name.trim(), preset: value.preset,
      api_base: value.apiBase.trim(), models, dimensions, enabled: value.enabled,
      ...(existing && { batch_size: existing.batch_size, timeout_ms: existing.timeout_ms, max_input_chars: existing.max_input_chars }),
      ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
    };
  }

  async function save() {
    const value = draft();
    if (!value || busy() || !active()) return;
    let config;
    try {
      config = draftConfig(value);
    } catch (error) {
      status.set((error as Error).message);
      return;
    }
    busy.set(true);
    status.set(null);
    try {
      const id = editing();
      const method = id ? "embedding_providers.update" : "embedding_providers.add";
      const result = await sdk.invoke(method, id ? { id, config } : { config }) as { success?: boolean } | null;
      if (result?.success !== true) throw new Error("Embedding provider write was not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      const row = confirmed.find((item) => item.id === config.id);
      if (!row || row.name !== config.name || row.api_base !== config.api_base || row.preset !== config.preset ||
          row.enabled !== config.enabled || row.dimensions !== config.dimensions ||
          row.models?.length !== config.models.length || row.models.some((model, index) => model !== config.models[index]) ||
          (value.apiKey.trim() && !row.has_api_key)) {
        throw new Error("Embedding provider read-back did not match the saved configuration");
      }
      rows.set(confirmed);
      draft.set(null);
      editing.set(null);
      status.set("Embedding provider saved.");
    } catch (error) {
      if (active()) status.set(error instanceof RpcError && error.code === -32000
        ? "Embedding provider settings require administrator permission."
        : "Could not save and confirm the embedding provider. Existing confirmed settings are retained.");
    } finally { if (active()) busy.set(false); }
  }

  async function remove(provider: EmbeddingProvider) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      const result = await sdk.invoke("embedding_providers.remove", { id: provider.id }) as { success?: boolean; credential_cleanup?: string } | null;
      if (result?.success !== true) throw new Error("Removal not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      if (confirmed.some((row) => row.id === provider.id)) throw new Error("Provider is still present");
      rows.set(confirmed);
      status.set(result.credential_cleanup ? `Provider deleted; credential cleanup failed: ${result.credential_cleanup}` : "Embedding provider deleted.");
    } catch {
      if (active()) status.set("Could not delete the embedding provider. Confirmed settings are retained.");
    } finally { if (active()) busy.set(false); }
  }

  async function testProvider(provider?: EmbeddingProvider) {
    const value = draft();
    if (busy() || !active()) return;
    let params;
    try {
      if (provider) params = { id: provider.id };
      else if (value) params = { config: draftConfig(value) };
      else return;
    } catch (error) {
      status.set((error as Error).message);
      return;
    }
    busy.set(true);
    status.set(null);
    try {
      const result = await sdk.invoke("embedding_providers.test", params) as { success?: boolean; message?: string };
      const confirmed = provider && result.success ? await readRows() : null;
      if (!active()) return;
      if (confirmed) rows.set(confirmed);
      const verified = !provider || confirmed?.some((row) => row.id === provider.id && row.verified);
      status.set(result.success
        ? verified ? `Connection test succeeded. ${result.message ?? ""}`.trim() : "The Gateway has not confirmed verification."
        : `Connection test failed. ${result.message ?? ""}`.trim());
    } catch {
      if (active()) status.set("Embedding provider connection test could not be completed.");
    } finally { if (active()) busy.set(false); }
  }

  async function startReembed() {
    if (busy() || job() || !active()) return;
    busy.set(true);
    starting = true;
    status.set(null);
    try {
      const result = await sdk.invoke("memory.reembed", {}) as { status?: string; task_id?: string };
      if (!active()) return;
      if (result?.status !== "started" || !result.task_id) throw new Error("Re-embedding did not start");
      job.set({ id: result.task_id });
      status.set("Re-embedding started.");
      if (earlyEvent) applyJobEvent(earlyEvent);
    } catch {
      if (active()) status.set("Could not start memory re-embedding.");
    } finally {
      starting = false;
      earlyEvent = undefined;
      if (active()) busy.set(false);
    }
  }

  async function cancelReembed() {
    const current = job();
    if (!current || busy() || !active()) return;
    busy.set(true);
    try {
      const result = await sdk.invoke("memory.reembed.cancel", {}) as { status?: string };
      if (!active() || job()?.id !== current.id) return;
      if (result.status !== "cancelled") throw new Error("Cancellation not confirmed");
      status.set("Cancellation requested; waiting for the job to finish.");
    } catch {
      if (active() && job()?.id === current.id) status.set("Could not cancel memory re-embedding.");
    } finally { if (active()) busy.set(false); }
  }

  function applyJobEvent(event: PanelEvent) {
    const data = event.data as { task_id?: string; phase?: string; total?: number; completed?: number;
      facts_updated?: number; cancelled?: boolean; errors?: string[]; error?: string } | null;
    if (!active() || !data?.task_id) return;
    const current = job();
    if (!current) {
      if (starting && (event.topic === "memory.reembed.completed" ||
          earlyEvent?.topic !== "memory.reembed.completed")) earlyEvent = event;
      return;
    }
    if (data.task_id !== current.id) return;
    if (event.topic === "memory.reembed.progress") {
      job.set({ ...current, phase: data.phase, total: data.total, completed: data.completed });
    } else if (event.topic === "memory.reembed.completed") {
      job.set(null);
      if (data.error) status.set(`Re-embedding failed: ${data.error}`);
      else {
        const outcome = data.cancelled ? "cancelled" : "completed";
        const failures = data.errors?.length ? ` ${data.errors.length} errors.` : "";
        status.set(`Re-embedding ${outcome}. ${data.facts_updated ?? 0} memories updated.${failures}`);
      }
    }
  }

  cleanup(sdk.on("memory.reembed.", applyJobEvent));
  void loadPresets();

  return <View class="gap-2">
    <Text class="text-lg text-foreground">Embedding providers</Text>
    <Button disabled={busy()} onPress={() => void refresh()}><Text>{rows() ? "Refresh embedding providers" : "Open embedding providers"}</Text></Button>
    <Button disabled={busy() || !!draft()} onPress={() => { editing.set(null); draft.set(emptyDraft()); }}><Text>Add embedding provider</Text></Button>
    <If when={presets()}>{(items) => <View class="gap-1"><Text>Provider presets</Text><Each of={items()} key={(item) => item.preset}>
      {(item) => <Button disabled={busy() || !!draft()} onPress={() => { editing.set(null); choosePreset(item().preset); }}><Text>Use {item().name} preset</Text></Button>}
    </Each></View>}</If>
    <If when={draft()}>{(value) => <View class="gap-2 rounded-(--radius) border border-border p-2">
      <Input accessibilityLabel="Embedding provider id" value={value().id} disabled={!!editing()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, id: next }))} />
      <Input accessibilityLabel="Embedding provider name" value={value().name} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, name: next }))} />
      <Input accessibilityLabel="Embedding provider preset" value={value().preset} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, preset: next }))} />
      <Input accessibilityLabel="Embedding API base URL" value={value().apiBase} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiBase: next }))} />
      <Input accessibilityLabel="Embedding models" value={value().models} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, models: next }))} />
      <Checkbox checked={value().enabled} disabled={busy()} onChange={({ checked }) => draft.update((d) => d && ({ ...d, enabled: checked }))}><Text>Embedding provider enabled</Text></Checkbox>
      <Input accessibilityLabel="Embedding dimensions" value={value().dimensions} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, dimensions: next }))} />
      <Input accessibilityLabel="Embedding API key" masked value={value().apiKey} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
      <Text>{rows()?.find((row) => row.id === editing())?.has_api_key ? "An API key is stored. Leave blank to keep it." : "API keys are never shown after saving."}</Text>
      <View class="flex-row gap-2"><Button disabled={busy()} onPress={() => void save()}><Text>Save embedding provider</Text></Button>
        <Button disabled={busy()} onPress={() => void testProvider()}><Text>Test embedding provider connection</Text></Button>
        <Button disabled={busy()} onPress={() => { draft.set(null); editing.set(null); }}><Text>Cancel embedding provider edit</Text></Button></View>
    </View>}</If>
    <If when={rows()?.length === 0}><Text>No configured embedding providers.</Text></If>
    <Each of={rows() ?? []} key={(row) => row.id}>{(provider) => <View class="gap-1 rounded-(--radius) border border-border p-2">
      <Text>{provider().name}</Text><Text>{provider().models?.join(", ") || "No model configured"} · {provider().dimensions} dimensions</Text>
      <Text>{provider().enabled ? "Enabled" : "Disabled"} · {provider().verified ? "Verified" : "Connection test required"}</Text>
      <Text>{provider().has_api_key ? "API key configured" : "No API key configured"}</Text>
      <If when={provider().is_active} else={<Button disabled={busy() || !provider().verified} accessibilityLabel={`Set ${provider().name} as active embedding provider`} onPress={() => void refresh(provider().id)}><Text>Set active</Text></Button>}><Text>Active in Gateway settings</Text></If>
      <Button disabled={busy()} onPress={() => { editing.set(provider().id); draft.set({ id: provider().id, name: provider().name,
        preset: provider().preset, apiBase: provider().api_base, models: provider().models?.join(", ") ?? "",
        dimensions: String(provider().dimensions), apiKey: "", enabled: provider().enabled }); }}><Text>Edit embedding provider</Text></Button>
      <Button disabled={busy()} onPress={() => void testProvider(provider())}><Text>Test {provider().name} embedding connection</Text></Button>
      <Button disabled={busy() || provider().is_active} onPress={() => void remove(provider())}><Text>Delete {provider().name} embedding provider</Text></Button>
    </View>}</Each>
    <Button disabled={busy() || !!job()} onPress={() => void startReembed()}><Text>Re-embed memories</Text></Button>
    <If when={job()}>{(current) => <View class="gap-1"><Text>Re-embedding in progress · {current().phase ?? "starting"}{current().completed !== undefined ? ` · ${current().completed}/${current().total ?? 0}` : ""}</Text>
      <Button disabled={busy()} onPress={() => void cancelReembed()}><Text>Cancel memory re-embedding</Text></Button></View>}</If>
    <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
  </View>;
}
