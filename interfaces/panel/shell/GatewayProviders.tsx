import { cleanup, openUrl, signal, Text, View } from "nsh";
import { Checkbox, Popover } from "nsh/base";
import { PanelModel } from "aleph/panel";
import {
  AddProviderRow, ModelSettingsField, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow,
  ProviderPresetPicker, ProviderSectionTitle, modelSettingsCheck, modelSettingsIndicator, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import { ProviderModelOverrides, modelDefinitions, type ModelOverride } from "./ProviderModelOverrides";
import { SettingsButton, SettingsInput, SettingsRow } from "./SettingsControls";
import { PANEL_CARD, PANEL_POPOVER } from "./panelLook";
import { RpcError, type PanelSdk } from "./sdk";

const advancedFields = [
  ["timeout_seconds", "Timeout (s)", "超时（秒）", Number.MAX_SAFE_INTEGER],
  ["max_tokens", "Max Tokens", "最大令牌数", 0xffffffff],
  ["temperature", "Temperature", "温度", null],
  ["context_window", "Context window", "上下文窗口", 0xffffffff],
  ["top_p", "Top P", "Top P（核采样）", null],
  ["top_k", "Top K", "Top K", 0xffffffff],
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
type Preset = {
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

function ProviderProtocolPicker(props: { protocol: string; chinese: boolean; disabled: boolean; select: (protocol: string) => void }) {
  const open = signal(false);
  const current = () => protocols.find(([protocol]) => protocol === props.protocol)?.[1] ?? props.protocol;
  return <View class="gap-1">
    <Text class="text-sm text-foreground">{props.chinese ? "协议" : "Protocol"}</Text>
    <Popover open={open()} onOpenChange={({ open: next }) => open.set(next)} placement="bottom" align="start" offset={4}
      popupClass={`${PANEL_POPOVER} w-64 p-1`}
      trigger={<SettingsButton label={`${current()} ▾`} accessibilityLabel={props.chinese ? "选择提供商协议" : "Choose provider protocol"}
        disabled={props.disabled} />}>
      <Each of={protocols} key={([protocol]) => protocol}>{(option) => <SettingsButton label={option()[1]}
        accessibilityLabel={props.chinese ? `使用 ${option()[1]} 协议` : `Use ${option()[1]} protocol`}
        selected={props.protocol === option()[0]} disabled={props.disabled}
        onPress={() => { props.select(option()[0]); open.set(false); }} />}</Each>
    </Popover>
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
  const status = signal<{ text: string; error?: boolean } | null>(null);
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

  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const backLabel = () => t("Back to model providers", "返回模型提供商");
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
    return hours ? t(`Expires in ${hours}h ${remaining}m`, `${hours} 小时 ${remaining} 分钟后过期`)
      : t(`Expires in ${minutes}m`, `${minutes} 分钟后过期`);
  };
  const report = (text: string, error = false) => status.set({ text, error });

  async function readList() {
    const list = await sdk.invoke("providers.list") as { providers?: Provider[] } | null;
    if (!Array.isArray(list?.providers)) throw new Error(t("Provider directory unavailable", "无法读取提供商目录"));
    return list.providers;
  }

  async function readProvider(name: string) {
    const result = await sdk.invoke("providers.get", { name }) as { provider?: Provider } | null;
    const row = result?.provider;
    if (row?.name !== name || !Array.isArray(row.models)) throw new Error(t("Provider detail unavailable", "无法读取提供商详情"));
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
        ? t("Provider settings require administrator permission.", "提供商设置需要管理员权限。")
        : error instanceof Error ? error.message : t("The Gateway could not confirm the provider operation.", "网关无法确认提供商操作。"), true);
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
    if (!value.name.trim()) throw new Error(t("Provider name is required", "请填写提供商名称"));
    const pending = modelInput().trim();
    const models = pending && !value.models.includes(pending) ? [...value.models, pending] : value.models;
    if (!models.length) throw new Error(t("At least one model is required", "至少需要一个模型"));
    const limits: Partial<Record<AdvancedKey, number>> = {};
    for (const [key, en, zh, max] of advancedFields) {
      const raw = value.advanced[key]?.trim();
      if (!raw) continue;
      const number = Number(raw);
      if (!Number.isFinite(number) || number < 0 || (max !== null && (!Number.isSafeInteger(number) || number < 1 || number > max)) || (key === "top_p" && number > 1)) {
        throw new Error(t(`Invalid ${en}.`, `${zh}的值无效。`));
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
      const receipt = await sdk.invoke(editing ? "providers.update" : "providers.create", { name, config }) as { ok?: boolean } | null;
      if (receipt?.ok !== true) throw new Error(t("Provider write unconfirmed", "提供商保存尚未确认"));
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
        report(t("The Gateway reports different provider settings. Review the saved values before retrying.",
          "网关报告的设置不同。请检查已保存的值后重试。"), true);
        return;
      }
      setDraft(providerDraft(row));
      report(t("Model provider saved.", "已保存模型提供商。"));
    });
  }

  function setDefault(name: string) {
    return request("other", async () => {
      const changed = await sdk.invoke("providers.setDefault", { name }) as { ok?: unknown } | null;
      if (changed?.ok !== true) throw new Error(t("Default update unavailable", "无法保存默认提供商"));
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      setDraft(providerDraft(row));
      const confirmed = row.is_default && rows.some((item) => item.name === name && item.is_default);
      report(confirmed ? t("Default provider saved.", "已保存默认提供商。")
        : t("The Gateway reports a different default provider.", "网关报告了不同的默认提供商。"), !confirmed);
    });
  }

  function remove(row: Provider) {
    confirmDelete.set(false);
    return request("other", async () => {
      const result = await sdk.invoke("providers.delete", { name: row.name }) as { ok?: boolean } | null;
      if (result?.ok !== true) throw new Error(t("Delete unconfirmed", "删除尚未确认"));
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      const remains = rows.some((item) => item.name === row.name);
      if (!remains) closeDetail();
      report(remains ? t("The Gateway still lists this model provider.", "网关仍列出此模型提供商。")
        : t("Model provider deleted.", "已删除模型提供商。"), remains);
    });
  }

  function testProvider() {
    return request("test", async () => {
      const row = selected();
      const value = draft();
      if (!value) return;
      const config = buildConfig(value, row);
      const result = await sdk.invoke("providers.test", { name: row?.name, config }) as { success?: boolean; error?: string } | null;
      if (!active()) return;
      if (result?.success !== true) throw new Error(`${t("Connection failed", "连接失败")}${result?.error ? ` · ${result.error}` : ""}`);
      if (row) {
        const [confirmed, rows] = await Promise.all([readProvider(row.name), readList()]);
        if (!active()) return;
        selected.set(confirmed);
        providers.set(rows);
      }
      report(t("Connection successful", "连接成功"));
    });
  }

  function refreshModels(row: Provider) {
    return request("other", async () => {
      const result = await sdk.invoke("providers.modelsRefresh", { provider: row.name });
      if (!active()) return;
      const refreshed = PanelModel.providerModelRefresh(result, row.name) as {
        models: string[]; outcome: "live" | "stale" | "unavailable" | "failed"; error?: string;
      } | null;
      if (!refreshed) throw new Error(t("Model catalog response unavailable", "无法读取模型目录响应"));
      catalog.set(refreshed.models);
      const messages = {
        live: t("Provider model catalog refreshed.", "已刷新提供商模型目录。"),
        stale: t("Showing the last model catalog returned by this provider.", "正在显示上一次取得的模型目录。"),
        unavailable: t("This provider uses manually configured models.", "此提供商使用手动配置的模型。"),
        failed: refreshed.error ?? t("Provider model catalog could not be refreshed.", "无法刷新提供商模型目录。"),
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
        report(result?.error ?? t("The Gateway could not confirm the subscription action.", "网关无法确认订阅操作。"), true);
      }
    });
  }

  function vendorLink(url: string, label: string) {
    if (!/^https?:\/\/[^\s\\/]/i.test(url)) return null;
    return <SettingsButton label={label} onPress={() => void openUrl(url).then(({ opened }) => {
      if (active() && !opened) report(t("Could not open vendor link.", "无法打开供应商链接。"), true);
    }, () => { if (active()) report(t("Could not open vendor link.", "无法打开供应商链接。"), true); })} />;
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

  const defaultBadge = (row: Provider | undefined) => row?.is_default ? t("Default", "默认") : undefined;
  const verifiedBadge = (row: Provider | undefined) => row?.verified ? t("Verified", "已验证") : undefined;
  const pendingModel = () => !!modelInput().trim();
  const requestBack = () => navigate(closeDetail);

  void list();
  const directory = () => <View class="gap-4">
    <If when={catalogUnavailable()}><Text class="text-sm text-muted-foreground">{t("Provider presets are unavailable.", "无法加载提供商预设。")}</Text></If>
    <If when={!providers() && busy()}><Text class="text-sm text-muted-foreground">{t("Loading model providers…", "正在加载模型提供商…")}</Text></If>
    <ProviderPresetPicker expanded={browse()} disabled={locked()} title={t("Browse provider presets", "浏览提供商预设")}
      filterLabel={t("Filter provider presets", "筛选提供商预设")} emptyLabel={t("No matching provider presets", "没有匹配的提供商预设")}
      offer={offer} identify={(entry) => entry.id} toggle={() => browse.set(!browse())}
      select={(entry) => { const row = configured(entry); if (row) open(row); else startDraft(entry); }}
      render={(entry, choose, highlighted) => <ProviderDirectoryRow title={entry().display_name} subtitle={entry().default_model || entry().notes || entry().base_url}
        color={entry().color} badge={configured(entry()) ? t("Configured", "已配置") : undefined}
        defaultBadge={defaultBadge(configured(entry()))} verifiedBadge={verifiedBadge(configured(entry()))}
        selected={highlighted()} disabled={locked() || !providers()} onPress={choose} />} />
    <If when={oauthEntries().length > 0}>
      <ProviderSectionTitle>{t("Subscription Login", "订阅登录")}</ProviderSectionTitle>
      <Each of={oauthEntries()} key={(entry) => entry.id}>{(entry) => <ProviderDirectoryRow
        title={entry().display_name} subtitle={entry().default_model} color={entry().color} chevron
        defaultBadge={defaultBadge(configured(entry()))} verifiedBadge={verifiedBadge(configured(entry()))}
        selected={oauthTarget()?.id === entry().id} disabled={locked() || !providers()} onPress={() => open(configured(entry()), entry())} />}</Each>
    </If>
    <ProviderSectionTitle>{t("Your Providers", "已配置的提供商")}</ProviderSectionTitle>
    <If when={providers()?.length === 0}><Text class="text-sm text-muted-foreground">{t("No configured providers.", "尚未配置提供商。")}</Text></If>
    <Each of={(providers() ?? []).filter((row) => !oauthEntries().some((entry) => presetMatches(entry, row.name)))}
      key={(row) => row.name}>{(row) => <ProviderDirectoryRow title={row().name} color={row().color || presetFor(row().name)?.color}
        subtitle={row().models[0] || row().provider_type} defaultBadge={defaultBadge(row())} verifiedBadge={verifiedBadge(row())}
        selected={selected()?.name === row().name} onPress={() => open(row(), accountFor(row()))} disabled={locked()} />}</Each>
    <AddProviderRow label={t("Add Custom Provider", "添加自定义提供商")} onPress={() => startDraft(null)} disabled={locked() || !providers()} />
    <SettingsButton label={t("Refresh model providers", "刷新模型提供商")} class="self-start" disabled={locked()}
      onPress={() => navigate(() => void list())} />
  </View>;

  const defaultAction = () => <If when={selected()?.is_default === true}>
    <Text class="text-sm text-primary">{t("Default", "默认")}</Text>
  </If>;
  const setDefaultAction = () => <If when={selected()?.is_default === false}>
    <View class="gap-1">
      <SettingsButton label={t("Set Default", "设为默认")} class="self-start"
        disabled={locked() || !selected()?.verified || !selected()?.enabled || dirty() || pendingModel()}
        onPress={() => { const row = selected(); if (row) void setDefault(row.name); }} />
      <If when={!selected()?.verified}><Text class="text-xs text-muted-foreground">{t("Test the connection before setting as default.", "请先测试通过后再设为默认。")}</Text></If>
    </View>
  </If>;

  const save = () => <SettingsButton tone="primary" label={busy() === "save" ? t("Saving…", "正在保存…") : t("Save", "保存")}
    accessibilityLabel={t("Save model provider", "保存模型提供商")} disabled={locked()} onPress={() => void saveDraft()} />;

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
        [rates.input_per_mtok ?? base?.input_per_mtok, t("input", "输入")],
        [rates.output_per_mtok ?? base?.output_per_mtok, t("output", "输出")],
        [rates.cache_read_per_mtok ?? base?.cache_read_per_mtok, t("cache read", "缓存读取")],
        [rates.cache_creation_per_mtok ?? base?.cache_creation_per_mtok, t("cache write", "缓存写入")],
        [rates.reasoning_per_mtok ?? base?.reasoning_per_mtok, t("reasoning", "推理")],
      ] as const;
      return components.filter(([number]) => number != null).map(([number, label]) => `${label} $${number}`).join(" · ");
    };
    const basis = (rates: RateCard) => rates.basis === "vendor_inferred" ? t("Vendor reference", "厂商参考费率")
      : rates.basis === "configured" ? t("Configured tariff", "配置费率") : t("Provider tariff", "供应商费率");
    return <View class="gap-1">
      <Text class="text-xs text-muted-foreground">{t("USD per million tokens", "美元／百万 Token")}</Text>
      <If when={row.cost && format(row.cost)}><Text class="text-xs text-muted-foreground">
        {row.cost && `${basis(row.cost)} · ${format(row.cost)}`}</Text></If>
      <Each of={row.cost_tiers ?? []} key={(tier) => tier.min_input_tokens}>{(tier) => <Text class="text-xs text-muted-foreground">{
        t(`From ${tier().min_input_tokens.toLocaleString("en-US")} prompt tokens`, `提示词达到 ${tier().min_input_tokens.toLocaleString("zh-CN")} Token`) +
        ` · ${basis(tier().rates)} · ${format(tier().rates, row.cost)}`
      }</Text>}</Each>
    </View>;
  }

  const modelsEditor = (value: () => Draft) => <View class="gap-2">
    <Text class="text-sm text-foreground">{t("Models", "模型")}</Text>
    <Each of={value().models} key={(model) => model}>{(model, index) => <View class="gap-1">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="min-w-0 flex-1 truncate text-sm text-foreground">{model()}</Text>
        <If when={value().models.length > 1}>
          <SettingsButton label="↑" accessibilityLabel={t(`Move ${model()} up`, `上移 ${model()}`)}
            disabled={locked() || index() === 0} onPress={() => moveModel(value().models, index(), -1)} />
          <SettingsButton label="↓" accessibilityLabel={t(`Move ${model()} down`, `下移 ${model()}`)}
            disabled={locked() || index() === value().models.length - 1} onPress={() => moveModel(value().models, index(), 1)} />
        </If>
        <SettingsButton label={t("Remove", "移除")} accessibilityLabel={`${t("Remove", "移除")} ${model()}`}
          disabled={locked()} onPress={() => patch({ models: value().models.filter((id) => id !== model()) })} />
      </View>
      {() => tariff(model(), value())}
    </View>}</Each>
    <SettingsInput accessibilityLabel={t("Provider models", "提供商模型")} disabled={locked()}
      placeholder={t("Any model id - it does not have to be listed above", "任意模型 ID，不限于上面列出的")}
      value={modelInput()} onChange={({ value: next }) => modelInput.set(next)} onSubmit={() => addModel(modelInput())} />
    <SettingsButton label={t("Add model", "添加模型")} class="self-start" disabled={locked() || !pendingModel()} onPress={() => addModel(modelInput())} />
    <If when={presetInfo()?.discoverable === false ? null : selected()}>{(row) => <SettingsButton
      label={t("Refresh provider model catalog", "刷新提供商模型目录")} class="self-start"
      disabled={locked()} onPress={() => void refreshModels(row())} />}</If>
    <If when={catalog().length > 0}><ProviderSectionTitle>{t("Discovered models", "发现的模型")}</ProviderSectionTitle></If>
    <SettingsRow><Each of={catalog()} key={(model) => model}>{(model) => <SettingsButton label={model()}
      disabled={locked() || value().models.includes(model())} onPress={() => patch({ models: [...value().models, model()] })} />}</Each></SettingsRow>
  </View>;

  const detail = () => <View class="gap-4">
    <If when={!draft() && !oauthTarget()}><ProviderDetailEmpty title={t("Select a provider to view details", "选择提供商以查看详情")} /></If>
    <If when={props.wide() && (draft() || oauthTarget())}>
      <SettingsButton label={backLabel()} class="self-start" disabled={locked()} onPress={requestBack} />
    </If>
    <If when={discard()}>{(action) => <View class={`${PANEL_CARD} gap-2 p-3`}>
      <Text>{t("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
      <SettingsRow>
        <SettingsButton label={t("Keep editing", "继续编辑")} onPress={() => discard.set(null)} />
        <SettingsButton label={t("Discard changes", "丢弃更改")} onPress={() => { const next = action(); discard.set(null); next(); }} />
      </SettingsRow>
    </View>}</If>
    <If when={oauthTarget()}>{(account) => <View class="gap-4">
      <Text class="text-xl font-semibold text-foreground">{account().display_name}</Text>
      <ProviderSectionTitle>{t("Connection Status", "连接状态")}</ProviderSectionTitle>
      <Text class={oauth()?.connected ? "text-sm font-medium text-emerald-600" : "text-sm text-muted-foreground"}>
        {busy() === "read" ? t("Checking...", "检查中...") : oauth()?.error || (!oauth() ? t("OAuth status unavailable", "无法读取 OAuth 状态")
          : oauth()?.connected ? t("Connected", "已连接") : t("Not connected", "未连接"))}
      </Text>
      <If when={oauth()?.connected && oauthExpiry()}><Text class="text-xs text-muted-foreground">{oauthExpiry()}</Text></If>
      <Text class="text-sm text-muted-foreground">{t("Use your ChatGPT Plus or Pro subscription to access Codex models. No API key needed.",
        "使用您的 ChatGPT Plus 或 Pro 订阅访问 Codex 模型，无需 API 密钥。")}</Text>
      <SettingsButton class="self-start" label={oauth()?.connected ? t("Logout", "退出登录") : busy() === "oauth"
        ? t("Logging in...", "登录中...") : t("Login with ChatGPT", "使用 ChatGPT 登录")}
        disabled={locked() || dirty() || pendingModel()} onPress={() => void oauthAction(account(), oauth()?.connected === true)} />
      <If when={draft()}>{(value) => <View class="gap-3">
        <ProviderSectionTitle>{t("Configuration", "配置")}</ProviderSectionTitle>
        {modelsEditor(value)}
        <ModelSettingsField title={t("Timeout (s)", "超时（秒）")} value={value().advanced.timeout_seconds ?? ""} disabled={locked()}
          onChange={({ value: input }) => patch({ advanced: { ...value().advanced, timeout_seconds: input } })} />
        <SettingsRow>{save()}{defaultAction()}{setDefaultAction()}</SettingsRow>
      </View>}</If>
    </View>}</If>
    <If when={oauthTarget() ? null : draft()}>{(value) => <View class="gap-4">
      <View class="gap-1 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{selected()?.name ?? (presetTarget()
          ? `${t("Setup", "配置")} ${presetTarget()?.display_name}` : t("Custom Provider", "自定义提供商"))}</Text>
        <If when={presetInfo()?.notes}>{(notes) => <Text class="text-xs text-muted-foreground">{notes()}</Text>}</If>
        <If when={!selected() && !presetTarget()}><Text class="text-xs text-muted-foreground">{t("Custom provider configuration", "自定义提供商配置")}</Text></If>
      </View>
      <ProviderSectionTitle>{t("Configuration", "配置")}</ProviderSectionTitle>
      <ModelSettingsField title={t("Name", "名称")} accessibilityLabel={t("Provider name", "提供商名称")}
        value={value().name} disabled={locked() || !!selected()} onChange={({ value: name }) => patch({ name })} />
      <ProviderProtocolPicker protocol={value().protocol} chinese={props.chinese()} disabled={locked()} select={(protocol) => patch({ protocol })} />
      <ModelSettingsField title={t("API Key", "API 密钥")} accessibilityLabel={t("Provider API key", "提供商 API 密钥")}
        placeholder={selected()?.has_api_key ? t("Configured · leave blank to keep", "已配置 · 留空保持不变")
          : t("Not set · enter API key", "未配置 · 请输入密钥")}
        masked value={value().apiKey} disabled={locked()} onChange={({ value: apiKey }) => patch({ apiKey })}>
        <Text class="text-xs text-muted-foreground">{selected()?.has_api_key ? t("A key is on file.", "已保存密钥。")
          : presetInfo()?.endpoint === "local" || value().protocol === "ollama" ? t("Not required for local providers", "本地提供商不需要")
          : t("No key configured.", "尚未配置密钥。")}</Text>
        <SettingsRow>
          <If when={presetInfo()?.signup_url}>{(url) => vendorLink(url(), t("Get an API key", "获取 API 密钥"))}</If>
          <If when={presetInfo()?.homepage}>{(url) => vendorLink(url(), t("Vendor docs", "供应商文档"))}</If>
        </SettingsRow>
      </ModelSettingsField>
      <ModelSettingsField title={t("Base URL", "基础 URL")} accessibilityLabel={t("Provider base URL", "提供商基础地址")}
        placeholder={presetInfo()?.base_url || "https://api.example.com/v1"}
        value={value().baseUrl} disabled={locked()} onChange={({ value: baseUrl }) => patch({ baseUrl })} />
      <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={value().enabled} disabled={locked()}
        accessibilityHint={t("Include this provider in the available providers list", "将此提供商纳入可用提供商列表")}
        onChange={({ checked }) => patch({ enabled: checked })}><Text>{t("Enabled", "已启用")}</Text></Checkbox>
      <Text class="text-xs text-muted-foreground">{t("Include this provider in the available providers list", "将此提供商纳入可用提供商列表")}</Text>
      {modelsEditor(value)}
      <ProviderSectionTitle>{t("Advanced Settings", "高级设置")}</ProviderSectionTitle>
      <Each of={advancedFields} key={(field) => field[0]}>{(field) => <ModelSettingsField title={t(field()[1], field()[2])}
        placeholder={t("Optional", "选填")} value={value().advanced[field()[0]] ?? ""} disabled={locked()}
        onChange={({ value: input }) => patch({ advanced: { ...value().advanced, [field()[0]]: input } })} />}</Each>
      <ProviderModelOverrides rows={value().overrides ?? selected()?.model_defs ?? []} disabled={locked()}
        t={t} change={(overrides) => patch({ overrides })} />
      <SettingsRow>
        <SettingsButton label={busy() === "test" ? t("Testing...", "测试中...") : t("Test Connection", "测试连接")}
          disabled={locked()} onPress={() => void testProvider()} />
        {save()}
        <If when={selected()}>{(row) => <SettingsButton label={t("Delete", "删除")} tone="danger" disabled={locked() || confirmDelete()}
          onPress={() => setDeleteConfirmation()} />}</If>
      </SettingsRow>
      {defaultAction()}{setDefaultAction()}
      <If when={confirmDelete() ? selected() : null}>{(row) => <View class={`${PANEL_CARD} gap-2 p-3`}>
        <Text>{t(`Delete ${row().name}?`, `删除 ${row().name}？`)}</Text>
        <SettingsRow>
          <SettingsButton label={t("Confirm provider deletion", "确认删除提供商")} tone="danger" disabled={locked()} onPress={() => void remove(row())} />
          <SettingsButton label={t("Cancel provider deletion", "取消删除提供商")} onPress={() => confirmDelete.set(false)} />
        </SettingsRow>
      </View>}</If>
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
    <ModelSettingsLayout page="providers" chinese={props.chinese} wide={props.wide} detailOpen={detailOpen}
      onBack={requestBack} backLabel={backLabel} backDisabled={locked} list={directory} detail={detail} />
    <If when={status()}>{(notice) => <Text class={`border-t border-border px-6 py-2 text-sm ${notice().error ? "text-destructive" : "text-foreground"}`}
      accessibilityLiveRegion="polite">{notice().text}</Text>}</If>
  </View>;
}
