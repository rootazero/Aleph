import { computed, signal, Text, View } from "nsh";
import { Checkbox, Slider } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { ListFilter } from "./ListFilter";
import {
  AddProviderRow, ModelSettingsLayout, ProviderDirectoryRow, ProviderSectionTitle,
  modelSettingsCheck, modelSettingsIndicator, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import { SettingsButton, SettingsChoices, SettingsGroup, SettingsInput, SettingsRow } from "./SettingsControls";
import {
  integer, privacyFields, providerAppearance, providerDraft, providerLabel, providerPatch,
  type Localize, type Preset, type Provider, type ProviderConfig, type ProviderDraft, type SearchConfig,
} from "./searchSettings";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Lane = "search" | "fetch";
type Selection = { kind: "global" } | { kind: "provider"; lane: Lane; name: string; custom?: true };
type GlobalDraft = Partial<Pick<SearchConfig, "enabled" | typeof privacyFields[number][0]>> & {
  max_results?: string;
  timeout_seconds?: string;
};
type WriteReceipt = { success: boolean; reload_impact?: { kind: string } };
type ProbeReceipt = { success: boolean; verified?: boolean; message: string };
type Readback = { message: string; reset?: () => void; shared?: boolean; restart?: boolean };

function configResource<T extends ProviderConfig>(sdk: PanelSdk, lane: Lane) {
  const value = signal<T | null>(null);
  const loading = signal(false);
  const error = signal("");
  const readback = signal<Readback | null>(null);
  let generation = 0;
  async function read(): Promise<boolean> {
    const request = ++generation;
    loading.set(true);
    error.set("");
    try {
      const response = await sdk.invoke(`${lane}_config.get`, {}) as T;
      if (!sdk.active() || request !== generation) return false;
      if (!Array.isArray(response?.backends)) throw new Error("Invalid provider settings response");
      value.set(response);
      return true;
    } catch (failure) {
      if (sdk.active() && request === generation) error.set(String(failure instanceof Error ? failure.message : failure));
      return false;
    } finally {
      if (sdk.active() && request === generation) loading.set(false);
    }
  }
  return { value, read, loading, error, readback };
}

export function GatewaySearch(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const { sdk } = props;
  const t: Localize = (english, chinese) => props.chinese() ? chinese : english;
  const presets = PanelModel.searchPresets() as Preset[];
  const presetByName = new Map(presets.map(row => [row.name, row]));
  const search = configResource<SearchConfig>(sdk, "search");
  const fetch = configResource<ProviderConfig>(sdk, "fetch");
  const selection = signal<Selection | null>(null);
  const draft = signal(providerDraft(undefined, undefined, "", false));
  const original = signal<Provider | undefined>(undefined);
  const globals = signal<GlobalDraft>({});
  const filter = signal("");
  const catalogOverride = signal<boolean | null>(null);
  const confirmRemove = signal(false);
  const busy = signal(false);
  const notice = signal("");
  const restart = signal(false);
  const actionError = signal("");
  const searchRows = computed(() => search.value()?.backends ?? []);
  const fetchRows = computed(() => fetch.value()?.backends ?? []);
  const catalogOpen = computed(() => catalogOverride() ?? searchRows().length === 0);
  const configuredNames = computed(() => new Set(searchRows().map(row => row.name)));
  const catalog = computed(() => {
    const query = filter().trim().toLowerCase();
    return presets.filter(preset => !configuredNames().has(preset.name) &&
      `${preset.name} ${providerLabel(preset)} ${providerAppearance(preset.name, t).subtitle ?? ""}`.toLowerCase().includes(query));
  });
  const selectedLane = () => {
    const page = selection();
    return page?.kind === "provider" ? page.lane : "search";
  };
  const resource = (lane: Lane) => lane === "search" ? search : fetch;
  const selectedProvider = computed(() => {
    const page = selection();
    if (page?.kind !== "provider" || page.custom) return undefined;
    return (page.lane === "search" ? searchRows() : fetchRows()).find(row => row.name === page.name);
  });
  const chosenPreset = () => presetByName.get(draft().type);
  const editable = () => {
    const state = resource(selectedLane());
    return state.value()?.supports_patch_v1 === true && !state.loading() && !state.error();
  };
  const disabled = () => busy() || !editable() || !!resource(selectedLane()).readback();
  const label = (name: string, type = name) => {
    const preset = presetByName.get(type);
    return preset && type === name ? providerLabel(preset) : name === "crawl4ai" ? "Crawl4AI" : name;
  };
  const isSearch = () => selectedLane() === "search";
  const shared = () => !isSearch() && draft().name === "firecrawl";
  const supported = () => isSearch() ? !!chosenPreset() : draft().type === "crawl4ai" || shared();
  const defaultProvider = () => search.value()?.default_provider ?? "";

  function resetProvider() {
    const page = selection();
    if (page?.kind !== "provider") return;
    const row = selectedProvider();
    original.set(row);
    const preset = page.lane === "search" ? presetByName.get(row?.provider_type ?? page.name) : undefined;
    draft.set(providerDraft(row, preset, page.name, page.lane === "fetch"));
  }

  function open(page: Selection | null) {
    if (busy()) return;
    selection.set(page);
    confirmRemove.set(false);
    actionError.set("");
    notice.set("");
    globals.set({});
    if (page?.kind === "provider") resetProvider();
    else draft.set(providerDraft(undefined, undefined, "", false));
  }

  function setDraft<K extends keyof ProviderDraft>(field: K, value: ProviderDraft[K]) {
    draft.set({ ...draft(), [field]: value });
  }

  function chooseType(type: string) {
    if (disabled()) return;
    draft.set(providerDraft(undefined, presetByName.get(type), draft().name, false));
  }

  function setGlobal<K extends keyof GlobalDraft>(key: K, value: GlobalDraft[K]) {
    globals.set({ ...globals(), [key]: value });
  }

  function badge(row: Provider, lane: Lane) {
    if (lane === "search" && row.name === defaultProvider()) return t("Default", "默认");
    return row.verified ? t("Verified", "已验证") : t("Configured", "已配置");
  }

  function picked(lane: Lane, name: string) {
    const page = selection();
    return page?.kind === "provider" && page.lane === lane && page.name === name;
  }

  async function run(action: () => Promise<void>) {
    if (busy()) return;
    busy.set(true);
    notice.set("");
    actionError.set("");
    try {
      await action();
    } catch (failure) {
      if (sdk.active()) actionError.set(failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (sdk.active()) busy.set(false);
    }
  }

  async function reconcile(lane: Lane) {
    const state = resource(lane);
    const pending = state.readback();
    if (!pending || !(await state.read()) || !sdk.active()) return;
    const { message, shared, reset } = pending;
    if (shared) void fetch.read();
    state.readback.set(null);
    reset?.();
    notice.set(message);
    if (pending.restart) restart.set(true);
  }

  async function write(lane: Lane, method: string, fields: Record<string, unknown>, readback: Readback) {
    const state = resource(lane);
    const beforeWrite = selection();
    const reset = () => { if (selection() === beforeWrite) readback.reset?.(); };
    const uncertain = t("Read the current Gateway settings to confirm whether the write was applied.", "请读回 Gateway 当前设置以确认写入是否生效。");
    let receipt: WriteReceipt;
    try {
      receipt = await sdk.invoke(method, { ...fields, idempotency_key: newIdempotencyKey() }) as WriteReceipt;
    } catch (failure) {
      if (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE) {
        if (sdk.active()) state.readback.set({ ...readback, message: uncertain, reset: undefined });
      }
      throw failure;
    }
    if (!sdk.active()) return;
    if (receipt?.success !== true) {
      state.readback.set({ ...readback, message: uncertain, reset: undefined });
      return;
    }
    state.readback.set({ ...readback, reset, restart: receipt.reload_impact?.kind === "restart" });
    await reconcile(lane);
  }

  function update(lane: Lane, patch: Record<string, unknown>, readback: Readback) {
    return write(lane, `${lane}_config.update`, { patch }, readback);
  }

  function settingsSummary(config: SearchConfig) {
    const state = config.enabled ? t("Enabled", "已启用") : t("Disabled", "未启用");
    const row = config.backends.find(backend => backend.name === config.default_provider);
    const name = row ? label(row.name, row.provider_type) : config.default_provider;
    return `${state} · ${name || t("No default", "未设置默认服务")} · ${t(`${config.max_results} results`, `${config.max_results} 条结果`)} · ${config.timeout_seconds}s`;
  }

  async function saveGlobal() {
    const current = search.value();
    if (!editable() || search.readback() || !current) return;
    const changes = globals();
    const patch: Record<string, unknown> = {};
    for (const key of ["enabled", ...privacyFields.map(field => field[0])] as const) {
      if (changes[key] !== undefined && changes[key] !== !!current[key]) patch[key] = changes[key];
    }
    const maxResults = changes.max_results === undefined ? current.max_results
      : integer(changes.max_results, 1, 100, t("Maximum search results", "搜索结果上限"), t);
    const timeout = changes.timeout_seconds === undefined ? current.timeout_seconds
      : integer(changes.timeout_seconds, 1, 300, t("Search timeout", "搜索超时"), t);
    if (maxResults !== current.max_results) patch.max_results = maxResults;
    if (timeout !== current.timeout_seconds) patch.timeout_seconds = timeout;
    if (!Object.keys(patch).length) return;
    await update("search", patch, { message: t("Search settings saved.", "搜索设置已保存。"), reset: () => globals.set({}) });
  }

  function connectionFields() {
    const row = original();
    const values = providerPatch(draft(), row, chosenPreset(), !isSearch(), t);
    if (isSearch() && !row && configuredNames().has(String(values.name))) {
      throw new Error(t("This provider name already exists.", "此服务名称已存在。"));
    }
    return values;
  }

  async function saveProvider() {
    if (!editable() || !supported() || shared()) return;
    const lane = selectedLane();
    const fields = connectionFields();
    if (selectedProvider() && Object.keys(fields).length === 1) return;
    const name = String(fields.name);
    await update(lane, { backends: [fields] }, {
      message: t("Provider saved.", "服务已保存。"), shared: lane === "search" && name === "firecrawl",
      reset: () => { selection.set({ kind: "provider", lane, name }); resetProvider(); },
    });
  }

  async function testProvider() {
    if (!editable() || !supported() || (shared() && !selectedProvider()?.has_api_key)) return;
    const lane = selectedLane();
    const row = selectedProvider();
    const values = shared() ? { name: "firecrawl" } : connectionFields();
    const saved = !!row && Object.keys(values).length === 1;
    if (!saved && "allow_private_upstream" in values) {
      throw new Error(t("Save the private upstream setting before testing.", "请先保存私网上游设置，再测试连接。"));
    }
    const status = t("Read current settings to confirm the saved verification.", "请读回当前设置以确认持久验证状态。");
    let result: ProbeReceipt;
    try {
      result = await sdk.invoke(`${lane}_config.test`, {
        ...values, mode: saved ? "saved" : "draft", idempotency_key: newIdempotencyKey(),
      }) as ProbeReceipt;
    } catch (failure) {
      if (saved && sdk.active() && (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE)) {
        resource(lane).readback.set({ message: status });
      }
      throw failure;
    }
    if (!sdk.active()) return;
    if (!result?.success) throw new Error(result?.message ?? t("Connection test failed.", "连接测试失败。"));
    if (!saved) {
      notice.set(t("Draft connection succeeded. Save and test it to verify the provider.", "草稿连接成功。请保存后再次测试，以验证此服务。"));
      return;
    }
    resource(lane).readback.set({ message: result.verified
      ? t("Saved connection verified.", "已验证保存的连接。")
      : t("Connection succeeded. Read back the current saved configuration.", "连接成功，已读回当前保存的配置。") });
    await reconcile(lane);
  }

  async function setDefault() {
    const row = selectedProvider();
    if (!row?.verified || row.name === defaultProvider() || !editable() || !supported()) return;
    await update("search", { default_provider: row.name }, { message: t("Default provider saved.", "默认服务已保存。") });
  }

  async function removeProvider() {
    const row = selectedProvider();
    if (!row || row.name === defaultProvider() || !editable()) return;
    await write("search", "search_config.deleteBackend", { name: row.name }, {
      message: t("Provider removed.", "服务已移除。"), shared: row.name === "firecrawl", reset: () => {
        selection.set(null);
        catalogOverride.set(true);
        confirmRemove.set(false);
        resetProvider();
      },
    });
  }

  function resourceStatus(lane: Lane) {
    const state = resource(lane);
    return <View class="gap-2">
      <If when={state.loading()}><Text class="text-sm text-muted-foreground">{t("Loading…", "正在加载…")}</Text></If>
      <If when={state.value() && state.value()?.supports_patch_v1 !== true}>
        <Text class="text-sm text-muted-foreground">{t("Upgrade the Gateway to edit or test these settings.", "请升级 Gateway 以编辑或测试这些设置。")}</Text>
      </If>
      <If when={state.error() && !state.readback()}>
        <Text class="text-sm text-destructive">{state.error()}</Text>
        <SettingsButton label={lane === "search" ? t("Retry Search", "重试搜索设置") : t("Retry Fetch", "重试抓取设置")}
          disabled={busy() || state.loading()} onPress={() => void state.read()} />
      </If>
      <If when={state.readback() && (selectedLane() !== lane || (!props.wide() && !selection()))}>
        <SettingsButton label={t("Retry readback", "重试读回")} disabled={busy()} onPress={() => void run(() => reconcile(lane))} />
      </If>
    </View>;
  }

  function renderList() {
    return <>
      <If when={!props.wide() && !selection()}>{operationStatus}</If>
      <ProviderSectionTitle>{t("Search providers", "搜索服务")}</ProviderSectionTitle>
      {resourceStatus("search")}
      <If when={search.value()}>
        <Each of={searchRows()} key={row => row.name}>{row => {
          const name = () => row().name;
          const type = () => row().provider_type ?? name();
          return <ProviderDirectoryRow title={label(name(), type())} {...providerAppearance(type(), t)}
            badge={badge(row(), "search")} selected={picked("search", name())} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: name() })} />;
        }}</Each>
        <SettingsButton label={catalogOpen() ? t("Hide provider catalog", "收起服务目录") : t("Browse provider catalog", "浏览服务目录")}
          onPress={() => catalogOverride.set(!catalogOpen())} />
        <If when={catalogOpen()}>
          <ListFilter label={t("Filter search providers", "筛选搜索服务")} value={filter} onChange={filter.set}
            onSubmit={() => { const first = catalog()[0]; if (first) open({ kind: "provider", lane: "search", name: first.name }); }} />
          <Each of={catalog()} key={row => row.name}>{row => (
            <ProviderDirectoryRow title={providerLabel(row())} {...providerAppearance(row().name, t)}
              selected={picked("search", row().name)} disabled={busy()} onPress={() => open({ kind: "provider", lane: "search", name: row().name })} />
          )}</Each>
          <If when={!catalog().length}><Text class="text-sm text-muted-foreground">{t("No matching presets.", "没有匹配的预设。")}</Text></If>
          <AddProviderRow label={t("Add custom search provider", "添加自定义搜索服务")} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: "", custom: true })} />
        </If>
        <ProviderDirectoryRow title={t("Search settings", "搜索设置")} subtitle={settingsSummary(search.value()!)}
          selected={selection()?.kind === "global"} disabled={busy()} onPress={() => open({ kind: "global" })} />
      </If>
      <ProviderSectionTitle>{t("URL Fetch providers", "URL 抓取服务")}</ProviderSectionTitle>
      {resourceStatus("fetch")}
      <If when={fetch.value()}>
        <Each of={fetchRows()} key={row => row.name}>{row => (
          <ProviderDirectoryRow title={row().name === "firecrawl" ? t("Firecrawl Fetch", "Firecrawl 抓取") : label(row().name, row().provider_type)} badge={badge(row(), "fetch")}
            selected={picked("fetch", row().name)} disabled={busy()} onPress={() => open({ kind: "provider", lane: "fetch", name: row().name })} />
        )}</Each>
        <If when={!fetchRows().some(row => row.name === "crawl4ai")}>
          <AddProviderRow label={t("Add Crawl4AI", "添加 Crawl4AI")} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "fetch", name: "crawl4ai" })} />
        </If>
        <If when={!fetchRows().some(row => row.name === "firecrawl")}>
          <ProviderDirectoryRow title={t("Firecrawl Fetch", "Firecrawl 抓取")} subtitle={t("Shares its Search connection", "共享搜索连接")}
            selected={picked("fetch", "firecrawl")} disabled={busy()} onPress={() => open({ kind: "provider", lane: "fetch", name: "firecrawl" })} />
        </If>
      </If>
    </>;
  }

  function renderGlobals() {
    return <If when={search.value()}>{current => <>
      <Text class="text-lg font-semibold">{t("Search settings", "搜索设置")}</Text>
      <SettingsGroup>
        <SearchToggle label={t("Enable search", "启用搜索")} checked={() => globals().enabled ?? current().enabled}
          disabled={disabled} change={checked => setGlobal("enabled", checked)} />
        <NumberField label={t("Maximum search results", "搜索结果上限")} sliderLabel={t("Maximum search results range", "搜索结果上限滑块")}
          value={() => globals().max_results ?? String(current().max_results)} change={value => setGlobal("max_results", value)}
          min={1} max={20} step={1} disabled={disabled} />
        <NumberField label={t("Search timeout (seconds)", "搜索超时（秒）")} sliderLabel={t("Search timeout range", "搜索超时滑块")}
          value={() => globals().timeout_seconds ?? String(current().timeout_seconds)} change={value => setGlobal("timeout_seconds", value)}
          min={5} max={60} step={5} disabled={disabled} />
      </SettingsGroup>
      <SettingsGroup title={t("Personal information filtering", "个人信息过滤")}>
        <Each of={privacyFields} key={field => field[0]}>{field => <SearchToggle label={t(field()[1], field()[2])}
          checked={() => globals()[field()[0]] ?? !!current()[field()[0]]} disabled={disabled}
          change={checked => setGlobal(field()[0], checked)} />}</Each>
      </SettingsGroup>
      <SettingsButton label={t("Save search settings", "保存搜索设置")} tone="primary" disabled={disabled() || !Object.keys(globals()).length}
        onPress={() => void run(saveGlobal)} />
    </>}</If>;
  }

  function renderProvider() {
    const kind = () => draft().type;
    const title = () => draft().name || t("Custom search provider", "自定义搜索服务");
    const apiKeyLabel = () => t("API key", "API 密钥");
    const subtitle = () => isSearch() ? providerAppearance(kind(), t).subtitle : undefined;
    const storeHint = () => selectedProvider()?.has_api_key ? t("Stored key · leave blank to keep", "已保存密钥，留空以保留") : undefined;
    const adding = () => selectedProvider() === undefined;
    const isCustom = () => { const page = selection(); return page?.kind === "provider" && page.custom; };
    const choices = presets.map(preset => ({ value: preset.name, label: providerLabel(preset), chinese: providerLabel(preset) }));
    return <>
      <View class="gap-1">
        <Text class="text-lg font-semibold">{label(title(), kind())}</Text>
        <If when={subtitle()}><Text class="text-sm text-muted-foreground">{subtitle()}</Text></If>
        <If when={selectedProvider()}>{row => <Text class="text-sm text-muted-foreground">{badge(row(), selectedLane())}</Text>}</If>
      </View>
      <If when={isCustom()}>
        <SettingsGroup title={t("Provider type", "服务类型")}>
          <If when={editable()}>
            <SettingsChoices choices={choices} title="Provider type" chineseTitle="服务类型" chinese={props.chinese}
              selected={kind} change={chooseType} gap={() => "gap-2"} />
          </If>
          <LabeledInput label={t("Provider name", "服务名称")} value={() => draft().name} disabled={disabled} change={value => setDraft("name", value)} />
        </SettingsGroup>
      </If>
      <If when={shared()}>
        <SettingsGroup>
          <Text>{t("Firecrawl uses the endpoint and API key from Search settings.", "Firecrawl 使用搜索设置中的地址和 API 密钥。")}</Text>
          <If when={selectedProvider()?.base_url}><Text class="text-sm text-muted-foreground">{selectedProvider()?.base_url}</Text></If>
          <Text class="text-sm text-muted-foreground">{selectedProvider()?.has_api_key ? t("Shared key configured", "已配置共享密钥") : t("Shared key required", "需要共享密钥")}</Text>
          <SettingsButton label={t("Open Firecrawl Search settings", "打开 Firecrawl 搜索设置")} disabled={!search.value() || busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: "firecrawl" })} />
        </SettingsGroup>
      </If>
      <If when={!shared() && supported()}>
        <SettingsGroup title={t("Connection", "连接")}>
          <If when={!isSearch() || chosenPreset()?.needsApiKey || selectedProvider()?.has_api_key}>
            <LabeledInput label={apiKeyLabel()} value={() => draft().apiKey} masked disabled={disabled}
              placeholder={() => storeHint() ?? chosenPreset()?.apiKeyPlaceholder ?? undefined} change={value => setDraft("apiKey", value)} />
          </If>
          <If when={!isSearch() || chosenPreset()?.defaultBaseUrl || chosenPreset()?.needsBaseUrl || selectedProvider()?.base_url}>
            <LabeledInput label="Base URL" value={() => draft().baseUrl} disabled={disabled}
              placeholder={() => chosenPreset()?.defaultBaseUrl ?? undefined} change={value => setDraft("baseUrl", value)} />
          </If>
          <If when={isSearch() && chosenPreset()?.needsEngineId}>
            <LabeledInput label={t("Search engine ID", "搜索引擎 ID")} value={() => draft().engineId} disabled={disabled} change={value => setDraft("engineId", value)} />
          </If>
          <If when={isSearch() && chosenPreset()?.supportsEngines}>
            <LabeledInput label={t("SearXNG engines", "SearXNG 引擎")} value={() => draft().engines} disabled={disabled}
              placeholder={() => t("Comma-separated engine names", "用逗号分隔引擎名称")} change={value => setDraft("engines", value)} />
          </If>
          <If when={isSearch() && (chosenPreset()?.needsBaseUrl || selectedProvider()?.allow_private_upstream || !!draft().baseUrl.trim())}>
            <SearchToggle label={t("Allow private upstream", "允许私网上游")} checked={() => draft().allowPrivate} disabled={disabled}
              change={value => setDraft("allowPrivate", value)} />
            <Text class="text-xs text-muted-foreground">{t("Enable only for a trusted private service. Save before testing.", "仅为可信的私网服务启用。请先保存再测试。")}</Text>
          </If>
          <If when={!isSearch()}>
            <NumberField label={t("Fetch timeout (seconds)", "抓取超时（秒）")} sliderLabel={t("Fetch timeout range", "抓取超时滑块")}
              value={() => draft().timeout} change={value => setDraft("timeout", value)} min={5} max={300} step={5} disabled={disabled} />
          </If>
        </SettingsGroup>
      </If>
      <If when={!!kind() && !supported()}>
        <Text class="text-sm text-muted-foreground">{t(`Provider type unavailable: ${kind()}`, `服务类型不可用：${kind()}`)}</Text>
        <If when={selectedProvider()?.base_url}><Text class="text-sm text-muted-foreground">{selectedProvider()?.base_url}</Text></If>
      </If>
      <SettingsRow>
        <If when={supported()}>
          <SettingsButton label={t("Test connection", "测试连接")} disabled={disabled() || (shared() && !selectedProvider()?.has_api_key)}
            onPress={() => void run(testProvider)} />
          <If when={!shared()}><SettingsButton label={t("Save", "保存")} tone="primary" disabled={disabled()} onPress={() => void run(saveProvider)} /></If>
        </If>
        <If when={isSearch() && !adding()}>
          <If when={supported() && selectedProvider()?.name !== defaultProvider()}>
            <SettingsButton label={t("Set as default", "设为默认")} disabled={disabled() || !selectedProvider()?.verified}
              onPress={() => void run(setDefault)} />
          </If>
          <SettingsButton label={t("Remove provider", "移除服务")} tone="danger" disabled={disabled() || selectedProvider()?.name === defaultProvider()}
            onPress={() => confirmRemove.set(true)} />
        </If>
      </SettingsRow>
      <If when={isSearch() && selectedProvider() && selectedProvider()?.name !== defaultProvider() && !selectedProvider()?.verified && supported()}>
        <Text class="text-sm text-muted-foreground">{t("Verify the saved connection to make this provider the default.", "验证已保存的连接后即可设为默认服务。")}</Text>
      </If>
      <If when={confirmRemove()}>
        <SettingsGroup title={t(`Remove ${title()}?`, `移除 ${title()}？`)}>
          <SettingsRow>
            <SettingsButton label={t("Confirm removal", "确认移除")} tone="danger" disabled={disabled()} onPress={() => void run(removeProvider)} />
            <SettingsButton label={t("Cancel", "取消")} disabled={busy()} onPress={() => confirmRemove.set(false)} />
          </SettingsRow>
        </SettingsGroup>
      </If>
    </>;
  }

  function operationStatus() {
    return <>
      <If when={busy()}><Text accessibilityLiveRegion="polite">{t("Working…", "正在处理…")}</Text></If>
      <If when={notice()}><Text accessibilityLiveRegion="polite">{notice()}</Text></If>
      <If when={restart()}><Text accessibilityLiveRegion="polite">{t("Restart Gateway to apply the saved settings.", "请重启 Gateway 以应用已保存的设置。")}</Text></If>
      <If when={actionError()}><Text class="text-destructive" accessibilityLiveRegion="polite">{actionError()}</Text></If>
    </>;
  }

  function renderDetail() {
    return <>
      <If when={!selection()}><Text class="text-sm text-muted-foreground">{t("Select a provider or open Search settings.", "请选择服务或打开搜索设置。")}</Text></If>
      <If when={selection()?.kind === "global"}>{renderGlobals}</If>
      <If when={selection()?.kind === "provider"}>{renderProvider}</If>
      {operationStatus()}
      <If when={resource(selectedLane()).readback()}>
        <Text class="text-sm text-muted-foreground">{t("Read current settings before making another change.", "再次修改前请读回当前设置。")}</Text>
        <SettingsButton label={t("Retry readback", "重试读回")} disabled={busy()} onPress={() => void run(() => reconcile(selectedLane()))} />
      </If>
    </>;
  }

  void search.read();
  void fetch.read();
  return <ModelSettingsLayout page="search" chinese={props.chinese} wide={props.wide} detailOpen={() => selection() !== null}
    onBack={() => open(null)} backDisabled={busy} list={renderList} detail={renderDetail} />;
}

