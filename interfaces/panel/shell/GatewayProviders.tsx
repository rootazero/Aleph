import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type Provider = {
  name: string;
  models: string[];
  protocol?: string;
  base_url?: string;
  provider_type?: string;
  enabled: boolean;
  is_default: boolean;
  verified: boolean;
  has_api_key: boolean;
};
type Draft = { name: string; protocol: string; models: string; baseUrl: string; apiKey: string; enabled: boolean };
const emptyDraft = (): Draft => ({ name: "", protocol: "openai", models: "", baseUrl: "", apiKey: "", enabled: true });
const OAUTH_PROVIDERS = new Set(["codex", "chatgpt"]);

export function GatewayProviders(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const providers = signal<Provider[] | null>(null);
  const selected = signal<Provider | null>(null);
  const draft = signal<Draft | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  const catalog = signal<string[]>([]);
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
        : "The Gateway could not confirm the provider information. Reload the directory to check its current state.");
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

  function startDraft(row?: Provider) {
    draft.set(row ? { name: row.name, protocol: row.protocol ?? "openai", models: row.models.join(", "),
      baseUrl: row.base_url ?? "", apiKey: "", enabled: row.enabled } : emptyDraft());
    status.set(null);
  }

  function saveDraft() {
    return request(async () => {
      const value = draft();
      if (!value) return;
      const name = value.name.trim();
      const models = value.models.split(",").map((model) => model.trim()).filter(Boolean);
      if (!name || models.length === 0) throw new Error("Provider name and at least one model are required");
      const config: Record<string, unknown> = {
        protocol: value.protocol, models, enabled: value.enabled,
        ...(value.baseUrl.trim() ? { base_url: value.baseUrl.trim() } : {}),
        ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
      };
      const editing = selected();
      if (editing) {
        await sdk.invoke("providers.update", { name: editing.name, config });
      } else {
        await sdk.invoke("providers.create", { name, config });
      }
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      draft.set(null);
      status.set("Model provider saved.");
    });
  }

  function remove() {
    const row = selected();
    if (!row) return;
    return request(async () => {
      const result = await sdk.invoke("providers.delete", { name: row.name }) as { success?: boolean } | null;
      if (result?.success !== true) throw new Error("Delete unconfirmed");
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      selected.set(null);
      status.set("Model provider deleted.");
    });
  }

  function testProvider() {
    const row = selected();
    const value = draft();
    if (!row || value) return;
    return request(async () => {
      const result = await sdk.invoke("providers.test", { name: row.name, config: {
        protocol: row.protocol ?? "openai", models: row.models, enabled: row.enabled,
        ...(row.base_url ? { base_url: row.base_url } : {}),
      } }) as { success?: boolean; error?: string };
      if (!active()) return;
      if (result?.success !== true) throw new Error(result?.error ?? "Provider test failed");
      const confirmed = await readProvider(row.name);
      if (!active()) return;
      selected.set(confirmed);
      providers.set(await readList());
      status.set("Connection test succeeded.");
    });
  }

  function refreshModels() {
    const row = selected();
    if (!row) return;
    return request(async () => {
      const result = await sdk.invoke("providers.modelsRefresh", { provider: row.name }) as {
        providers?: { provider: string; models?: string[]; ok?: boolean; stale?: boolean; error?: string }[];
      };
      const refreshed = result?.providers?.find((item) => item.provider === row.name);
      if (!refreshed) throw new Error("Model catalog response unavailable");
      if (!active()) return;
      catalog.set(refreshed.models ?? []);
      status.set(refreshed.ok ? refreshed.stale ? "Provider model catalog refreshed from the last known directory." : "Provider model catalog refreshed."
        : refreshed.error ?? "Provider model catalog could not be refreshed.");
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

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Model providers</Text>
      <If when={selected()} else={
        <View class="gap-2">
          <Button onPress={() => void list()} disabled={busy()}><Text>{providers() ? "Refresh model providers" : "Open model providers"}</Text></Button>
          <Button onPress={() => startDraft()} disabled={busy()}><Text>Add model provider</Text></Button>
          <If when={draft()}>{(value) => <View class="gap-2 rounded-(--radius) border border-border p-2">
            <Input accessibilityLabel="Provider name" value={value().name} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, name: next }))} />
            <Input accessibilityLabel="Provider protocol" value={value().protocol} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, protocol: next }))} />
            <Input accessibilityLabel="Provider models" value={value().models} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, models: next }))} />
            <Input accessibilityLabel="Provider base URL" value={value().baseUrl} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, baseUrl: next }))} />
            <Input accessibilityLabel="Provider API key" value={value().apiKey} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
            <Text>{selected()?.has_api_key ? "An API key is stored. Leave blank to keep it." : "No API key is stored."}</Text>
            <Checkbox checked={value().enabled} onChange={({ checked }) => draft.update((d) => d && ({ ...d, enabled: checked }))}><Text>Provider enabled</Text></Checkbox>
            <Button disabled={busy()} onPress={() => void saveDraft()}><Text>Save model provider</Text></Button>
            <Button disabled={busy()} onPress={() => draft.set(null)}><Text>Cancel provider edit</Text></Button>
          </View>}</If>
          <If when={providers()?.length === 0}><Text>No configured providers.</Text></If>
          <Each of={providers() ?? []} key={(row) => row.name}>{(row) => <Button onPress={() => void open(row().name)} disabled={busy()}><Text>{row().name}{row().is_default ? " · Default" : ""}</Text></Button>}</Each>
        </View>
      }>
        {(row) => <View class="gap-2">
          <Button disabled={busy()} onPress={() => { selected.set(null); draft.set(null); status.set(null); }}><Text>Back to model providers</Text></Button>
          <Text class="text-lg text-foreground">{row().name}</Text>
          <Text>{row().protocol ?? row().provider_type ?? "Provider"} · {row().enabled ? "Enabled" : "Disabled"}</Text>
          <Text>{row().has_api_key ? "API key configured" : "No API key configured"}</Text>
          <Text>{row().verified ? "Verified" : "Connection test required"}</Text>
          <Text>{row().models.length > 0 ? row().models.join(", ") : "No models configured"}</Text>
          <If when={draft()}>{(value) => <View class="gap-2">
            <Input accessibilityLabel="Provider models" value={value().models} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, models: next }))} />
            <Input accessibilityLabel="Provider protocol" value={value().protocol} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, protocol: next }))} />
            <Input accessibilityLabel="Provider base URL" value={value().baseUrl} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, baseUrl: next }))} />
            <Input accessibilityLabel="Provider API key" value={value().apiKey} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
            <Text>{row().has_api_key ? "An API key is stored. Leave blank to keep it." : "No API key is stored."}</Text>
            <Checkbox checked={value().enabled} onChange={({ checked }) => draft.update((d) => d && ({ ...d, enabled: checked }))}><Text>Provider enabled</Text></Checkbox>
            <Button disabled={busy()} onPress={() => void saveDraft()}><Text>Save model provider</Text></Button>
            <Button disabled={busy()} onPress={() => draft.set(null)}><Text>Cancel provider edit</Text></Button>
          </View>}</If>
          <If when={!draft()}>
            <Button disabled={busy()} onPress={() => startDraft(row())}><Text>Edit model provider</Text></Button>
            <Button disabled={busy()} onPress={() => void testProvider()}><Text>Test model provider connection</Text></Button>
            <Button disabled={busy()} onPress={() => void refreshModels()}><Text>Refresh provider model catalog</Text></Button>
            <If when={catalog().length > 0}><Text>Discovered models: {catalog().join(", ")}</Text></If>
            <Button disabled={busy()} onPress={() => void remove()}><Text>Delete model provider</Text></Button>
            <If when={OAUTH_PROVIDERS.has(row().name.toLowerCase())}>
              <Text>{oauth()?.connected ? `OAuth connected${oauth()?.provider ? ` · ${oauth()?.provider}` : ""}` : oauth() ? "OAuth disconnected" : "OAuth status unavailable"}</Text>
              <Button disabled={busy()} onPress={() => void oauthAction("providers.oauthLogin")}><Text>Connect OAuth provider</Text></Button>
              <Button disabled={busy() || oauth()?.connected !== true} onPress={() => void oauthAction("providers.oauthLogout")}><Text>Disconnect OAuth provider</Text></Button>
            </If>
          </If>
          <If when={row().is_default} else={<Button disabled={busy() || !row().verified} onPress={() => void setDefault(row().name)}><Text>Set default provider</Text></Button>}><Text>Default provider</Text></If>
        </View>}
      </If>
      <If when={status()}><Text>{status()}</Text></If>
    </View>
  );
}
