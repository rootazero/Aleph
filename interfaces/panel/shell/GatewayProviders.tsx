import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input, Popover } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { AddProviderRow, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation, modelSettingsButton, modelSettingsCheck, modelSettingsIndicator, modelSettingsInput, modelSettingsSave } from "./ModelSettingsLayout";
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
  top_p?: number;
  top_k?: number;
  model_defs?: ModelOverride[];
  aliases?: string[];
  enabled: boolean;
  is_default: boolean;
  verified: boolean;
  has_api_key: boolean;
};
type Draft = { name: string; protocol: string; models: string; baseUrl: string; apiKey: string; enabled: boolean; advanced: AdvancedDraft; modelDefs?: ModelOverride[] };
type Preset = { id: string; display_name: string; default_model: string; base_url: string; protocol: string; color?: string; aliases?: string[]; auth_kind?: "api_key" | "oauth"; has_api_key?: boolean };
type ModelOverride = { id: string; name?: string; context_window?: number | string; max_output_tokens?: number | string; base_url?: string } & Record<string, unknown>;
const providerProtocols = [
  ["openai", "OpenAI Chat Completions"],
  ["openai-responses", "OpenAI Responses"],
  ["anthropic", "Anthropic"],
  ["gemini", "Gemini"],
  ["ollama", "Ollama"],
  ["codex", "Codex"],
] as const;

function ProviderProtocolPicker(props: { protocol: string; chinese: boolean; disabled: boolean; select: (protocol: string) => void }) {
  const open = signal(false);
  const title = () => props.chinese ? "选择提供商协议" : "Choose provider protocol";
  const current = () => providerProtocols.find(([protocol]) => protocol === props.protocol)?.[1] ?? props.protocol;
  return <Popover open={open()} onOpenChange={({ open: next }) => open.set(next)} placement="bottom" align="start" offset={4}
    popupClass="w-64 rounded-(--radius) border border-border bg-popover p-1 shadow-lg"
    trigger={<Button class={`${modelSettingsInput} flex-row items-center justify-between gap-3`}
      accessibilityLabel={title()} disabled={props.disabled}>
      <Text class="text-sm text-foreground">{current()}</Text>
      <Text class="text-muted-foreground" accessibilityElementsHidden>▾</Text>
    </Button>}>
    <View class="gap-0.5">
      <Each of={providerProtocols} key={([protocol]) => protocol}>{(option) => {
        const selected = () => props.protocol === option()[0];
        return <Button accessibilityLabel={props.chinese ? `使用 ${option()[1]} 协议` : `Use ${option()[1]} protocol`}
          accessibilityState={{ selected: selected() }} class={`justify-start rounded px-3 py-2 ${selected() ? "bg-muted" : "hover:bg-muted focus-visible:bg-muted"}`}
          disabled={props.disabled} onPress={() => { props.select(option()[0]); open.set(false); }}>
          <Text class="text-sm text-popover-foreground">{option()[1]}{selected() ? " ✓" : ""}</Text>
        </Button>;
      }}</Each>
    </View>
  </Popover>;
}

const advancedFields = [
  ["timeout_seconds", "Timeout (seconds)", "超时（秒）", true, 1],
  ["max_tokens", "Maximum output tokens", "最大输出 Token", true, 1],
  ["context_window", "Context window", "上下文窗口", true, 1],
  ["temperature", "Temperature", "温度", false, 0],
  ["top_p", "Top P", "Top P", false, 0],
  ["top_k", "Top K", "Top K", true, 1],
] as const;
type AdvancedKey = typeof advancedFields[number][0];
type AdvancedDraft = Partial<Record<AdvancedKey, string>>;
const emptyDraft = (): Draft => ({ name: "", protocol: "openai", models: "", baseUrl: "", apiKey: "", enabled: true, advanced: {} });

