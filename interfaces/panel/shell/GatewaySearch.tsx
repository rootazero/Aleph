import { signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Provider = {
  name: string;
  base_url?: string;
  has_api_key?: boolean;
  verified?: boolean;
  engines?: string;
  engine_id?: string;
  provider_type?: string;
  timeout_seconds?: number;
  shares_search?: boolean;
};
type SearchConfig = {
  enabled: boolean;
  default_provider: string;
  max_results: number;
  timeout_seconds: number;
  pii_enabled: boolean;
  pii_scrub_email: boolean;
  pii_scrub_phone: boolean;
  pii_scrub_ssn: boolean;
  pii_scrub_credit_card: boolean;
  backends: Provider[];
};
type Preset = { name: string; label: string; defaultBaseUrl: string | null };
type ConfigOutcome = { success: boolean; reload_impact?: string };
type TestOutcome = { success: boolean; message: string };
const privacy = [
  ["pii_enabled", "Personal information filtering"],
  ["pii_scrub_email", "Email addresses"],
  ["pii_scrub_phone", "Phone numbers"],
  ["pii_scrub_ssn", "Social security numbers"],
  ["pii_scrub_credit_card", "Credit card numbers"],
] as const;

function boundedInteger(raw: string, maximum: number, name: string) {
  const number = Number(raw);
  if (!/^\d+$/.test(raw) || !Number.isSafeInteger(number) || number < 1 || number > maximum) {
    throw new Error(`${name} must be an integer between 1 and ${maximum}.`);
  }
  return number;
}

export function GatewaySearch(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const presets = PanelModel.searchPresets() as Preset[];
  const search = signal<SearchConfig | null>(null);
  const fetchRows = signal<Provider[]>([]);
  const maxResults = signal("");
  const searchTimeout = signal("");
  const editing = signal<{ provider: Provider; fetch: boolean; adding: boolean } | null>(null);
  const name = signal("");
  const baseUrl = signal("");
  const apiKey = signal("");
  const engineId = signal("");
  const engines = signal("");
  const fetchTimeout = signal("");
  const deleteName = signal<string | null>(null);
  const pending = signal(false);
  const readRequired = signal(false);
  const status = signal("");
  const error = signal("");
  const unavailable = () => pending() || readRequired();

  async function readSearch() {
    const config = await sdk.invoke("search_config.get") as SearchConfig;
    if (!sdk.active()) return;
    if (!Array.isArray(config.backends)) throw new Error("Invalid search configuration.");
    search.set(config);
    maxResults.set(String(config.max_results));
    searchTimeout.set(String(config.timeout_seconds));
  }

  async function readFetch() {
    const config = await sdk.invoke("fetch_config.get") as { backends: Provider[] };
    if (!sdk.active()) return;
    if (!Array.isArray(config.backends)) throw new Error("Invalid Fetch configuration.");
    fetchRows.set(config.backends);
  }

  async function perform(operation: () => Promise<void>, writing = false) {
    if (!sdk.active() || pending() || (writing && readRequired())) return;
    pending.set(true);
    status.set("");
    error.set("");
    try {
      await operation();
    } catch (failure) {
      if (!sdk.active()) return;
      if (writing && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        readRequired.set(true);
        error.set("The outcome is unknown. Refresh before retrying.");
      } else {
        error.set((failure as Error).message);
      }
    } finally {
      if (sdk.active()) pending.set(false);
    }
  }

  async function refresh() {
    await Promise.all([readSearch(), readFetch()]);
    if (sdk.active()) {
      readRequired.set(false);
      editing.set(null);
      deleteName.set(null);
      apiKey.set("");
    }
  }

  function edit(provider: Provider, fetch: boolean, adding = false) {
    name.set(provider.name);
    baseUrl.set(provider.base_url ?? "");
    apiKey.set("");
    engineId.set(provider.engine_id ?? "");
    engines.set(provider.engines ?? "");
    fetchTimeout.set(provider.timeout_seconds == null ? "" : String(provider.timeout_seconds));
    editing.set({ provider, fetch, adding });
    deleteName.set(null);
  }

  function editParams(draft: NonNullable<ReturnType<typeof editing>>) {
    const providerName = name().trim();
    if (!providerName) throw new Error("Provider name is required.");
    const existing = draft.fetch ? fetchRows() : search()?.backends ?? [];
    if (draft.adding && existing.some(row => row.name === providerName)) {
      throw new Error("That provider is already configured. Open its existing settings.");
    }
    const coreFields = {
      name: providerName,
      base_url: baseUrl().trim() || null,
      ...(apiKey().trim() ? { api_key: apiKey().trim() } : {}),
    };
    return draft.fetch ? {
      ...coreFields,
      provider_type: draft.provider.provider_type,
      timeout_seconds: fetchTimeout().trim()
        ? boundedInteger(fetchTimeout().trim(), Number.MAX_SAFE_INTEGER, "Fetch timeout") : null,
    } : {
      ...coreFields, engine_id: engineId().trim() || null, engines: engines().trim() || null,
    };
  }

  async function saveSearch(backends: object[], message: string) {
    const current = search();
    if (!current) return;
    const result = await sdk.invoke("search_config.update", {
      ...current,
      max_results: boundedInteger(maxResults().trim(), Number.MAX_SAFE_INTEGER, "Maximum results"),
      timeout_seconds: boundedInteger(searchTimeout().trim(), 300, "Search timeout"),
      backends,
      idempotency_key: newIdempotencyKey(),
    }) as ConfigOutcome;
    if (!sdk.active()) return;
    if (!result.success) throw new Error("Core did not confirm the save.");
    readRequired.set(true);
    await readSearch();
    if (!sdk.active()) return;
    readRequired.set(false);
    status.set(message + (result.reload_impact === "restart" ? " Restart the Gateway to apply it." : ""));
  }

  async function saveProvider() {
    const draft = editing();
    if (!draft || draft.provider.shares_search) return;
    const params = editParams(draft);
    if (draft.fetch) {
      await sdk.invoke("fetch_config.update", { backends: [params], idempotency_key: newIdempotencyKey() });
      if (!sdk.active()) return;
      readRequired.set(true);
      await readFetch();
      if (sdk.active()) {
        readRequired.set(false);
        status.set("Fetch provider saved.");
      }
    } else {
      await saveSearch([params], "Search provider saved.");
    }
    if (!sdk.active()) return;
    apiKey.set("");
    editing.set(null);
  }

  async function testProvider() {
    const draft = editing();
    if (!draft) return;
    const method = draft.fetch ? "fetch_config.test" : "search_config.test";
    const result = await sdk.invoke(method, { ...editParams(draft), idempotency_key: newIdempotencyKey() }) as TestOutcome;
    if (!sdk.active()) return;
    if (result.success) status.set(result.message);
    else error.set(result.message);
  }

  async function deleteProvider() {
    const providerName = deleteName();
    if (!providerName) return;
    await sdk.invoke("search_config.deleteBackend", { name: providerName, idempotency_key: newIdempotencyKey() });
    if (!sdk.active()) return;
    readRequired.set(true);
    await refresh();
    if (sdk.active()) status.set("Search provider removed.");
  }

  function setSearchField<K extends keyof SearchConfig>(field: K, value: SearchConfig[K]) {
    const current = search();
    if (current) search.set({ ...current, [field]: value });
  }

  function toggle(key: typeof privacy[number][0] | "enabled") {
    const current = search();
    if (current) setSearchField(key, !current[key]);
  }

  void perform(refresh);
  return (
    <View class="gap-3 border-b border-border pb-4">
      <Text class="text-lg font-semibold">Search providers</Text>
      <Button disabled={pending()} onPress={() => void perform(refresh)}><Text>Refresh Search and Fetch</Text></Button>
      <If when={search()}>{current => (
        <View class="gap-2">
          <Button disabled={unavailable()} onPress={() => toggle("enabled")}><Text>{current().enabled ? "Disable search" : "Enable search"}</Text></Button>
          <Input accessibilityLabel="Default search provider" value={current().default_provider} disabled={unavailable()} onChange={({ value }) => setSearchField("default_provider", value)} />
          <Input accessibilityLabel="Maximum search results" value={maxResults()} disabled={unavailable()} onChange={({ value }) => maxResults.set(value)} />
          <Input accessibilityLabel="Search timeout (seconds)" value={searchTimeout()} disabled={unavailable()} onChange={({ value }) => searchTimeout.set(value)} />
          <Each of={privacy}>{field => (
            <Button disabled={unavailable()} onPress={() => toggle(field()[0])}><Text>{field()[1]} {current()[field()[0]] ? "enabled" : "disabled"}</Text></Button>
          )}</Each>
          <Button disabled={unavailable()} onPress={() => void perform(() => saveSearch([], "Search configuration saved."), true)}><Text>Save search configuration</Text></Button>
          <Each of={current().backends} key={row => row.name}>{row => (
            <Button disabled={unavailable()} onPress={() => edit(row(), false)}><Text>{row().name}{row().verified ? " · Verified" : ""}</Text></Button>
          )}</Each>
          <Each of={presets.filter(preset => !current().backends.some(row => row.name === preset.name))} key={preset => preset.name}>{preset => (
            <Button disabled={unavailable()} onPress={() => edit({ name: preset().name, base_url: preset().defaultBaseUrl ?? undefined }, false, true)}><Text>Add {preset().label}</Text></Button>
          )}</Each>
          <Button disabled={unavailable()} onPress={() => edit({ name: "" }, false, true)}><Text>Add custom search provider</Text></Button>
        </View>
      )}</If>
      <Text class="text-lg font-semibold">URL Fetch providers</Text>
      <Each of={fetchRows()} key={row => row.name}>{row => (
        <Button accessibilityLabel={`Edit Fetch provider ${row().name}`} disabled={unavailable()} onPress={() => edit(row(), true)}><Text>{row().name}{row().verified ? " · Verified" : ""}</Text></Button>
      )}</Each>
      <If when={!fetchRows().some(row => row.name === "crawl4ai")}>
        <Button disabled={unavailable()} onPress={() => edit({ name: "crawl4ai", provider_type: "crawl4ai" }, true, true)}><Text>Add Crawl4AI</Text></Button>
      </If>
      <If when={editing()}>{draft => (
        <View class="gap-2 border border-border p-3">
          <Text class="font-semibold">{draft().provider.name || "Custom search provider"}</Text>
          <If when={!draft().provider.name}>
            <Input accessibilityLabel="Provider name" value={name()} disabled={unavailable()} onChange={({ value }) => name.set(value)} />
          </If>
          <If when={draft().provider.shares_search}><Text>Firecrawl uses the credentials from Search settings.</Text></If>
          <If when={!draft().provider.shares_search}>
            <Input accessibilityLabel={draft().fetch ? "Fetch base URL" : "Search base URL"} value={baseUrl()} disabled={unavailable()} onChange={({ value }) => baseUrl.set(value)} />
            <Input accessibilityLabel="Provider API key" placeholder={draft().provider.has_api_key ? "Stored key" : undefined} masked value={apiKey()} disabled={unavailable()} onChange={({ value }) => apiKey.set(value)} />
            <If when={draft().fetch}>
              <Input accessibilityLabel="Fetch timeout (seconds)" value={fetchTimeout()} disabled={unavailable()} onChange={({ value }) => fetchTimeout.set(value)} />
            </If>
            <If when={!draft().fetch && draft().provider.name === "google"}>
              <Input accessibilityLabel="Google engine ID" value={engineId()} disabled={unavailable()} onChange={({ value }) => engineId.set(value)} />
            </If>
            <If when={!draft().fetch && draft().provider.name === "searxng"}>
              <Input accessibilityLabel="SearXNG engines" value={engines()} disabled={unavailable()} onChange={({ value }) => engines.set(value)} />
            </If>
            <Button disabled={unavailable()} onPress={() => void perform(saveProvider, true)}><Text>{draft().fetch ? "Save Fetch provider" : "Save search provider"}</Text></Button>
          </If>
          <Button disabled={unavailable()} onPress={() => void perform(testProvider, true)}><Text>Test provider</Text></Button>
          <If when={!draft().fetch && !draft().adding}>
            <Button disabled={unavailable()} onPress={() => deleteName.set(draft().provider.name)}><Text>Remove search provider</Text></Button>
          </If>
          <Button disabled={pending()} onPress={() => { editing.set(null); deleteName.set(null); apiKey.set(""); }}><Text>Close provider editor</Text></Button>
          <If when={deleteName()}>
            <Button disabled={unavailable()} onPress={() => void perform(deleteProvider, true)}><Text>Confirm removal</Text></Button>
            <Button disabled={pending()} onPress={() => deleteName.set(null)}><Text>Cancel removal</Text></Button>
          </If>
        </View>
      )}</If>
      <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
      <If when={error()}><Text class="text-destructive" accessibilityLiveRegion="polite">{error()}</Text></If>
    </View>
  );
}
