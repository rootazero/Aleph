import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { ModelSettingsLayout, type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { RpcError, type PanelSdk } from "./sdk";

type Provider = {
  name: string;
  models: string[];
  provider_type?: string;
  base_url?: string;
  color?: string;
  timeout_seconds?: number;
  max_tokens?: number;
  context_window?: number;
  temperature?: number;
  enabled: boolean;
  is_default: boolean;
  verified: boolean;
  has_api_key: boolean;
};
type Draft = { name: string; protocol: string; models: string; baseUrl: string; apiKey: string; enabled: boolean };
type Preset = { id: string; display_name: string; default_model: string; base_url: string; protocol: string };
const emptyDraft = (): Draft => ({ name: "", protocol: "openai", models: "", baseUrl: "", apiKey: "", enabled: true });
const OAUTH_PROVIDERS = new Set(["codex", "chatgpt"]);

export function GatewayProviders(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const providers = signal<Provider[] | null>(null);
  const selected = signal<Provider | null>(null);
  const draft = signal<Draft | null>(null);
  const confirmDiscard = signal(false);
  let draftAtOpen: Draft | null = null;
  const busy = signal(false);
  const status = signal<string | null>(null);
  const catalog = signal<string[]>([]);
  const presets = signal<Preset[] | null>(null);
  const presetQuery = signal("");
  const confirmDelete = signal(false);
  const oauth = signal<{ connected: boolean; provider?: string } | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readList() {
    const list = await sdk.invoke("providers.list") as { providers?: Provider[] } | null;
    if (!Array.isArray(list?.providers)) throw new Error("Provider directory unavailable");
    return list.providers;
  }

  async function readProvider(name: string) {
    const result = await sdk.invoke("providers.get", { name }) as { provider?: Provider } | null;
    const row = result?.provider;
    if (row?.name !== name || !Array.isArray(row.models)) throw new Error("Provider detail unavailable");
    return row;
  }

  async function request(action: () => Promise<void>) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (!active()) return;
      status.set(error instanceof RpcError && error.code === -32000
        ? "Provider settings require administrator permission."
        : error instanceof Error ? error.message : "The Gateway could not confirm the provider operation.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  function list() {
    return request(async () => {
      const rows = await readList();
      if (!active()) return;
      selected.set(null);
      draft.set(null);
      providers.set(rows);
    });
  }

  function open(name: string) {
    return request(async () => {
      const row = await readProvider(name);
      if (!active()) return;
      selected.set(row);
      draft.set(null);
      catalog.set([]);
      oauth.set(null);
      if (OAUTH_PROVIDERS.has(name.toLowerCase())) {
        try {
          const result = await sdk.invoke("providers.oauthStatus", { provider: name }) as { connected?: boolean; provider?: string };
          if (active()) oauth.set({ connected: result?.connected === true, provider: result?.provider });
        } catch { if (active()) oauth.set(null); }
      }
    });
  }

  function setDefault(name: string) {
    return request(async () => {
      const changed = await sdk.invoke("providers.setDefault", { name }) as { ok?: unknown } | null;
      if (changed?.ok !== true) throw new Error("Default update unavailable");
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      status.set(row.is_default && rows.some((item) => item.name === name && item.is_default)
        ? "Default provider saved." : "The Gateway reports a different default provider.");
    });
  }

  const label = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const backLabel = () => label("Back to model providers", "返回模型服务商");

  function closeDetail() {
    selected.set(null);
    draft.set(null);
    draftAtOpen = null;
    confirmDiscard.set(false);
    confirmDelete.set(false);
    status.set(null);
  }

  function requestBack() {
    if (draft() && JSON.stringify(draft()) !== JSON.stringify(draftAtOpen)) {
      confirmDiscard.set(true);
    } else {
      closeDetail();
    }
  }

  function startDraft(row?: Provider) {
    if (!row) selected.set(null);
    draftAtOpen = row ? { name: row.name, protocol: row.provider_type ?? "openai", models: row.models.join(", "),
      baseUrl: row.base_url ?? "", apiKey: "", enabled: row.enabled } : emptyDraft();
    draft.set(draftAtOpen);
    confirmDiscard.set(false);
    presets.set(null);
    presetQuery.set("");
    status.set(null);
  }

  function loadPresets() {
    return request(async () => {
      const response = await sdk.invoke("providers.catalog", { view: "available" }) as { items?: Preset[] };
      if (!active()) return;
      if (!Array.isArray(response?.items)) throw new Error("Provider presets are unavailable.");
      presets.set(response.items);
    });
  }

  function choosePreset(row: Preset) {
    draft.set({ ...emptyDraft(), name: row.id, protocol: row.protocol, models: row.default_model, baseUrl: row.base_url });
    presets.set(null);
  }

  function saveDraft() {
    return request(async () => {
      const value = draft();
      if (!value) return;
      const name = value.name.trim();
      const models = value.models.split(",").map((model) => model.trim()).filter(Boolean);
      const protocol = value.protocol.trim();
      if (!name || !protocol || models.length === 0) throw new Error("Provider name, protocol and at least one model are required");
      const editing = selected();
      const config = {
        protocol, models, enabled: value.enabled,
        ...(editing && {
          color: editing.color, timeout_seconds: editing.timeout_seconds, max_tokens: editing.max_tokens,
          context_window: editing.context_window, temperature: editing.temperature,
        }),
        ...(value.baseUrl.trim() ? { base_url: value.baseUrl.trim() } : {}),
        ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
      };
      const method = editing ? "providers.update" : "providers.create";
      const receipt = await sdk.invoke(method, { name: editing?.name ?? name, config }) as { ok?: boolean } | null;
      if (receipt?.ok !== true) throw new Error("Provider write unconfirmed");
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      if (!rows.some((item) => item.name === name) || row.enabled !== value.enabled ||
          row.provider_type?.toLowerCase() !== protocol.toLowerCase() ||
          (!!value.baseUrl.trim() && row.base_url !== value.baseUrl.trim()) ||
          row.models.length !== models.length || row.models.some((model, index) => model !== models[index]) ||
          (value.apiKey.trim() && !row.has_api_key)) {
        status.set("The Gateway reports different provider settings. Review the saved values before retrying.");
        return;
      }
      draft.set(null);
      status.set("Model provider saved.");
    });
  }

  function remove() {
    const row = selected();
    if (!row || !confirmDelete()) return;
    confirmDelete.set(false);
    return request(async () => {
      const result = await sdk.invoke("providers.delete", { name: row.name }) as { ok?: boolean } | null;
      if (result?.ok !== true) throw new Error("Delete unconfirmed");
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      const remaining = rows.find((item) => item.name === row.name) ?? null;
      selected.set(remaining);
      status.set(remaining ? "The Gateway still lists this model provider." : "Model provider deleted.");
    });
  }

  function testProvider() {
    const row = selected();
    const value = draft();
    if (!row || value) return;
    return request(async () => {
      const result = await sdk.invoke("providers.test", { name: row.name, config: {
        protocol: row.provider_type ?? "openai", models: row.models, enabled: row.enabled,
        timeout_seconds: row.timeout_seconds, max_tokens: row.max_tokens, temperature: row.temperature,
        ...(row.base_url ? { base_url: row.base_url } : {}),
      } }) as { success?: boolean; error?: string };
      if (!active()) return;
      if (result?.success !== true) throw new Error(result?.error ?? "Provider test failed");
      const [confirmed, rows] = await Promise.all([readProvider(row.name), readList()]);
      if (!active()) return;
      selected.set(confirmed);
      providers.set(rows);
      status.set(confirmed.verified ? "Connection test succeeded." : "The Gateway has not confirmed verification.");
    });
  }

  function refreshModels() {
    const row = selected();
    if (!row) return;
    return request(async () => {
      const result = await sdk.invoke("providers.modelsRefresh", { provider: row.name });
      if (!active()) return;
      const refreshed = PanelModel.providerModelRefresh(result, row.name) as {
        models: string[]; outcome: "live" | "stale" | "unavailable" | "failed"; error?: string;
      } | null;
      if (!refreshed) throw new Error("Model catalog response unavailable");
      catalog.set(refreshed.models);
      const messages = {
        live: "Provider model catalog refreshed.",
        stale: "Showing the last model catalog returned by this provider.",
        unavailable: "This provider uses manually configured models.",
        failed: refreshed.error ?? "Provider model catalog could not be refreshed.",
      };
      status.set(messages[refreshed.outcome]);
    });
  }

  function oauthAction(method: "providers.oauthLogin" | "providers.oauthLogout") {
    const row = selected();
    if (!row || !OAUTH_PROVIDERS.has(row.name.toLowerCase())) return;
    return request(async () => {
      await sdk.invoke(method, { provider: row.name });
      const result = await sdk.invoke("providers.oauthStatus", { provider: row.name }) as { connected?: boolean; provider?: string };
      if (!active()) return;
      oauth.set({ connected: result?.connected === true, provider: result?.provider });
      status.set(result.connected ? "OAuth connected." : "OAuth is not connected.");
    });
  }

  const directory = () => <View class="gap-2">
    <Button onPress={() => void list()} disabled={busy() || !!draft()}><Text>{providers() ? "Refresh model providers" : "Open model providers"}</Text></Button>
    <Button onPress={() => startDraft()} disabled={busy() || !!draft()}><Text>Add model provider</Text></Button>
    <If when={providers()?.length === 0}><Text>No configured providers.</Text></If>
    <Each of={providers() ?? []} key={(row) => row.name}>{(row) => <Button onPress={() => void open(row().name)} disabled={busy() || !!draft()}><Text>{row().name}{row().is_default ? " · Default" : ""}</Text></Button>}</Each>
  </View>;

  const detail = () => <View class="gap-2">
      <If when={props.wide() && (selected() || draft())}>
        <Button class="self-start" disabled={busy()} onPress={requestBack}><Text>{backLabel()}</Text></Button>
      </If>
      <If when={confirmDiscard()}>
        <View class="gap-2 rounded-(--radius) border border-border p-3">
          <Text>{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button onPress={() => confirmDiscard.set(false)}><Text>{label("Keep editing", "继续编辑")}</Text></Button>
            <Button onPress={closeDetail}><Text>{label("Discard changes", "丢弃更改")}</Text></Button>
          </View>
        </View>
      </If>
      <If when={selected()}>
        {(row) => <View class="gap-2">
          <Text class="text-lg text-foreground">{row().name}</Text>
          <Text>{row().provider_type ?? "Provider"} · {row().enabled ? "Enabled" : "Disabled"}</Text>
          <Text>{row().has_api_key ? "API key configured" : "No API key configured"}</Text>
          <Text>{row().verified ? "Verified" : "Connection test required"}</Text>
          <Text>{row().models.length > 0 ? row().models.join(", ") : "No models configured"}</Text>
          <If when={!draft()}>
            <Button disabled={busy()} onPress={() => startDraft(row())}><Text>Edit model provider</Text></Button>
            <Button disabled={busy()} onPress={() => void testProvider()}><Text>Test model provider connection</Text></Button>
            <Button disabled={busy()} onPress={() => void refreshModels()}><Text>Refresh provider model catalog</Text></Button>
            <If when={catalog().length > 0}><Text>Discovered models: {catalog().join(", ")}</Text></If>
            <Button disabled={busy() || confirmDelete()} onPress={() => confirmDelete.set(true)}><Text>Delete model provider</Text></Button>
            <If when={confirmDelete()}><View class="gap-2">
              <Text>{`Delete ${row().name}?`}</Text>
              <Button disabled={busy()} onPress={() => void remove()}><Text>Confirm provider deletion</Text></Button>
              <Button disabled={busy()} onPress={() => confirmDelete.set(false)}><Text>Cancel provider deletion</Text></Button>
            </View></If>
            <If when={OAUTH_PROVIDERS.has(row().name.toLowerCase())}>
              <Text>{oauth()?.connected ? `OAuth connected${oauth()?.provider ? ` · ${oauth()?.provider}` : ""}` : oauth() ? "OAuth disconnected" : "OAuth status unavailable"}</Text>
              <Button disabled={busy()} onPress={() => void oauthAction("providers.oauthLogin")}><Text>Connect OAuth provider</Text></Button>
              <Button disabled={busy() || oauth()?.connected !== true} onPress={() => void oauthAction("providers.oauthLogout")}><Text>Disconnect OAuth provider</Text></Button>
            </If>
          </If>
          <If when={row().is_default} else={<Button disabled={busy() || !row().verified} onPress={() => void setDefault(row().name)}><Text>Set default provider</Text></Button>}><Text>Default provider</Text></If>
        </View>}
      </If>
      <If when={draft()}>{(value) => <View class="gap-2 rounded-(--radius) border border-border p-2">
        <If when={!selected()}>
          <Button disabled={busy()} onPress={() => void loadPresets()}><Text>Browse provider presets</Text></Button>
          <If when={presets()}>{(rows) => <View class="gap-2">
            <Input accessibilityLabel="Filter provider presets" value={presetQuery()} onChange={({ value: input }) => presetQuery.set(input)} />
            <Each of={rows().filter((preset) => `${preset.display_name} ${preset.id}`.toLowerCase().includes(presetQuery().trim().toLowerCase()))}
              key={(preset) => preset.id}>{(preset) => <Button disabled={busy()} onPress={() => choosePreset(preset())}>
                <Text>{preset().display_name}</Text>
              </Button>}</Each>
          </View>}</If>
          <Input accessibilityLabel="Provider name" value={value().name} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, name: next }))} />
        </If>
        <Input accessibilityLabel="Provider protocol" value={value().protocol} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, protocol: next }))} />
        <Input accessibilityLabel="Provider models" value={value().models} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, models: next }))} />
        <Input accessibilityLabel="Provider base URL" value={value().baseUrl} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, baseUrl: next }))} />
        <Input accessibilityLabel="Provider API key" masked value={value().apiKey} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
        <If when={selected()?.has_api_key}><Text>An API key is stored. Leave blank to keep it.</Text></If>
        <Checkbox checked={value().enabled} disabled={busy()} onChange={({ checked }) => draft.update((d) => d && ({ ...d, enabled: checked }))}><Text>Provider enabled</Text></Checkbox>
        <Button disabled={busy()} onPress={() => void saveDraft()}><Text>Save model provider</Text></Button>
        <Button disabled={busy()} onPress={() => { draft.set(null); draftAtOpen = null; confirmDiscard.set(false); }}><Text>Cancel provider edit</Text></Button>
      </View>}</If>
    </View>;

  return <View class="gap-2">
    <ModelSettingsLayout chinese={props.chinese} wide={props.wide} detailOpen={() => !!(selected() || draft())}
      onBack={requestBack} backLabel={backLabel} backDisabled={busy} list={directory} detail={detail} />
    <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
  </View>;
}