function LabeledInput(props: {
  label: string; value: () => string; disabled: () => boolean; change: (value: string) => void;
  masked?: boolean; placeholder?: () => string | undefined;
}) {
  return <View class="gap-1">
    <Text class="text-sm text-foreground">{props.label}</Text>
    <SettingsInput accessibilityLabel={props.label} value={props.value()} disabled={props.disabled()}
      masked={props.masked} placeholder={props.placeholder?.()} onChange={({ value }) => props.change(value)} />
  </View>;
}

function SearchToggle(props: { label: string; checked: () => boolean; disabled: () => boolean; change: (value: boolean) => void }) {
  return <Checkbox accessibilityLabel={props.label} checked={props.checked()} onChange={({ checked }) => props.change(checked === true)}
    class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} disabled={props.disabled()}>
    <Text class="text-sm text-foreground">{props.label}</Text>
  </Checkbox>;
}

function NumberField(props: {
  label: string; sliderLabel: string; value: () => string; change: (value: string) => void;
  min: number; max: number; step: number; disabled: () => boolean;
}) {
  const sliderValue = () => Math.max(props.min, Math.min(props.max, Number(props.value()) || props.min));
  return <View class="gap-1">
    <LabeledInput label={props.label} value={props.value} change={props.change} disabled={props.disabled} />
    <Slider accessibilityLabel={props.sliderLabel} disabled={props.disabled()} min={props.min} max={props.max} step={props.step} value={sliderValue()}
      trackClass="h-6 justify-center" indicatorClass="h-1.5 rounded-full bg-muted" rangeClass="rounded-full bg-primary"
      thumbClass="size-4 rounded-full border border-border bg-background"
      onChange={({ value }) => { if (typeof value === "number") props.change(String(value)); }} />
  </View>;
}
