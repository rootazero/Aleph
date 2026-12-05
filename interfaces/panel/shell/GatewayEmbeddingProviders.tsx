import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type EmbeddingProvider = {
  id: string;
  name: string;
  preset: string;
  api_base: string;
  models: string[];
  dimensions: number;
  enabled: boolean;
  verified: boolean;
  is_active: boolean;
  has_api_key: boolean;
};
type Preset = { preset: string; id: string; name: string; api_base: string; model: string; dimensions: number };
type Draft = { id: string; name: string; preset: string; apiBase: string; model: string; dimensions: string; apiKey: string };
const emptyDraft = (): Draft => ({ id: "", name: "", preset: "open_ai", apiBase: "", model: "", dimensions: "", apiKey: "" });

export function GatewayEmbeddingProviders(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const rows = signal<EmbeddingProvider[] | null>(null);
  const presets = signal<Preset[] | null>(null);
  const draft = signal<Draft | null>(null);
  const editing = signal<string | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  const job = signal<{ id: string; phase?: string; total?: number; completed?: number; failed?: number } | null>(null);
  const jobResult = signal<string | null>(null);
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
      apiBase: preset.api_base, model: preset.model, dimensions: String(preset.dimensions) });
  }

  async function save() {
    const value = draft();
    if (!value || busy() || !active()) return;
    if (!value.id.trim() || !value.name.trim() || !value.model.trim() || !Number(value.dimensions)) {
      status.set("Enter an id, name, model and valid dimensions.");
      return;
    }
    busy.set(true);
    status.set(null);
    const config = {
      id: value.id.trim(), name: value.name.trim(), preset: value.preset,
      api_base: value.apiBase.trim(), models: [value.model.trim()], dimensions: Number(value.dimensions),
      ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
    };
    try {
      const id = editing();
      const method = id ? "embedding_providers.update" : "embedding_providers.add";
      const result = await sdk.invoke(method, id ? { id, config } : { config }) as { success?: boolean } | null;
      if (result?.success !== true) throw new Error("Embedding provider write was not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      const row = confirmed.find((item) => item.id === config.id);
      if (!row || row.name !== config.name || row.api_base !== config.api_base || row.models?.[0] !== config.models[0]
        || row.dimensions !== config.dimensions || (value.apiKey.trim() && !row.has_api_key)) {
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
    if (busy() || !active() || (!provider && !value)) return;
    busy.set(true);
    status.set(null);
    try {
      const result = await sdk.invoke("embedding_providers.test", provider ? { id: provider.id } : { config: {
        id: value!.id, name: value!.name, preset: value!.preset, api_base: value!.apiBase,
        models: [value!.model], dimensions: Number(value!.dimensions),
        ...(value!.apiKey.trim() ? { api_key: value!.apiKey } : {}),
      } }) as { success?: boolean; message?: string };
      if (!active()) return;
      status.set(result.success ? `Connection test succeeded. ${result.message ?? ""}` : `Connection test failed. ${result.message ?? ""}`);
      if (provider && result.success) rows.set(await readRows());
    } catch {
      if (active()) status.set("Embedding provider connection test could not be completed.");
    } finally { if (active()) busy.set(false); }
  }

  async function startReembed() {
    if (busy() || job() || !active()) return;
    busy.set(true);
    jobResult.set(null);
    status.set(null);
    try {
      const result = await sdk.invoke("memory.reembed", {}) as { status?: string; task_id?: string };
      if (!active()) return;
      if (result?.status !== "started" || !result.task_id) throw new Error("Re-embedding did not start");
      job.set({ id: result.task_id });
      status.set("Re-embedding started.");
    } catch {
      if (active()) status.set("Could not start memory re-embedding.");
    } finally { if (active()) busy.set(false); }
  }

  async function cancelReembed() {
    const current = job();
    if (!current || busy() || !active()) return;
    busy.set(true);
    try {
      const result = await sdk.invoke("memory.reembed.cancel", {}) as { status?: string };
      if (!active()) return;
      if (result.status !== "cancelled") throw new Error("Cancellation not confirmed");
      status.set("Cancellation requested; waiting for the job to finish.");
    } catch { if (active()) status.set("Could not cancel memory re-embedding."); }
    finally { if (active()) busy.set(false); }
  }

  const stopEvents = sdk.on("memory.reembed.", (event) => {
    const current = job();
    if (!current || !active()) return;
    const data = event.data as { task_id?: string; phase?: string; total?: number; completed?: number; failed?: number; facts_updated?: number; error?: string };
    if (data.task_id !== current.id) return;
    if (event.topic === "memory.reembed.progress") {
      job.set({ ...current, phase: data.phase, total: data.total, completed: data.completed, failed: data.failed });
    } else if (event.topic === "memory.reembed.completed") {
      job.set(null);
      const result = data.error ? `Re-embedding failed: ${data.error}` : `Re-embedding completed. ${data.facts_updated ?? 0} memories updated.`;
      jobResult.set(result);
      status.set(result);
    }
  });
  cleanup(stopEvents);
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
      <Input accessibilityLabel="Embedding model" value={value().model} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, model: next }))} />
      <Input accessibilityLabel="Embedding dimensions" value={value().dimensions} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, dimensions: next }))} />
      <Input accessibilityLabel="Embedding API key" value={value().apiKey} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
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
        preset: provider().preset, apiBase: provider().api_base, model: provider().models?.[0] ?? "", dimensions: String(provider().dimensions), apiKey: "" }); }}><Text>Edit embedding provider</Text></Button>
      <Button disabled={busy()} onPress={() => void testProvider(provider())}><Text>Test {provider().name} embedding connection</Text></Button>
      <Button disabled={busy() || provider().is_active} onPress={() => void remove(provider())}><Text>Delete {provider().name} embedding provider</Text></Button>
    </View>}</Each>
    <Button disabled={busy() || !!job()} onPress={() => void startReembed()}><Text>Re-embed memories</Text></Button>
    <If when={job()}>{(current) => <View class="gap-1"><Text>Re-embedding in progress · {current().phase ?? "starting"}{current().completed !== undefined ? ` · ${current().completed}/${current().total ?? 0}` : ""}</Text>
      <Button disabled={busy()} onPress={() => void cancelReembed()}><Text>Cancel memory re-embedding</Text></Button></View>}</If>
    <If when={jobResult()}><Text>{jobResult()}</Text></If>
    <If when={status()}><Text>{status()}</Text></If>
  </View>;
}
