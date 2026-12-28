import { MessageError, resolveMessage, type MessageRef, type Translator } from "../i18n";
import { cleanup, openUrl, signal, Text, View, type ViewRef } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  AddProviderRow, ModelSettingsField, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow,
  ProviderPresetPicker, ProviderSectionTitle, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import { ModelPolicySettings } from "./ModelPolicySettings";
import { ProviderModelOverrides, modelDefinitions, type ModelOverride } from "./ProviderModelOverrides";
import { PanelAction, PanelCheck, PanelDialog, PanelEmpty, PanelInput, PanelPopover, PanelRow, PanelStatus } from "../ui";
import { RpcError, type PanelSdk } from "./sdk";

const advancedFields = [
  ["timeout_seconds", (t: Translator) => t("providers.panel.providers_timeout_s"), Number.MAX_SAFE_INTEGER],
  ["max_tokens", (t: Translator) => t("providers.panel.providers_max_tokens"), 0xffffffff],
  ["temperature", (t: Translator) => t("providers.panel.providers_temperature"), null],
  ["context_window", (t: Translator) => t("providers.panel.providers_context_window"), 0xffffffff],
  ["top_p", (t: Translator) => t("providers.panel.providers_top_p"), null],
  ["top_k", (t: Translator) => t("providers.panel.providers_top_k"), 0xffffffff],
] as const;

type AdvancedKey = typeof advancedFields[number][0];
type Provider = Partial<Record<AdvancedKey, number>> & {
  name: string;
  models: string[];
  provider_type?: string;
  base_url?: string;
  color?: string;
  model_defs?: ModelOverride[];
  aliases?: string[];
  enabled: boolean;
  is_default: boolean;
  verified: boolean;
  has_api_key: boolean;
};
type Draft = {
  name: string; protocol: string; models: string[]; baseUrl: string; apiKey: string; enabled: boolean;
  advanced: Partial<Record<AdvancedKey, string>>; overrides?: ModelOverride[];
};
type RateCard = {
  input_per_mtok?: number;
  output_per_mtok?: number;
  cache_read_per_mtok?: number;
  cache_creation_per_mtok?: number;
  reasoning_per_mtok?: number;
  basis: "direct" | "configured" | "vendor_inferred";
};
type RosterModel = {
  id: string;
  cost?: RateCard;
  cost_tiers?: { min_input_tokens: number; rates: RateCard }[];
};
export type Preset = {
  id: string; display_name: string; default_model: string; base_url: string; protocol: string;
  color?: string; aliases?: string[]; models?: string[]; roster?: RosterModel[];
  homepage?: string; signup_url?: string; notes?: string; endpoint?: string; discoverable?: boolean;
  auth_kind?: "api_key" | "oauth";
};
type OAuthStatus = { connected: boolean; expires_in_seconds?: number; error?: string };

const protocols = [
  ["openai", "OpenAI Compatible"], ["openai-responses", "OpenAI Responses"], ["anthropic", "Anthropic"],
  ["gemini", "Google Gemini"], ["ollama", "Ollama"], ["codex", "OpenAI Codex"],
] as const;
const emptyDraft = (): Draft => ({ name: "", protocol: "openai", models: [], baseUrl: "", apiKey: "", enabled: true, advanced: {} });

function providerDraft(row: Provider): Draft {
  return { name: row.name, protocol: row.provider_type ?? "openai", models: row.models,
    baseUrl: row.base_url ?? "", apiKey: "", enabled: row.enabled,
    advanced: Object.fromEntries(advancedFields.map(([key]) => [key, String(row[key] ?? "")])) };
}

function ProviderProtocolPicker(props: { protocol: string; t: Translator; disabled: boolean; select: (protocol: string) => void }) {
  const open = signal(false);
  let trigger: ViewRef | undefined;
  const current = () => protocols.find(([protocol]) => protocol === props.protocol)?.[1] ?? props.protocol;
  return <View class="gap-1">
    <Text class="text-sm text-foreground">{props.t("providers.panel.providers_protocol")}</Text>
    <PanelPopover selector returnFocus={() => trigger} open={open()} setOpen={next => open.set(next)} class="w-64"
      trigger={<PanelAction ref={node => { trigger = node; }} label={`${current()} ▾`} accessibilityLabel={props.t("providers.panel.providers_choose_provider_protocol")}
        disabled={props.disabled} />}>
      <Each of={protocols} key={([protocol]) => protocol}>{(option) => <PanelAction tone="quiet" label={option()[1]}
        accessibilityLabel={props.t("providers.panel.providers_use_value1_protocol", { value1: String(option()[1]) })}
        selected={props.protocol === option()[0]} disabled={props.disabled}
        onPress={() => { props.select(option()[0]); open.set(false); }} />}</Each>
    </PanelPopover>
  </View>;
}

