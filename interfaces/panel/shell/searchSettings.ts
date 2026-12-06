export type Localize = (english: string, chinese: string) => string;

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
  ["pii_enabled", "Personal information filtering", "个人信息过滤"],
  ["pii_scrub_email", "Email addresses", "电子邮件地址"],
  ["pii_scrub_phone", "Phone numbers", "电话号码"],
  ["pii_scrub_ssn", "Social security numbers", "社会保障号码"],
  ["pii_scrub_credit_card", "Credit card numbers", "信用卡号码"],
] as const;

const branding: Record<string, readonly [string, string, string]> = {
  tavily: ["#277858", "Search optimized for AI", "面向 AI 优化的搜索"],
  brave: ["#bd3c22", "Independent web index", "独立网页索引"],
  google: ["#2861bb", "Programmable Search Engine", "可编程搜索引擎"],
  bing: ["#007b79", "Microsoft web search", "微软网页搜索"],
  searxng: ["#305f9c", "Self-hosted metasearch", "自托管元搜索"],
  exa: ["#5532a5", "Semantic web search", "语义网页搜索"],
  firecrawl: ["#ab4d20", "Web search and page extraction", "网页搜索与内容提取"],
  duckduckgo: ["#a9432c", "Privacy-focused search", "注重隐私的搜索"],
  jina: ["#424a53", "Search and page content", "搜索与网页内容"],
};

export function providerLabel(preset: Preset) {
  if (preset.name === "google") return "Google Custom Search";
  if (preset.name === "brave") return "Brave Search";
  return preset.label;
}

export function providerAppearance(type: string, t: Localize) {
  const brand = branding[type];
  return { color: brand?.[0], subtitle: brand && t(brand[1], brand[2]) };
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
    throw new Error(t(`${label} must be an integer from ${min} to ${max}.`, `${label}必须是 ${min} 至 ${max} 的整数。`));
  }
  return value;
}

export function providerPatch(draft: ProviderDraft, row: Provider | undefined, preset: Preset | undefined, fetch: boolean, t: Localize) {
  const name = draft.name.trim();
  const url = draft.baseUrl.trim();
  const key = draft.apiKey.trim();
  const engine = draft.engineId.trim();
  const engines = draft.engines.trim();
  if (!name || !draft.type) throw new Error(t("Choose a provider type and enter a name.", "请选择服务类型并输入名称。"));
  if (row?.name !== name && name === "firecrawl" && draft.type !== name) {
    throw new Error(t("Firecrawl is reserved for the Firecrawl provider.", "Firecrawl 名称保留给 Firecrawl 服务。"));
  }
  if ((fetch || preset?.needsBaseUrl) && !url) throw new Error(t("Enter a Base URL.", "请输入 Base URL。"));
  if (preset?.needsEngineId && !engine) throw new Error(t("Enter a search engine ID.", "请输入搜索引擎 ID。"));
  if (preset?.needsApiKey && !key && !row?.has_api_key) throw new Error(t("Enter an API key.", "请输入 API 密钥。"));
  const fields: Record<string, unknown> = { name };
  if (!row) fields.provider_type = draft.type;
  if (url !== (row?.base_url ?? "")) fields.base_url = url || null;
  if (key) fields.api_key = key;
  if (preset?.needsEngineId && engine !== (row?.engine_id ?? "")) fields.engine_id = engine || null;
  if (preset?.supportsEngines && engines !== (row?.engines ?? "")) fields.engines = engines || null;
  if (!fetch && draft.allowPrivate !== (row?.allow_private_upstream ?? false)) fields.allow_private_upstream = draft.allowPrivate;
  if (fetch && draft.timeout.trim() !== String(row?.timeout_seconds ?? "")) {
    fields.timeout_seconds = draft.timeout.trim() ? integer(draft.timeout, 5, 300, t("Fetch timeout", "抓取超时"), t) : null;
  }
  return fields;
}