export function GatewayProviders(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const providers = signal<Provider[] | null>(null);
  const selected = signal<Provider | null>(null);
  const detailOpen = signal(false);
  const advanced = signal(false);
  const directoryQuery = signal("");
  const draft = signal<Draft | null>(null);
  const confirmDiscard = signal(false);
  let draftAtOpen: Draft | null = null;
  const busy = signal(false);
  const status = signal<string | null>(null);
  const catalog = signal<string[]>([]);
  const presets = signal<Preset[] | null>(null);
  const browsePresets = signal(false);
  const presetQuery = signal("");
  const confirmDelete = signal(false);
  const oauthTarget = signal<Preset | null>(null);
  const oauth = signal<{ connected: boolean; provider?: string } | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  const label = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const backLabel = () => label("Back to model providers", "返回模型提供商");
  const locked = () => busy() || confirmDiscard();
  const matches = (query: string, ...parts: string[]) => parts.join(" ").toLowerCase().includes(query.trim().toLowerCase());
  const presetMatches = (preset: Preset, name: string) => preset.id === name || preset.aliases?.includes(name);
  const presetFor = (name: string) => presets()?.find((preset) => presetMatches(preset, name));
  const oauthEntries = () => (presets() ?? []).filter((preset) => preset.auth_kind === "oauth");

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
    if (locked() || !active()) return;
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

  async function readPresets() {
    const response = await sdk.invoke("providers.catalog", { view: "all" }) as { items?: Preset[] } | null;
    return Array.isArray(response?.items) ? response.items : null;
  }

  function list() {
    return request(async () => {
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      void readPresets().then((entries) => { if (active() && entries) presets.set(entries); }).catch(() => {});
      const current = selected();
      if (current && !rows.some((row) => row.name === current.name)) {
        selected.set(null);
        detailOpen.set(false);
      }
    });
  }

  async function readOAuth(preset: Preset) {
    try {
      const result = await sdk.invoke("providers.oauthStatus", { provider: preset.id }) as { connected?: boolean; provider?: string } | null;
      if (active()) oauth.set(result ? { connected: result.connected === true, provider: result.provider } : null);
    } catch {
      if (active()) oauth.set(null);
    }
  }

  function open(name: string, account: Preset | null = null) {
    return request(async () => {
      const row = name ? await readProvider(name) : null;
      if (!active()) return;
      selected.set(row);
      oauthTarget.set(account);
      detailOpen.set(true);
      draft.set(null);
      catalog.set([]);
      confirmDelete.set(false);
      oauth.set(null);
      if (account) await readOAuth(account);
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
        ? label("Default provider saved.", "已保存默认提供商。")
        : label("The Gateway reports a different default provider.", "网关报告了不同的默认提供商。"));
    });
  }

  function closeDetail() {
    detailOpen.set(false);
    draft.set(null);
    draftAtOpen = null;
    confirmDiscard.set(false);
    confirmDelete.set(false);
    status.set(null);
  }

  function requestBack() {
    if (locked()) return;
    if (draft() && draft() !== draftAtOpen) {
      confirmDiscard.set(true);
    } else {
      closeDetail();
    }
  }

  function providerDraft(row: Provider): Draft {
    return { name: row.name, protocol: row.provider_type ?? "openai", models: row.models.join(", "),
      baseUrl: row.base_url ?? "", apiKey: "", enabled: row.enabled,
      advanced: Object.fromEntries(advancedFields.map(([key]) => [key, String(row[key] ?? "")])) };
  }

  function startDraft(row?: Provider) {
    if (!row) {
      selected.set(null);
      oauthTarget.set(null);
    }
    detailOpen.set(true);
    advanced.set(false);
    draftAtOpen = row ? providerDraft(row) : emptyDraft();
    draft.set(draftAtOpen);
    confirmDiscard.set(false);
    browsePresets.set(false);
    presetQuery.set("");
    status.set(null);
  }

  function loadPresets() {
    browsePresets.set(true);
    if (presets()) return;
    return request(async () => {
      const catalogue = await readPresets();
      if (active()) presets.set(catalogue);
      if (!catalogue) throw new Error(label("Provider presets are unavailable.", "无法加载提供商预设。"));
    });
  }

  function choosePreset(row: Preset) {
    draft.set({ ...emptyDraft(), name: row.id, protocol: row.protocol, models: row.default_model, baseUrl: row.base_url });
    browsePresets.set(false);
  }

  function buildConfig(value: Draft, editing: Provider | null) {
    const models = value.models.split(",").map((model) => model.trim()).filter(Boolean);
    const protocol = value.protocol.trim();
    if (!value.name.trim() || !protocol || !models.length) {
      throw new Error(label("Provider name, protocol and at least one model are required.", "请输入提供商名称、协议和至少一个模型。"));
    }
    const limits: Partial<Record<AdvancedKey, number>> = {};
    for (const [key, en, zh, integer, min] of advancedFields) {
      const raw = value.advanced[key]?.trim();
      if (!raw) continue;
      const number = Number(raw);
      if (!Number.isFinite(number) || number < min || (integer && !Number.isSafeInteger(number)) || (key === "top_p" && number > 1)) {
        throw new Error(label(`Invalid ${en}.`, `${zh}的值无效。`));
      }
      limits[key] = number;
    }
    const overrides = value.modelDefs?.map((item) => {
      const fields = { ...item };
      for (const key of ["context_window", "max_output_tokens"] as const) {
        if (fields[key] === undefined) continue;
        const number = Number(fields[key]);
        if (!Number.isSafeInteger(number) || number < 1 || number > 0xffffffff) {
          throw new Error(label(`Invalid token limit for ${item.id}.`, `${item.id} 的 Token 上限无效。`));
        }
        fields[key] = number;
      }
      return fields;
    });
    return { protocol, models, enabled: value.enabled, color: editing?.color, ...limits,
      base_url: value.baseUrl.trim() || undefined, api_key: value.apiKey.trim() || undefined, model_defs: overrides };
  }

  function patchOverride(id: string, key: "name" | "base_url" | "context_window" | "max_output_tokens", value: string) {
    draft.update((current) => {
      if (!current) return current;
      const overrides = current.modelDefs ?? selected()?.model_defs ?? [];
      const previous = overrides.find((item) => item.id === id) ?? { id };
      const next = { ...previous, [key]: value.trim() || undefined };
      return { ...current, modelDefs: [...overrides.filter((item) => item.id !== id), next] };
    });
  }

  function saveDraft() {
    return request(async () => {
      const value = draft();
      if (!value) return;
      const name = value.name.trim();
      const editing = selected();
      const config = buildConfig(value, editing);
      const method = editing ? "providers.update" : "providers.create";
      const receipt = await sdk.invoke(method, { name: editing?.name ?? name, config }) as { ok?: boolean } | null;
      if (receipt?.ok !== true) throw new Error("Provider write unconfirmed");
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      if (!rows.some((item) => item.name === name) || row.enabled !== value.enabled ||
          row.provider_type?.toLowerCase() !== config.protocol.toLowerCase() ||
          (!!config.base_url && row.base_url !== config.base_url) ||
          row.models.length !== config.models.length || row.models.some((model, index) => model !== config.models[index]) ||
          (config.api_key && !row.has_api_key) ||
          advancedFields.some(([key]) => config[key] !== undefined && Math.abs((row[key] ?? -1) - config[key]!) > 0.000001) ||
          config.model_defs?.some((expected) => {
            const saved = row.model_defs?.find((item) => item.id === expected.id);
            return !saved || saved.name !== expected.name || saved.base_url !== expected.base_url ||
              saved.context_window !== expected.context_window || saved.max_output_tokens !== expected.max_output_tokens;
          })) {
        status.set(label("The Gateway reports different provider settings. Review the saved values before retrying.",
          "网关报告的设置不同。请检查已保存的值后重试。"));
        return;
      }
      draft.set(null);
      draftAtOpen = null;
      status.set(label("Model provider saved.", "已保存模型提供商。"));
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
      if (!remaining) detailOpen.set(false);
      status.set(remaining ? label("The Gateway still lists this model provider.", "网关仍列出此模型提供商。") : label("Model provider deleted.", "已删除模型提供商。"));
    });
  }

  function testProvider() {
    const row = selected();
    const editing = draft();
    const value = editing ?? (row ? providerDraft(row) : null);
    if (!value) return;
    return request(async () => {
      const config = buildConfig(value, row);
      const result = await sdk.invoke("providers.test", { name: row?.name, config }) as { success?: boolean; error?: string };
      if (!active()) return;
      if (result?.success !== true) throw new Error(result?.error ?? label("Provider test failed.", "提供商测试失败。"));
      if (!row || editing) {
        status.set(label("Draft connection test succeeded.", "草稿连接测试成功。"));
        return;
      }
      const [confirmed, rows] = await Promise.all([readProvider(row.name), readList()]);
      if (!active()) return;
      selected.set(confirmed);
      providers.set(rows);
      status.set(confirmed.verified ? label("Connection test succeeded.", "连接测试成功。")
        : label("The Gateway has not confirmed verification.", "网关尚未确认连接已验证。"));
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
    const preset = oauthTarget();
    if (!preset) return;
    return request(async () => {
      await sdk.invoke(method, { provider: preset.id });
      await readOAuth(preset);
      const rows = await readList();
      if (!active()) return;
      providers.set(rows);
      selected.set(rows.find((row) => presetMatches(preset, row.name)) ?? null);
      status.set(oauth()?.connected ? label("OAuth connected.", "OAuth 已连接。") : label("OAuth is not connected.", "OAuth 未连接。"));
    });
  }

  void list();
  const directory = () => <View class="gap-3">
    <If when={oauthEntries().length > 0}>
      <ProviderSectionTitle>{label("Sign in with an account", "使用账户登录")}</ProviderSectionTitle>
      <Each of={oauthEntries()} key={(entry) => entry.id}>{(entry) => <ProviderDirectoryRow
        title={entry().display_name} subtitle={label("Account sign-in", "账户登录")} color={entry().color}
        badge={entry().has_api_key ? label("Connected", "已连接") : undefined} selected={oauthTarget()?.id === entry().id}
        disabled={locked() || !!draft()} onPress={() => void open(providers()?.find((row) => presetMatches(entry(), row.name))?.name ?? "", entry())} />}</Each>
    </If>
    <ProviderSectionTitle>{label("Configured providers", "已配置提供商")}</ProviderSectionTitle>
    <Input class={modelSettingsInput} accessibilityLabel={label("Filter model providers", "筛选模型提供商")}
      placeholder={label("Search providers or models…", "搜索服务商或模型…")} value={directoryQuery()}
      onChange={({ value }) => directoryQuery.set(value)} />
    <If when={!providers() && busy()}><Text class="text-muted-foreground">{label("Loading model providers…", "正在加载模型提供商…")}</Text></If>
    <If when={providers()?.length === 0}><Text class="text-muted-foreground">{label("No configured providers.", "尚未配置提供商。")}</Text></If>
    <Each of={(providers() ?? []).filter((row) => presetFor(row.name)?.auth_kind !== "oauth" &&
      matches(directoryQuery(), row.name, ...(presetFor(row.name)?.aliases ?? row.aliases ?? []), ...row.models))}
      key={(row) => row.name}>{(row) => <ProviderDirectoryRow title={row().name} color={row().color || presetFor(row().name)?.color}
        subtitle={row().models[0] || row().provider_type}
        badge={row().is_default ? label("Default", "默认") : row().verified ? label("Verified", "已验证") : undefined}
        selected={selected()?.name === row().name} onPress={() => void open(row().name)} disabled={locked() || !!draft()} />}</Each>
    <AddProviderRow label={label("Add model provider", "添加模型提供商")} onPress={() => startDraft()} disabled={locked() || !!draft() || !providers()} />
    <Button class={`${modelSettingsButton} self-start`} onPress={() => void list()} disabled={locked() || !!draft()}><Text>{label("Refresh model providers", "刷新模型提供商")}</Text></Button>
  </View>;

  const detail = () => <View class="gap-4">
      <If when={!selected() && !draft() && !oauthTarget()}><ProviderDetailEmpty title={label("Select a provider to view details", "选择提供商以查看详情")} /></If>
      <If when={props.wide() && (selected() || draft() || oauthTarget())}>
        <Button class={`${modelSettingsButton} self-start`} accessibilityLabel={backLabel()} disabled={locked()} onPress={requestBack}><Text>{backLabel()}</Text></Button>
      </If>
      <If when={confirmDiscard()}>
        <View class="gap-2 rounded-(--radius) border border-border p-3">
          <Text>{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button class={modelSettingsButton} onPress={() => confirmDiscard.set(false)}><Text>{label("Keep editing", "继续编辑")}</Text></Button>
            <Button class={modelSettingsButton} disabled={busy()} onPress={closeDetail}><Text>{label("Discard changes", "丢弃更改")}</Text></Button>
          </View>
        </View>
      </If>
      <If when={oauthTarget()}>{(account) => <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
        <Text class="text-lg font-semibold text-foreground">{account().display_name}</Text>
        <Text class="text-sm text-muted-foreground">{oauth()?.connected ? label("OAuth connected", "OAuth 已连接")
          : oauth() ? label("OAuth disconnected", "OAuth 未连接") : label("OAuth status unavailable", "无法读取 OAuth 状态")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={modelSettingsButton} disabled={busy()} onPress={() => void oauthAction("providers.oauthLogin")}><Text>{label("Connect OAuth provider", "连接 OAuth 提供商")}</Text></Button>
          <Button class={modelSettingsButton} disabled={busy() || oauth()?.connected !== true} onPress={() => void oauthAction("providers.oauthLogout")}><Text>{label("Disconnect OAuth provider", "断开 OAuth 提供商")}</Text></Button>
        </View>
      </View>}</If>
      <If when={selected()}>
        {(row) => <View class="gap-4">
          <View class="gap-1 border-b border-border pb-4">
            <Text class="text-xl font-semibold text-foreground">{row().name}</Text>
            <Text class="text-sm text-muted-foreground">{row().provider_type ?? label("Provider", "提供商")} · {row().enabled ? label("Enabled", "已启用") : label("Disabled", "已禁用")}</Text>
          </View>
          <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
            <ProviderSectionTitle>{label("Connection status", "连接状态")}</ProviderSectionTitle>
            <Text>{row().has_api_key ? label("API key configured", "已配置 API 密钥") : label("No API key configured", "未配置 API 密钥")}</Text>
            <Text>{row().verified ? label("Verified", "已验证") : label("Connection test required", "需要测试连接")}</Text>
          </View>
          <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
            <ProviderSectionTitle>{label("Models", "模型")}</ProviderSectionTitle>
            <Text>{row().models.length > 0 ? row().models.join(", ") : label("No models configured", "尚未配置模型")}</Text>
          </View>
          <If when={!draft()}>
            <Button class={modelSettingsButton} disabled={busy()} onPress={() => startDraft(row())}><Text>{label("Edit model provider", "编辑模型提供商")}</Text></Button>
            <Button class={modelSettingsButton} disabled={busy()} onPress={() => void testProvider()}><Text>{label("Test model provider connection", "测试模型提供商连接")}</Text></Button>
            <Button class={modelSettingsButton} disabled={busy()} onPress={() => void refreshModels()}><Text>{label("Refresh provider model catalog", "刷新提供商模型目录")}</Text></Button>
            <If when={catalog().length > 0}><Text>{label("Discovered models", "发现的模型")} · {catalog().join(", ")}</Text></If>
            <Button class={modelSettingsButton} disabled={busy() || confirmDelete()} onPress={() => confirmDelete.set(true)}><Text>{label("Delete model provider", "删除模型提供商")}</Text></Button>
            <If when={confirmDelete()}><View class="gap-2">
              <Text>{`Delete ${row().name}?`}</Text>
              <Button class={modelSettingsButton} disabled={busy()} onPress={() => void remove()}><Text>{label("Confirm provider deletion", "确认删除提供商")}</Text></Button>
              <Button class={modelSettingsButton} disabled={busy()} onPress={() => confirmDelete.set(false)}><Text>{label("Cancel provider deletion", "取消删除提供商")}</Text></Button>
            </View></If>
          </If>
          <If when={row().is_default} else={<Button class={modelSettingsButton} disabled={busy() || !row().verified} onPress={() => void setDefault(row().name)}><Text>{label("Set default provider", "设为默认提供商")}</Text></Button>}><Text>{label("Default provider", "默认提供商")}</Text></If>
        </View>}
      </If>
      <If when={draft()}>{(value) => <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
        <Text class="text-lg font-semibold text-foreground">{selected() ? label("Provider configuration", "提供商配置") : label("Add Custom Provider", "添加自定义提供商")}</Text>
        <If when={!selected()}>
          <Button class={modelSettingsButton} disabled={busy()} onPress={() => void loadPresets()}><Text>{label("Browse provider presets", "浏览提供商预设")}</Text></Button>
          <If when={browsePresets() && presets() ? presets() : null}>{(rows) => <View class="gap-2">
            <Input class={modelSettingsInput} accessibilityLabel={label("Filter provider presets", "筛选提供商预设")} value={presetQuery()} onChange={({ value: input }) => presetQuery.set(input)} />
            <Each of={rows().filter((preset) => preset.auth_kind !== "oauth" && preset.protocol !== "moa" &&
              !providers()?.some((row) => presetMatches(preset, row.name)) && matches(presetQuery(), preset.display_name, preset.id, ...(preset.aliases ?? [])))}
              key={(preset) => preset.id}>{(preset) => <ProviderDirectoryRow title={preset().display_name} subtitle={preset().default_model}
                color={preset().color} disabled={busy()} onPress={() => choosePreset(preset())} />}</Each>
          </View>}</If>
          <Text class="text-sm text-foreground">{label("Provider name", "提供商名称")}</Text>
          <Input class={modelSettingsInput} accessibilityLabel={label("Provider name", "提供商名称")} value={value().name} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, name: next }))} />
        </If>
        <Text class="text-sm text-foreground">{label("Provider protocol", "提供商协议")}</Text>
        <ProviderProtocolPicker protocol={value().protocol} chinese={props.chinese()} disabled={busy()}
          select={(protocol) => draft.update((d) => d && ({ ...d, protocol }))} />
        <Text class="text-sm text-foreground">{label("Provider models, comma-separated", "提供商模型，用逗号分隔")}</Text>
        <Input class={modelSettingsInput} accessibilityLabel={label("Provider models", "提供商模型")} value={value().models} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, models: next }))} />
        <Text class="text-sm text-foreground">{label("Provider base URL", "提供商基础地址")}</Text>
        <Input class={modelSettingsInput} accessibilityLabel={label("Provider base URL", "提供商基础地址")} value={value().baseUrl} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, baseUrl: next }))} />
        <Text class="text-sm text-foreground">{label("Provider API key", "提供商 API 密钥")}</Text>
        <Input class={modelSettingsInput} accessibilityLabel={label("Provider API key", "提供商 API 密钥")} masked value={value().apiKey} disabled={busy()} onChange={({ value: next }) => draft.update((d) => d && ({ ...d, apiKey: next }))} />
        <If when={selected()?.has_api_key}><Text>{label("An API key is stored. Leave blank to keep it.", "已有保存的 API 密钥。留空可保留原密钥。")}</Text></If>
        <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={value().enabled} disabled={busy()} onChange={({ checked }) => draft.update((d) => d && ({ ...d, enabled: checked }))}><Text>{label("Provider enabled", "启用提供商")}</Text></Checkbox>
        <Button class={`${modelSettingsButton} self-start`} disabled={locked()} onPress={() => advanced.set(!advanced())}>
          <Text>{label("Advanced provider settings", "高级提供商设置")}</Text>
        </Button>
        <If when={advanced()}><View class="gap-3">
          <Each of={advancedFields} key={(field) => field[0]}>{(field) => <View class="gap-1">
            <Text class="text-sm text-foreground">{label(field()[1], field()[2])}</Text>
            <Input class={modelSettingsInput} accessibilityLabel={label(field()[1], field()[2])} value={value().advanced[field()[0]] ?? ""} disabled={locked()}
              onChange={({ value: input }) => draft.update((current) => current && ({ ...current, advanced: { ...current.advanced, [field()[0]]: input } }))} />
          </View>}</Each>
          <Text class="font-semibold text-foreground">{label("Per-model overrides", "按模型覆盖")}</Text>
          <Each of={[...new Set(value().models.split(",").map((model) => model.trim()).filter(Boolean))]} key={(model) => model}>{(model) => {
            const modelOverride = () => (value().modelDefs ?? selected()?.model_defs)?.find((item) => item.id === model());
            return <View class="gap-1 rounded-(--radius) border border-border p-2">
              <Text class="text-sm font-medium text-foreground">{model()}</Text>
              <Input class={modelSettingsInput} accessibilityLabel={`${model()} · ${label("Display name", "显示名称")}`} value={modelOverride()?.name ?? ""}
                disabled={locked()} onChange={({ value: input }) => patchOverride(model(), "name", input)} />
              <Input class={modelSettingsInput} accessibilityLabel={`${model()} · ${label("Base URL", "基础地址")}`} value={modelOverride()?.base_url ?? ""}
                disabled={locked()} onChange={({ value: input }) => patchOverride(model(), "base_url", input)} />
              <Input class={modelSettingsInput} accessibilityLabel={`${model()} · ${label("Context window", "上下文窗口")}`} value={String(modelOverride()?.context_window ?? "")}
                disabled={locked()} onChange={({ value: input }) => patchOverride(model(), "context_window", input)} />
              <Input class={modelSettingsInput} accessibilityLabel={`${model()} · ${label("Maximum output tokens", "最大输出 Token")}`} value={String(modelOverride()?.max_output_tokens ?? "")}
                disabled={locked()} onChange={({ value: input }) => patchOverride(model(), "max_output_tokens", input)} />
            </View>;
          }}</Each>
        </View></If>
        <View class="flex-row flex-wrap gap-2">
          <Button class={modelSettingsSave} disabled={locked()} onPress={() => void saveDraft()}><Text class="text-primary-foreground">{label("Save model provider", "保存模型提供商")}</Text></Button>
          <Button class={modelSettingsButton} disabled={locked()} onPress={() => void testProvider()}><Text>{label("Test draft connection", "测试草稿连接")}</Text></Button>
          <Button class={modelSettingsButton} disabled={locked()} onPress={requestBack}><Text>{label("Cancel provider edit", "取消编辑提供商")}</Text></Button>
        </View>
      </View>}</If>
    </View>;

  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="providers" chinese={props.chinese} wide={props.wide} detailOpen={detailOpen}
      onBack={requestBack} backLabel={backLabel} backDisabled={locked} list={directory} detail={detail} />
    <If when={status()}><Text class="border-t border-border px-6 py-2 text-sm text-muted-foreground" accessibilityLiveRegion="polite">{status()}</Text></If>
  </View>;
}