export function GatewayProviders(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const providers = signal<Provider[] | null>(null);
  const selected = signal<Provider | null>(null);
  const detailOpen = signal(false);
  const draft = signal<Draft | null>(null);
  let original: Draft | null = null;
  const dirty = () => draft() !== original;
  const discard = signal<(() => void) | null>(null);
  const busy = signal<"read" | "save" | "test" | "oauth" | "other" | null>(null);
  type ProviderNotice = { text: string | MessageRef | (() => MessageRef); error?: boolean; detail?: string };
  const status = signal<ProviderNotice | null>(null);
  const noticeText = ({ text, detail }: ProviderNotice) => {
    const message = resolveMessage(t, typeof text === "function" ? text() : text);
    return detail ? `${message} · ${detail}` : message;
  };
  const catalog = signal<string[]>([]);
  const presets = signal<Preset[] | null>(null);
  const catalogUnavailable = signal(false);
  const browse = signal(false);
  const presetTarget = signal<Preset | null>(null);
  const confirmDelete = signal(false);
  const oauthTarget = signal<Preset | null>(null);
  const oauth = signal<OAuthStatus | null>(null);
  const modelInput = signal("");
  let loaded = false;
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  const t = props.t;
  const backLabel = () => t("providers.panel.providers_back_to_model_providers");
  const locked = () => !!busy() || !!discard();
  const presetMatches = (preset: Preset, name: string) => preset.id === name || preset.aliases?.includes(name);
  const presetFor = (name: string) => presets()?.find((preset) => presetMatches(preset, name));
  const configured = (preset: Preset) => providers()?.find((row) => presetMatches(preset, row.name));
  const presetInfo = () => presetTarget() ?? presetFor(selected()?.name ?? "");
  const oauthEntries = () => (presets() ?? []).filter((preset) => preset.auth_kind === "oauth");
  const accountFor = (row: Provider) => {
    const preset = presetFor(row.name);
    if (preset?.auth_kind === "oauth") return preset;
    return row.provider_type === "codex" ? {
      id: row.name, display_name: row.name, default_model: row.models[0] ?? "", base_url: "", protocol: "codex",
    } : null;
  };
  const oauthExpiry = () => {
    const seconds = oauth()?.expires_in_seconds;
    if (seconds === undefined || seconds <= 0) return "";
    const minutes = Math.ceil(seconds / 60);
    const hours = Math.floor(minutes / 60);
    const remaining = minutes % 60;
    return hours ? t("providers.panel.providers_expires_in_hours_h_remaining_m", { hours: String(hours), remaining: String(remaining) })
      : t("providers.panel.providers_expires_in_minutes_m", { minutes: String(minutes) });
  };
  const report = (text: string | MessageRef, error = false) => status.set({ text, error });

  async function readList() {
    const list = await sdk.invoke("providers.list") as { providers?: Provider[] } | null;
    if (!Array.isArray(list?.providers)) throw new MessageError(t, { key: "providers.panel.providers_provider_directory_unavailable", args: undefined });
    return list.providers;
  }

  async function readProvider(name: string) {
    const result = await sdk.invoke("providers.get", { name }) as { provider?: Provider } | null;
    const row = result?.provider;
    if (row?.name !== name || !Array.isArray(row.models)) throw new MessageError(t, { key: "providers.panel.providers_provider_detail_unavailable", args: undefined });
    return row;
  }

  async function request(kind: NonNullable<ReturnType<typeof busy>>, action: () => Promise<void>) {
    if (locked() || !active()) return;
    busy.set(kind);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (!active()) return;
      report(error instanceof RpcError && error.code === -32000
        ? ({ key: "providers.panel.providers_provider_settings_require_administrator_permission", args: undefined } as const)
        : error instanceof MessageError ? error.ref : error instanceof Error ? error.message : ({ key: "providers.panel.providers_the_gateway_could_not_confirm_the_provider_operation", args: undefined } as const), true);
    } finally {
      if (active()) busy.set(null);
    }
  }

  function setDraft(value: Draft | null) {
    original = value;
    draft.set(value);
    modelInput.set("");
  }

  function closeDetail() {
    detailOpen.set(false);
    selected.set(null);
    oauthTarget.set(null);
    presetTarget.set(null);
    setDraft(null);
    confirmDelete.set(false);
    catalog.set([]);
    status.set(null);
  }

  function navigate(action: () => void) {
    if (locked()) return;
    if (dirty() || modelInput().trim()) discard.set(action);
    else action();
  }

  function selectRow(row: Provider | null, account: Preset | null, openDetail: boolean) {
    selected.set(row);
    oauthTarget.set(account);
    presetTarget.set(null);
    detailOpen.set(openDetail);
    setDraft(row ? providerDraft(row) : null);
    catalog.set([]);
    confirmDelete.set(false);
    oauth.set(null);
  }

  async function readOAuth(account: Preset) {
    try {
      const result = await sdk.invoke("providers.oauthStatus", { provider: account.id }) as OAuthStatus | null;
      if (active()) oauth.set(result && typeof result.connected === "boolean" ? result : null);
    } catch {
      if (active()) oauth.set(null);
    }
  }

  function open(row: Provider | undefined, account: Preset | null = null) {
    navigate(() => void request("read", async () => {
      const current = row ? await readProvider(row.name) : null;
      if (!active()) return;
      selectRow(current, account, true);
      if (account) await readOAuth(account);
    }));
  }

  async function readCatalog() {
    try {
      const response = await sdk.invoke("providers.catalog", { view: "all" });
      const items = (response as { items?: Preset[] } | null)?.items;
      if (!Array.isArray(items)) throw new Error("Invalid provider catalog");
      if (active()) { presets.set(items); catalogUnavailable.set(false); }
    } catch {
      if (active()) catalogUnavailable.set(true);
    }
  }

  function list() {
    return request("read", async () => {
      const [rows] = await Promise.all([readList(), readCatalog()]);
      if (!active()) return;
      providers.set(rows);
      if (!loaded && !rows.length) browse.set(true);
      if (!loaded && props.wide() && rows.length) {
        const row = rows.find((item) => item.is_default) ?? rows.find((item) => item.enabled) ?? rows[0];
        const account = accountFor(row);
        selectRow(row, account, false);
        if (account) await readOAuth(account);
      } else if (selected()) {
        const row = rows.find((item) => item.name === selected()?.name);
        if (!row) closeDetail();
        else { selected.set(row); setDraft(providerDraft(row)); }
      }
      loaded = true;
    });
  }

  function startDraft(preset: Preset | null) {
    navigate(() => {
      closeDetail();
      presetTarget.set(preset);
      const value = emptyDraft();
      setDraft(preset ? { ...value, name: preset.id, protocol: preset.protocol,
        models: preset.default_model ? [preset.default_model] : [], baseUrl: preset.base_url } : value);
      detailOpen.set(true);
      if (preset) browse.set(false);
    });
  }

  function patch(patch: Partial<Draft>) {
    draft.update((value) => value && ({ ...value, ...patch }));
  }

  function addModel(model: string) {
    const value = draft();
    const id = model.trim();
    if (value && id && !value.models.includes(id)) patch({ models: [...value.models, id] });
    modelInput.set("");
  }

  function buildConfig(value: Draft, row: Provider | null) {
    if (!value.name.trim()) throw new MessageError(t, { key: "providers.panel.providers_provider_name_is_required", args: undefined });
    const pending = modelInput().trim();
    const models = pending && !value.models.includes(pending) ? [...value.models, pending] : value.models;
    if (!models.length) throw new MessageError(t, { key: "providers.panel.providers_at_least_one_model_is_required", args: undefined });
    const limits: Partial<Record<AdvancedKey, number>> = {};
    for (const [key, label, max] of advancedFields) {
      const raw = value.advanced[key]?.trim();
      if (!raw) continue;
      const number = Number(raw);
      if (!Number.isFinite(number) || number < 0 || (max !== null && (!Number.isSafeInteger(number) || number < 1 || number > max)) || (key === "top_p" && number > 1)) {
        status.set({ error: true, text: () => ({ key: "providers.panel.invalid_field", args: { field: label(t) } }) });
        return null;
      }
      limits[key] = number;
    }
    const clearSampling = (["top_p", "top_k"] as const).filter((key) => row?.[key] != null && limits[key] === undefined);
    return { protocol: value.protocol, models, enabled: value.enabled, color: row?.color ?? presetInfo()?.color, ...limits,
      clear_sampling: clearSampling.length ? clearSampling : undefined,
      base_url: value.baseUrl.trim() || undefined, api_key: value.apiKey.trim() || undefined,
      model_defs: value.overrides && modelDefinitions(value.overrides, t) };
  }

  function saveDraft() {
    return request("save", async () => {
      const value = draft();
      if (!value) return;
      const editing = selected();
      const name = editing?.name ?? value.name.trim();
      const config = buildConfig(value, editing);
      if (!config) return;
      const receipt = await sdk.invoke(editing ? "providers.update" : "providers.create", { name, config }) as { ok?: boolean } | null;
      if (receipt?.ok !== true) throw new MessageError(t, { key: "providers.panel.providers_provider_write_unconfirmed", args: undefined });
      const [rows, row] = await Promise.all([readList(), readProvider(name), readCatalog()]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      presetTarget.set(null);
      const overridesMatch = config.model_defs === undefined || (row.model_defs?.length ?? 0) === config.model_defs.length &&
        config.model_defs.every((expected) => {
          const saved = row.model_defs?.find((item) => item.id === expected.id);
          return saved && saved.name === expected.name && saved.base_url === expected.base_url &&
            saved.context_window === expected.context_window && saved.max_output_tokens === expected.max_output_tokens &&
            saved.reasoning === expected.reasoning && saved.input?.text === expected.input?.text && saved.input?.image === expected.input?.image &&
            saved.cost?.input === expected.cost?.input && saved.cost?.output === expected.cost?.output;
        });
      if (!rows.some((item) => item.name === name) || row.enabled !== value.enabled ||
          row.provider_type?.toLowerCase() !== config.protocol.toLowerCase() ||
          (!!config.base_url && row.base_url !== config.base_url) ||
          row.models.length !== config.models.length || row.models.some((model, index) => model !== config.models[index]) ||
          (config.api_key && !row.has_api_key) ||
          advancedFields.some(([key]) => config[key] !== undefined && Math.abs((row[key] ?? -1) - config[key]!) > 0.000001) ||
          config.clear_sampling?.some((key) => row[key] != null) || !overridesMatch) {
        report(({ key: "providers.panel.providers_the_gateway_reports_different_provider_settings_review_the", args: undefined } as const), true);
        return;
      }
      setDraft(providerDraft(row));
      report(({ key: "providers.panel.providers_model_provider_saved", args: undefined } as const));
    });
  }

  function setDefault(name: string) {
    return request("other", async () => {
      const changed = await sdk.invoke("providers.setDefault", { name }) as { ok?: unknown } | null;
      if (changed?.ok !== true) throw new MessageError(t, { key: "providers.panel.providers_default_update_unavailable", args: undefined });
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      setDraft(providerDraft(row));
      const confirmed = row.is_default && rows.some((item) => item.name === name && item.is_default);
      report(confirmed ? ({ key: "providers.panel.providers_default_provider_saved", args: undefined } as const)
        : ({ key: "providers.panel.providers_the_gateway_reports_a_different_default_provider", args: undefined } as const), !confirmed);
    });
  }

  function remove(row: Provider) {
    confirmDelete.set(false);
    return request("other", async () => {
      const result = await sdk.invoke("providers.delete", { name: row.name }) as { ok?: boolean } | null;
      if (result?.ok !== true) throw new MessageError(t, { key: "providers.panel.providers_delete_unconfirmed", args: undefined });
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      const remains = rows.some((item) => item.name === row.name);
      if (!remains) closeDetail();
      report(remains ? ({ key: "providers.panel.providers_the_gateway_still_lists_this_model_provider", args: undefined } as const)
        : ({ key: "providers.panel.providers_model_provider_deleted", args: undefined } as const), remains);
    });
  }

  function testProvider() {
    return request("test", async () => {
      const row = selected();
      const value = draft();
      if (!value) return;
      const config = buildConfig(value, row);
      if (!config) return;
      const result = await sdk.invoke("providers.test", { name: row?.name, config }) as { success?: boolean; error?: string } | null;
      if (!active()) return;
      if (result?.success !== true) {
        status.set({ error: true, text: { key: "providers.panel.providers_connection_failed", args: undefined }, detail: result?.error });
        return;
      }
      if (row) {
        const [confirmed, rows] = await Promise.all([readProvider(row.name), readList()]);
        if (!active()) return;
        selected.set(confirmed);
        providers.set(rows);
      }
      report(({ key: "providers.panel.providers_connection_successful", args: undefined } as const));
    });
  }

  function refreshModels(row: Provider) {
    return request("other", async () => {
      const result = await sdk.invoke("providers.modelsRefresh", { provider: row.name });
      if (!active()) return;
      const refreshed = PanelModel.providerModelRefresh(result, row.name) as {
        models: string[]; outcome: "live" | "stale" | "unavailable" | "failed"; error?: string;
      } | null;
      if (!refreshed) throw new MessageError(t, { key: "providers.panel.providers_model_catalog_response_unavailable", args: undefined });
      catalog.set(refreshed.models);
      const messages = {
        live: ({ key: "providers.panel.providers_provider_model_catalog_refreshed", args: undefined } as const),
        stale: ({ key: "providers.panel.providers_showing_the_last_model_catalog_returned_by_this", args: undefined } as const),
        unavailable: ({ key: "providers.panel.providers_this_provider_uses_manually_configured_models", args: undefined } as const),
        failed: refreshed.error ?? ({ key: "providers.panel.providers_provider_model_catalog_could_not_be_refreshed", args: undefined } as const),
      };
      report(messages[refreshed.outcome], refreshed.outcome === "failed");
    });
  }

  function oauthAction(account: Preset, disconnect: boolean) {
    return request("oauth", async () => {
      await sdk.invoke(disconnect ? "providers.oauthLogout" : "providers.oauthLogin", { provider: account.id });
      const [rows] = await Promise.all([readList(), readOAuth(account)]);
      if (!active()) return;
      providers.set(rows);
      const row = rows.find((item) => presetMatches(account, item.name)) ?? null;
      selected.set(row);
      setDraft(row ? providerDraft(row) : null);
      const result = oauth();
      if (!result || result.error || result.connected === disconnect) {
        report(result?.error ?? ({ key: "providers.panel.providers_the_gateway_could_not_confirm_the_subscription_action", args: undefined } as const), true);
      }
    });
  }

  function vendorLink(url: string, label: string) {
    if (!/^https?:\/\/[^\s\\/]/i.test(url)) return null;
    return <PanelAction label={label} onPress={() => void openUrl(url).then(({ opened }) => {
      if (active() && !opened) report(({ key: "providers.panel.providers_could_not_open_vendor_link", args: undefined } as const), true);
    }, () => { if (active()) report(({ key: "providers.panel.providers_could_not_open_vendor_link", args: undefined } as const), true); })} />;
  }

  function offer(query: string) {
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const search = (entry: Preset) => {
      const row = configured(entry);
      return [entry.id, entry.display_name, entry.default_model, ...(entry.aliases ?? []),
        ...(entry.models ?? []), ...(entry.roster ?? []).map((model) => model.id),
        row?.name, ...(row?.aliases ?? []), ...(row?.models ?? [])].join(" ").toLowerCase();
    };
    return (presets() ?? []).filter((entry) => {
      if (entry.auth_kind === "oauth" || entry.protocol === "moa") return false;
      const fields = search(entry);
      return terms.every((term) => fields.includes(term));
    });
  }

  const defaultBadge = (row: Provider | undefined) => row?.is_default ? t("providers.panel.embedding_providers_default") : undefined;
  const verifiedBadge = (row: Provider | undefined) => row?.verified ? t("providers.panel.embedding_providers_verified") : undefined;
  const pendingModel = () => !!modelInput().trim();
  const requestBack = () => navigate(closeDetail);

  void list();
  const policyOpen = signal(false);
  const directory = () => <View class="gap-4">
    <PanelAction label={t.locale() === "zh-Hans" ? "模型策略" : "Model policy"} disabled={locked() || !providers()} onPress={() => navigate(() => policyOpen.set(true))} />
    <If when={catalogUnavailable()}><Text class="text-sm text-muted-foreground">{t("providers.panel.providers_provider_presets_are_unavailable")}</Text></If>
    <If when={!providers() && busy()}><Text class="text-sm text-muted-foreground">{t("providers.panel.providers_loading_model_providers")}</Text></If>
    <ProviderPresetPicker expanded={browse()} disabled={locked()} title={t("providers.panel.providers_browse_provider_presets")}
      filterLabel={t("providers.panel.providers_filter_provider_presets")} emptyLabel={t("providers.panel.providers_no_matching_provider_presets")}
      offer={offer} identify={(entry) => entry.id} toggle={() => browse.set(!browse())}
      select={(entry) => { const row = configured(entry); if (row) open(row); else startDraft(entry); }}
      render={(entry, choose, highlighted) => <ProviderDirectoryRow title={entry().display_name} subtitle={entry().default_model || entry().notes || entry().base_url}
        color={entry().color} badge={configured(entry()) ? t("providers.panel.generation_configured") : undefined}
        defaultBadge={defaultBadge(configured(entry()))} verifiedBadge={verifiedBadge(configured(entry()))}
        selected={highlighted()} disabled={locked() || !providers()} onPress={choose} />} />
    <If when={oauthEntries().length > 0}>
      <ProviderSectionTitle>{t("providers.panel.providers_subscription_login")}</ProviderSectionTitle>
      <Each of={oauthEntries()} key={(entry) => entry.id}>{(entry) => <ProviderDirectoryRow
        title={entry().display_name} subtitle={entry().default_model} color={entry().color} chevron
        defaultBadge={defaultBadge(configured(entry()))} verifiedBadge={verifiedBadge(configured(entry()))}
        selected={oauthTarget()?.id === entry().id} disabled={locked() || !providers()} onPress={() => open(configured(entry()), entry())} />}</Each>
    </If>
    <ProviderSectionTitle>{t("providers.panel.providers_your_providers")}</ProviderSectionTitle>
    <If when={providers()?.length === 0}><PanelEmpty text={t("providers.panel.providers_no_configured_providers")} /></If>
    <Each of={(providers() ?? []).filter((row) => !oauthEntries().some((entry) => presetMatches(entry, row.name)))}
      key={(row) => row.name}>{(row) => <ProviderDirectoryRow title={row().name} color={row().color || presetFor(row().name)?.color}
        subtitle={row().models[0] || row().provider_type} defaultBadge={defaultBadge(row())} verifiedBadge={verifiedBadge(row())}
        selected={selected()?.name === row().name} onPress={() => open(row(), accountFor(row()))} disabled={locked()} />}</Each>
    <AddProviderRow label={t("providers.panel.providers_add_custom_provider")} onPress={() => startDraft(null)} disabled={locked() || !providers()} />
    <PanelAction label={t("providers.panel.providers_refresh_model_providers")} class="self-start" disabled={locked()}
      onPress={() => navigate(() => void list())} />
  </View>;

  const defaultAction = () => <If when={selected()?.is_default === true}>
    <Text class="text-sm text-primary">{t("providers.panel.embedding_providers_default")}</Text>
  </If>;
  const setDefaultAction = () => <If when={selected()?.is_default === false}>
    <View class="gap-1">
      <PanelAction label={t("providers.panel.providers_set_default")} class="self-start"
        disabled={locked() || !selected()?.verified || !selected()?.enabled || dirty() || pendingModel()}
        onPress={() => { const row = selected(); if (row) void setDefault(row.name); }} />
      <If when={!selected()?.verified}><Text class="text-xs text-muted-foreground">{t("providers.panel.providers_test_the_connection_before_setting_as_default")}</Text></If>
    </View>
  </If>;

  const save = () => <PanelAction tone="primary" label={busy() === "save" ? t("providers.panel.providers_saving") : t("providers.panel.providers_save")}
    accessibilityLabel={t("providers.panel.providers_save_model_provider")} disabled={locked()} onPress={() => void saveDraft()} />;

  function moveModel(models: string[], index: number, offset: number) {
    const next = [...models];
    const target = index + offset;
    if (target < 0 || target >= models.length) return;
    [next[index], next[target]] = [next[target], next[index]];
    patch({ models: next });
  }

  function tariff(model: string, value: Draft) {
    if (catalogUnavailable() || value.baseUrl !== original?.baseUrl || value.protocol !== original?.protocol ||
      value.overrides !== original?.overrides) return null;
    const row = presetInfo()?.roster?.find((entry) => entry.id === model);
    if (!row?.cost && !row?.cost_tiers?.length) return null;
    const format = (rates: RateCard, base?: RateCard) => {
      const components = [
        [rates.input_per_mtok ?? base?.input_per_mtok, t("providers.panel.providers_input")],
        [rates.output_per_mtok ?? base?.output_per_mtok, t("providers.panel.providers_output")],
        [rates.cache_read_per_mtok ?? base?.cache_read_per_mtok, t("providers.panel.providers_cache_read")],
        [rates.cache_creation_per_mtok ?? base?.cache_creation_per_mtok, t("providers.panel.providers_cache_write")],
        [rates.reasoning_per_mtok ?? base?.reasoning_per_mtok, t("providers.panel.providers_reasoning")],
      ] as const;
      return components.filter(([number]) => number != null).map(([number, label]) => `${label} $${number}`).join(" · ");
    };
    const basis = (rates: RateCard) => rates.basis === "vendor_inferred" ? t("providers.panel.providers_vendor_reference")
      : rates.basis === "configured" ? t("providers.panel.providers_configured_tariff") : t("providers.panel.providers_provider_tariff");
    return <View class="gap-1">
      <Text class="text-xs text-muted-foreground">{t("providers.panel.providers_usd_per_million_tokens")}</Text>
      <If when={row.cost && format(row.cost)}><Text class="text-xs text-muted-foreground">
        {row.cost && `${basis(row.cost)} · ${format(row.cost)}`}</Text></If>
      <Each of={row.cost_tiers ?? []} key={(tier) => tier.min_input_tokens}>{(tier) => <Text class="text-xs text-muted-foreground">{
        t("providers.panel.pricing_threshold", { count: String(tier().min_input_tokens.toLocaleString(t.locale())) }) +
        ` · ${basis(tier().rates)} · ${format(tier().rates, row.cost)}`
      }</Text>}</Each>
    </View>;
  }

  const modelsEditor = (value: () => Draft) => <View class="gap-2">
    <Text class="text-sm text-foreground">{t("providers.panel.providers_models")}</Text>
    <Each of={value().models} key={(model) => model}>{(model, index) => <View class="gap-1">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="min-w-0 flex-1 truncate text-sm text-foreground">{model()}</Text>
        <If when={value().models.length > 1}>
          <PanelAction tone="quiet" label="↑" accessibilityLabel={t("providers.panel.providers_move_model_up", { model: String(model()) })}
            disabled={locked() || index() === 0} onPress={() => moveModel(value().models, index(), -1)} />
          <PanelAction tone="quiet" label="↓" accessibilityLabel={t("providers.panel.providers_move_model_down", { model: String(model()) })}
            disabled={locked() || index() === value().models.length - 1} onPress={() => moveModel(value().models, index(), 1)} />
        </If>
        <PanelAction tone="quiet" label={t("providers.panel.providers_remove")} accessibilityLabel={`${t("providers.panel.providers_remove")} ${model()}`}
          disabled={locked()} onPress={() => patch({ models: value().models.filter((id) => id !== model()) })} />
      </View>
      {() => tariff(model(), value())}
    </View>}</Each>
    <PanelInput accessibilityLabel={t("providers.panel.providers_provider_models")} disabled={locked()}
      placeholder={t("providers.panel.providers_any_model_id_it_does_not_have_to")}
      value={modelInput()} onChange={({ value: next }) => modelInput.set(next)} onSubmit={() => addModel(modelInput())} />
    <PanelAction label={t("providers.panel.providers_add_model")} class="self-start" disabled={locked() || !pendingModel()} onPress={() => addModel(modelInput())} />
    <If when={presetInfo()?.discoverable === false ? null : selected()}>{(row) => <PanelAction
      label={t("providers.panel.providers_refresh_provider_model_catalog")} class="self-start"
      disabled={locked()} onPress={() => void refreshModels(row())} />}</If>
    <If when={catalog().length > 0}><ProviderSectionTitle>{t("providers.panel.providers_discovered_models")}</ProviderSectionTitle></If>
    <PanelRow><Each of={catalog()} key={(model) => model}>{(model) => <PanelAction label={model()}
      disabled={locked() || value().models.includes(model())} onPress={() => patch({ models: [...value().models, model()] })} />}</Each></PanelRow>
  </View>;

  const detail = () => <View class="gap-4">
    <If when={!draft() && !oauthTarget()}><ProviderDetailEmpty title={t("providers.panel.generation_select_a_provider_to_view_details")} /></If>
    <If when={props.wide() && (draft() || oauthTarget())}>
      <PanelAction tone="quiet" label={backLabel()} class="self-start" disabled={locked()} onPress={requestBack} />
    </If>
    <If when={discard()}>{(action) => <PanelDialog title={t("providers.panel.embedding_providers_discard_unsaved_changes")}
      cancel={{ label: t("providers.panel.embedding_providers_keep_editing"), run: () => discard.set(null) }}
      confirm={{ label: t("providers.panel.embedding_providers_discard_changes"), tone: "danger", run: () => { const next = action(); discard.set(null); next(); } }} />}</If>
    <If when={oauthTarget()}>{(account) => <View class="gap-4">
      <Text class="text-xl font-semibold text-foreground">{account().display_name}</Text>
      <ProviderSectionTitle>{t("providers.panel.providers_connection_status")}</ProviderSectionTitle>
      <Text class={oauth()?.connected ? "text-sm font-medium text-emerald-600" : "text-sm text-muted-foreground"}>
        {busy() === "read" ? t("providers.panel.providers_checking") : oauth()?.error || (!oauth() ? t("providers.panel.providers_oauth_status_unavailable")
          : oauth()?.connected ? t("providers.panel.providers_connected") : t("providers.panel.providers_not_connected"))}
      </Text>
      <If when={oauth()?.connected && oauthExpiry()}><Text class="text-xs text-muted-foreground">{oauthExpiry()}</Text></If>
      <Text class="text-sm text-muted-foreground">{t("providers.panel.providers_use_your_chatgpt_plus_or_pro_subscription_to")}</Text>
      <PanelAction class="self-start" label={oauth()?.connected ? t("providers.panel.providers_logout") : busy() === "oauth"
        ? t("providers.panel.providers_logging_in") : t("providers.panel.providers_login_with_chatgpt")}
        disabled={locked() || dirty() || pendingModel()} onPress={() => void oauthAction(account(), oauth()?.connected === true)} />
      <If when={draft()}>{(value) => <View class="gap-3">
        <ProviderSectionTitle>{t("providers.panel.providers_configuration")}</ProviderSectionTitle>
        {modelsEditor(value)}
        <ModelSettingsField title={t("providers.panel.providers_timeout_s")} value={value().advanced.timeout_seconds ?? ""} disabled={locked()}
          onChange={({ value: input }) => patch({ advanced: { ...value().advanced, timeout_seconds: input } })} />
        <PanelRow>{save()}{defaultAction()}{setDefaultAction()}</PanelRow>
      </View>}</If>
    </View>}</If>
    <If when={oauthTarget() ? null : draft()}>{(value) => <View class="gap-4">
      <View class="gap-1 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{selected()?.name ?? (presetTarget()
          ? `${t("providers.panel.providers_setup")} ${presetTarget()?.display_name}` : t("providers.panel.providers_custom_provider"))}</Text>
        <If when={presetInfo()?.notes}>{(notes) => <Text class="text-xs text-muted-foreground">{notes()}</Text>}</If>
        <If when={!selected() && !presetTarget()}><Text class="text-xs text-muted-foreground">{t("providers.panel.providers_custom_provider_configuration")}</Text></If>
      </View>
      <ProviderSectionTitle>{t("providers.panel.providers_configuration")}</ProviderSectionTitle>
      <ModelSettingsField title={t("providers.panel.providers_name")} accessibilityLabel={t("providers.panel.providers_provider_name")}
        value={value().name} disabled={locked() || !!selected()} onChange={({ value: name }) => patch({ name })} />
      <ProviderProtocolPicker protocol={value().protocol} t={props.t} disabled={locked()} select={(protocol) => patch({ protocol })} />
      <ModelSettingsField title={t("providers.panel.providers_api_key")} accessibilityLabel={t("providers.panel.providers_provider_api_key")}
        placeholder={selected()?.has_api_key ? t("providers.panel.providers_configured_leave_blank_to_keep")
          : t("providers.panel.providers_not_set_enter_api_key")}
        masked value={value().apiKey} disabled={locked()} onChange={({ value: apiKey }) => patch({ apiKey })}>
        <Text class="text-xs text-muted-foreground">{selected()?.has_api_key ? t("providers.panel.providers_a_key_is_on_file")
          : presetInfo()?.endpoint === "local" || value().protocol === "ollama" ? t("providers.panel.providers_not_required_for_local_providers")
          : t("providers.panel.providers_no_key_configured")}</Text>
        <PanelRow>
          <If when={presetInfo()?.signup_url}>{(url) => vendorLink(url(), t("providers.panel.providers_get_an_api_key"))}</If>
          <If when={presetInfo()?.homepage}>{(url) => vendorLink(url(), t("providers.panel.providers_vendor_docs"))}</If>
        </PanelRow>
      </ModelSettingsField>
      <ModelSettingsField title={t("providers.panel.providers_base_url")} accessibilityLabel={t("providers.panel.providers_provider_base_url")}
        placeholder={presetInfo()?.base_url || "https://api.example.com/v1"}
        value={value().baseUrl} disabled={locked()} onChange={({ value: baseUrl }) => patch({ baseUrl })} />
      <PanelCheck label={t("providers.panel.providers_enabled")} checked={value().enabled} disabled={locked()}
        hint={t("providers.panel.providers_include_this_provider_in_the_available_providers_list")}
        change={enabled => patch({ enabled })} />
      <Text class="text-xs text-muted-foreground">{t("providers.panel.providers_include_this_provider_in_the_available_providers_list")}</Text>
      {modelsEditor(value)}
      <ProviderSectionTitle>{t("providers.panel.providers_advanced_settings")}</ProviderSectionTitle>
      <Each of={advancedFields} key={(field) => field[0]}>{(field) => <ModelSettingsField title={field()[1](t)}
        placeholder={t("providers.panel.providers_optional")} value={value().advanced[field()[0]] ?? ""} disabled={locked()}
        onChange={({ value: input }) => patch({ advanced: { ...value().advanced, [field()[0]]: input } })} />}</Each>
      <ProviderModelOverrides rows={value().overrides ?? selected()?.model_defs ?? []} disabled={locked()}
        t={t} change={(overrides) => patch({ overrides })} />
      <PanelRow>
        <PanelAction label={busy() === "test" ? t("providers.panel.providers_testing") : t("providers.panel.providers_test_connection")}
          disabled={locked()} onPress={() => void testProvider()} />
        {save()}
        <If when={selected()}>{() => <PanelAction label={t("providers.panel.providers_delete")} tone="danger" disabled={locked() || confirmDelete()}
          onPress={() => setDeleteConfirmation()} />}</If>
      </PanelRow>
      {defaultAction()}{setDefaultAction()}
      <If when={confirmDelete() ? selected() : null}>{(row) => <PanelDialog title={t("providers.panel.embedding_providers_delete_name", { name: String(row().name) })}
        cancel={{ label: t("providers.panel.providers_cancel_provider_deletion"), run: () => confirmDelete.set(false) }}
        confirm={{ label: t("providers.panel.providers_confirm_provider_deletion"), tone: "danger", disabled: locked(), run: () => void remove(row()) }} />}</If>
    </View>}</If>
  </View>;

  function setDeleteConfirmation() {
    if (dirty() || pendingModel()) {
      discard.set(() => {
        const row = selected();
        if (row) setDraft(providerDraft(row));
        confirmDelete.set(true);
      });
    } else confirmDelete.set(true);
  }

  return <View class="min-h-0 flex-1">
    <If when={policyOpen()} else={<ModelSettingsLayout page="providers" t={props.t} wide={props.wide} detailOpen={detailOpen}
      onBack={requestBack} backLabel={backLabel} backDisabled={locked} list={directory} detail={detail} />}>
      <ModelPolicySettings sdk={sdk} chinese={() => t.locale() === "zh-Hans"} back={() => policyOpen.set(false)} />
    </If>
    <If when={status()}>{(notice) => <View class="border-t border-border px-6 py-2">
      <PanelStatus error={notice().error} message={noticeText(notice())} />
    </View>}</If>
  </View>;
}
