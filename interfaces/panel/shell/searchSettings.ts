import { MessageError, type Translator } from "../i18n";
export type Localize = Translator;

export type Provider = {
  name: string;
  provider_type?: string;
  base_url?: string;
  has_api_key?: boolean;
  verified?: boolean;
  engines?: string;
  engine_id?: string;
  allow_private_upstream?: boolean;
  timeout_seconds?: number;
  shares_search?: boolean;
};

export type ProviderConfig = { supports_patch_v1?: boolean; backends: Provider[] };
export type SearchConfig = ProviderConfig & {
  enabled: boolean;
  default_provider: string;
  max_results: number;
  timeout_seconds: number;
  pii_enabled?: boolean;
  pii_scrub_email?: boolean;
  pii_scrub_phone?: boolean;
  pii_scrub_ssn?: boolean;
  pii_scrub_credit_card?: boolean;
};

export type Preset = {
  name: string;
  label: string;
  defaultBaseUrl: string | null;
  apiKeyPlaceholder: string | null;
  needsApiKey: boolean;
  needsBaseUrl: boolean;
  needsEngineId: boolean;
  supportsEngines: boolean;
};

export const privacyFields = [
  ["pii_enabled", (t: Translator) => t("providers.panel.search_personal_information_filtering")],
  ["pii_scrub_email", (t: Translator) => t("providers.panel.field_email_addresses")],
  ["pii_scrub_phone", (t: Translator) => t("providers.panel.field_phone_numbers")],
  ["pii_scrub_ssn", (t: Translator) => t("providers.panel.field_social_security_numbers")],
  ["pii_scrub_credit_card", (t: Translator) => t("providers.panel.field_credit_card_numbers")],
] as const;

const branding: Record<string, readonly [string, (t: Translator) => string]> = {
  tavily: ["#277858", (t: Translator) => t("providers.panel.field_search_optimized_for_ai")],
  brave: ["#bd3c22", (t: Translator) => t("providers.panel.field_independent_web_index")],
  google: ["#2861bb", (t: Translator) => t("providers.panel.field_programmable_search_engine")],
  bing: ["#007b79", (t: Translator) => t("providers.panel.field_microsoft_web_search")],
  searxng: ["#305f9c", (t: Translator) => t("providers.panel.field_self_hosted_metasearch")],
  exa: ["#5532a5", (t: Translator) => t("providers.panel.field_semantic_web_search")],
  firecrawl: ["#ab4d20", (t: Translator) => t("providers.panel.field_web_search_and_page_extraction")],
  duckduckgo: ["#a9432c", (t: Translator) => t("providers.panel.field_privacy_focused_search")],
  jina: ["#424a53", (t: Translator) => t("providers.panel.field_search_and_page_content")],
};

export function providerLabel(preset: Preset) {
  if (preset.name === "google") return "Google Custom Search";
  if (preset.name === "brave") return "Brave Search";
  return preset.label;
}

export function providerAppearance(type: string, t: Localize) {
  const brand = branding[type];
  return { color: brand?.[0], subtitle: brand && brand[1](t) };
}

export type ProviderDraft = {
  name: string;
  type: string;
  baseUrl: string;
  apiKey: string;
  engineId: string;
  engines: string;
  allowPrivate: boolean;
  timeout: string;
};

export function providerDraft(row: Provider | undefined, preset: Preset | undefined, name: string, fetch: boolean): ProviderDraft {
  return {
    name: row?.name ?? name,
    type: row?.provider_type ?? preset?.name ?? (fetch ? name : row?.name ?? ""),
    baseUrl: row ? row.base_url ?? "" : preset?.defaultBaseUrl ?? "",
    apiKey: "",
    engineId: row?.engine_id ?? "",
    engines: row?.engines ?? "",
    allowPrivate: row?.allow_private_upstream ?? false,
    timeout: String(row?.timeout_seconds ?? (row ? "" : 30)),
  };
}

export function integer(raw: string, min: number, max: number, label: string, t: Localize) {
  const value = Number(raw);
  if (!/^\d+$/.test(raw.trim()) || !Number.isSafeInteger(value) || value < min || value > max) {
    throw new MessageError(t, { key: "providers.panel.search_settings_label_must_be_an_integer_from_min_to", args: { label: String(label), min: String(min), max: String(max) } });
  }
  return value;
}

export function providerPatch(draft: ProviderDraft, row: Provider | undefined, preset: Preset | undefined, fetch: boolean, t: Localize) {
  const name = draft.name.trim();
  const url = draft.baseUrl.trim();
  const key = draft.apiKey.trim();
  const engine = draft.engineId.trim();
  const engines = draft.engines.trim();
  if (!name || !draft.type) throw new MessageError(t, { key: "providers.panel.search_settings_choose_a_provider_type_and_enter_a_name", args: undefined });
  if (row?.name !== name && name === "firecrawl" && draft.type !== name) {
    throw new MessageError(t, { key: "providers.panel.search_settings_firecrawl_is_reserved_for_the_firecrawl_provider", args: undefined });
  }
  if ((fetch || preset?.needsBaseUrl) && !url) throw new MessageError(t, { key: "providers.panel.search_settings_enter_a_base_url", args: undefined });
  if (preset?.needsEngineId && !engine) throw new MessageError(t, { key: "providers.panel.search_settings_enter_a_search_engine_id", args: undefined });
  if (preset?.needsApiKey && !key && !row?.has_api_key) throw new MessageError(t, { key: "providers.panel.search_settings_enter_an_api_key", args: undefined });
  const fields: Record<string, unknown> = { name };
  if (!row) fields.provider_type = draft.type;
  if (url !== (row?.base_url ?? "")) fields.base_url = url || null;
  if (key) fields.api_key = key;
  if (preset?.needsEngineId && engine !== (row?.engine_id ?? "")) fields.engine_id = engine || null;
  if (preset?.supportsEngines && engines !== (row?.engines ?? "")) fields.engines = engines || null;
  if (!fetch && draft.allowPrivate !== (row?.allow_private_upstream ?? false)) fields.allow_private_upstream = draft.allowPrivate;
  if (fetch && draft.timeout.trim() !== String(row?.timeout_seconds ?? "")) {
    fields.timeout_seconds = draft.timeout.trim() ? integer(draft.timeout, 5, 300, t("providers.panel.search_settings_fetch_timeout"), t) : null;
  }
  return fields;
}
