import { messageSignal, MessageError, type MessageRef } from "../i18n";
import { computed, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import {
  PanelAction, PanelCheck, PanelDialog, PanelEmpty, PanelField, PanelInput, PanelRow, PanelSection, PanelSegmented,
  PanelSlider, PanelStatus,
} from "../ui";
import { ListFilter } from "./ListFilter";
import {
  AddProviderRow, ModelSettingsLayout, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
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
type Readback = { message: string | MessageRef; reset?: () => void; shared?: boolean; restart?: boolean };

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
  const t = props.t;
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
  const notice = messageSignal(t);
  const restart = signal(false);
  const actionError = messageSignal(t);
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
    if (lane === "search" && row.name === defaultProvider()) return t("providers.panel.embedding_providers_default");
    return row.verified ? t("providers.panel.embedding_providers_verified") : t("providers.panel.generation_configured");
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
      if (sdk.active()) actionError.set(failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure));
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
    const uncertain = ({ key: "providers.panel.search_read_the_current_gateway_settings_to_confirm_whether", args: undefined } as const);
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
    const state = config.enabled ? t("providers.panel.providers_enabled") : t("providers.panel.search_disabled");
    const row = config.backends.find(backend => backend.name === config.default_provider);
    const name = row ? label(row.name, row.provider_type) : config.default_provider;
    return `${state} · ${name || t("providers.panel.search_no_default")} · ${t("providers.panel.search_max_results_results", { max_results: String(config.max_results) })} · ${config.timeout_seconds}s`;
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
      : integer(changes.max_results, 1, 100, t("providers.panel.search_maximum_search_results"), t);
    const timeout = changes.timeout_seconds === undefined ? current.timeout_seconds
      : integer(changes.timeout_seconds, 1, 300, t("providers.panel.search_search_timeout"), t);
    if (maxResults !== current.max_results) patch.max_results = maxResults;
    if (timeout !== current.timeout_seconds) patch.timeout_seconds = timeout;
    if (!Object.keys(patch).length) return;
    await update("search", patch, { message: ({ key: "providers.panel.search_search_settings_saved", args: undefined } as const), reset: () => globals.set({}) });
  }

  function connectionFields() {
    const row = original();
    const values = providerPatch(draft(), row, chosenPreset(), !isSearch(), t);
    if (isSearch() && !row && configuredNames().has(String(values.name))) {
      throw new MessageError(t, { key: "providers.panel.search_this_provider_name_already_exists", args: undefined });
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
      message: ({ key: "providers.panel.search_provider_saved", args: undefined } as const), shared: lane === "search" && name === "firecrawl",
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
      throw new MessageError(t, { key: "providers.panel.search_save_the_private_upstream_setting_before_testing", args: undefined });
    }
    const status = ({ key: "providers.panel.search_read_current_settings_to_confirm_the_saved_verification", args: undefined } as const);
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
    if (!result?.success) {
      if (result?.message != null) throw new Error(result.message);
      throw new MessageError(t, { key: "providers.panel.embedding_providers_connection_test_failed", args: undefined });
    }
    if (!saved) {
      notice.set(({ key: "providers.panel.search_draft_connection_succeeded_save_and_test_it_to", args: undefined } as const));
      return;
    }
    resource(lane).readback.set({ message: result.verified
      ? ({ key: "providers.panel.search_saved_connection_verified", args: undefined } as const)
      : ({ key: "providers.panel.search_connection_succeeded_read_back_the_current_saved_configuration", args: undefined } as const) });
    await reconcile(lane);
  }

  async function setDefault() {
    const row = selectedProvider();
    if (!row?.verified || row.name === defaultProvider() || !editable() || !supported()) return;
    await update("search", { default_provider: row.name }, { message: ({ key: "providers.panel.search_default_provider_saved", args: undefined } as const) });
  }

  async function removeProvider() {
    const row = selectedProvider();
    if (!row || row.name === defaultProvider() || !editable()) return;
    await write("search", "search_config.deleteBackend", { name: row.name }, {
      message: ({ key: "providers.panel.search_provider_removed", args: undefined } as const), shared: row.name === "firecrawl", reset: () => {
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
      <If when={state.loading()}><PanelStatus message={t("providers.panel.search_loading")} /></If>
      <If when={state.value() && state.value()?.supports_patch_v1 !== true}>
        <Text class="text-sm text-muted-foreground">{t("providers.panel.search_upgrade_the_gateway_to_edit_or_test_these")}</Text>
      </If>
      <If when={state.error() && !state.readback()}>
        <PanelStatus error message={state.error()} />
        <PanelAction label={lane === "search" ? t("providers.panel.search_retry_search") : t("providers.panel.search_retry_fetch")}
          disabled={busy() || state.loading()} onPress={() => void state.read()} />
      </If>
      <If when={state.readback() && (selectedLane() !== lane || (!props.wide() && !selection()))}>
        <PanelAction label={t("providers.panel.search_retry_readback")} disabled={busy()} onPress={() => void run(() => reconcile(lane))} />
      </If>
    </View>;
  }

  function renderList() {
    return <>
      <If when={!props.wide() && !selection()}>{operationStatus}</If>
      <ProviderSectionTitle>{t("providers.panel.search_search_providers")}</ProviderSectionTitle>
      {resourceStatus("search")}
      <If when={search.value()}>
        <Each of={searchRows()} key={row => row.name}>{row => {
          const name = () => row().name;
          const type = () => row().provider_type ?? name();
          return <ProviderDirectoryRow title={label(name(), type())} {...providerAppearance(type(), t)}
            badge={badge(row(), "search")} selected={picked("search", name())} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: name() })} />;
        }}</Each>
        <PanelAction label={catalogOpen() ? t("providers.panel.search_hide_provider_catalog") : t("providers.panel.search_browse_provider_catalog")}
          onPress={() => catalogOverride.set(!catalogOpen())} />
        <If when={catalogOpen()}>
          <ListFilter label={t("providers.panel.search_filter_search_providers")} value={filter} onChange={filter.set}
            onSubmit={() => { const first = catalog()[0]; if (first) open({ kind: "provider", lane: "search", name: first.name }); }} />
          <Each of={catalog()} key={row => row.name}>{row => (
            <ProviderDirectoryRow title={providerLabel(row())} {...providerAppearance(row().name, t)}
              selected={picked("search", row().name)} disabled={busy()} onPress={() => open({ kind: "provider", lane: "search", name: row().name })} />
          )}</Each>
          <If when={!catalog().length}><PanelEmpty text={t("providers.panel.search_no_matching_presets")} /></If>
          <AddProviderRow label={t("providers.panel.search_add_custom_search_provider")} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: "", custom: true })} />
        </If>
        <ProviderDirectoryRow title={t("providers.panel.search_search_settings")} subtitle={settingsSummary(search.value()!)}
          selected={selection()?.kind === "global"} disabled={busy()} onPress={() => open({ kind: "global" })} />
      </If>
      <ProviderSectionTitle>{t("providers.panel.search_url_fetch_providers")}</ProviderSectionTitle>
      {resourceStatus("fetch")}
      <If when={fetch.value()}>
        <Each of={fetchRows()} key={row => row.name}>{row => (
          <ProviderDirectoryRow title={row().name === "firecrawl" ? t("providers.panel.search_firecrawl_fetch") : label(row().name, row().provider_type)} badge={badge(row(), "fetch")}
            selected={picked("fetch", row().name)} disabled={busy()} onPress={() => open({ kind: "provider", lane: "fetch", name: row().name })} />
        )}</Each>
        <If when={!fetchRows().some(row => row.name === "crawl4ai")}>
          <AddProviderRow label={t("providers.panel.search_add_crawl4ai")} disabled={busy()}
            onPress={() => open({ kind: "provider", lane: "fetch", name: "crawl4ai" })} />
        </If>
        <If when={!fetchRows().some(row => row.name === "firecrawl")}>
          <ProviderDirectoryRow title={t("providers.panel.search_firecrawl_fetch")} subtitle={t("providers.panel.search_shares_its_search_connection")}
            selected={picked("fetch", "firecrawl")} disabled={busy()} onPress={() => open({ kind: "provider", lane: "fetch", name: "firecrawl" })} />
        </If>
      </If>
    </>;
  }

  function renderGlobals() {
    return <If when={search.value()}>{current => <>
      <Text class="text-lg font-semibold text-foreground">{t("providers.panel.search_search_settings")}</Text>
      <PanelSection>
        <SearchToggle label={t("providers.panel.search_enable_search")} checked={() => globals().enabled ?? current().enabled}
          disabled={disabled} change={checked => setGlobal("enabled", checked)} />
        <NumberField label={t("providers.panel.search_maximum_search_results")} sliderLabel={t("providers.panel.search_maximum_search_results_range")}
          value={() => globals().max_results ?? String(current().max_results)} change={value => setGlobal("max_results", value)}
          min={1} max={20} step={1} disabled={disabled} />
        <NumberField label={t("providers.panel.search_search_timeout_seconds")} sliderLabel={t("providers.panel.search_search_timeout_range")}
          value={() => globals().timeout_seconds ?? String(current().timeout_seconds)} change={value => setGlobal("timeout_seconds", value)}
          min={5} max={60} step={5} disabled={disabled} />
      </PanelSection>
      <PanelSection title={t("providers.panel.search_personal_information_filtering")}>
        <Each of={privacyFields} key={field => field[0]}>{field => <SearchToggle label={field()[1](t)}
          checked={() => globals()[field()[0]] ?? !!current()[field()[0]]} disabled={disabled}
          change={checked => setGlobal(field()[0], checked)} />}</Each>
      </PanelSection>
      <PanelAction label={t("providers.panel.search_save_search_settings")} tone="primary" disabled={disabled() || !Object.keys(globals()).length}
        onPress={() => void run(saveGlobal)} />
    </>}</If>;
  }

  function renderProvider() {
    const kind = () => draft().type;
    const title = () => draft().name || t("providers.panel.search_custom_search_provider");
    const apiKeyLabel = () => t("providers.panel.search_api_key");
    const subtitle = () => isSearch() ? providerAppearance(kind(), t).subtitle : undefined;
    const storeHint = () => selectedProvider()?.has_api_key ? t("providers.panel.search_stored_key_leave_blank_to_keep") : undefined;
    const adding = () => selectedProvider() === undefined;
    const isCustom = () => { const page = selection(); return page?.kind === "provider" && page.custom; };
    const choices = presets.map(preset => ({ value: preset.name, label: providerLabel(preset) }));
    return <>
      <View class="gap-1">
        <Text class="text-lg font-semibold text-foreground">{label(title(), kind())}</Text>
        <If when={subtitle()}><Text class="text-sm text-muted-foreground">{subtitle()}</Text></If>
        <If when={selectedProvider()}>{row => <Text class="text-sm text-muted-foreground">{badge(row(), selectedLane())}</Text>}</If>
      </View>
      <If when={isCustom()}>
        <PanelSection title={t("providers.panel.search_provider_type")}>
          <If when={editable()}>
            <PanelSegmented choices={choices} testIDPrefix="Provider type" label={t("providers.panel.search_provider_type")}
              selected={kind()} change={chooseType} gap="gap-2" />
          </If>
          <LabeledInput label={t("providers.panel.search_provider_name")} value={() => draft().name} disabled={disabled} change={value => setDraft("name", value)} />
        </PanelSection>
      </If>
      <If when={shared()}>
        <PanelSection>
          <Text class="text-sm text-foreground">{t("providers.panel.search_firecrawl_uses_the_endpoint_and_api_key_from")}</Text>
          <If when={selectedProvider()?.base_url}><Text class="text-sm text-muted-foreground">{selectedProvider()?.base_url}</Text></If>
          <Text class="text-sm text-muted-foreground">{selectedProvider()?.has_api_key ? t("providers.panel.search_shared_key_configured") : t("providers.panel.search_shared_key_required")}</Text>
          <PanelAction label={t("providers.panel.search_open_firecrawl_search_settings")} disabled={!search.value() || busy()}
            onPress={() => open({ kind: "provider", lane: "search", name: "firecrawl" })} />
        </PanelSection>
      </If>
      <If when={!shared() && supported()}>
        <PanelSection title={t("providers.panel.search_connection")}>
          <If when={!isSearch() || chosenPreset()?.needsApiKey || selectedProvider()?.has_api_key}>
            <LabeledInput label={apiKeyLabel()} value={() => draft().apiKey} masked disabled={disabled}
              placeholder={() => storeHint() ?? chosenPreset()?.apiKeyPlaceholder ?? undefined} change={value => setDraft("apiKey", value)} />
          </If>
          <If when={!isSearch() || chosenPreset()?.defaultBaseUrl || chosenPreset()?.needsBaseUrl || selectedProvider()?.base_url}>
            <LabeledInput label={t("providers.panel.providers_base_url")} value={() => draft().baseUrl} disabled={disabled}
              placeholder={() => chosenPreset()?.defaultBaseUrl ?? undefined} change={value => setDraft("baseUrl", value)} />
          </If>
          <If when={isSearch() && chosenPreset()?.needsEngineId}>
            <LabeledInput label={t("providers.panel.search_search_engine_id")} value={() => draft().engineId} disabled={disabled} change={value => setDraft("engineId", value)} />
          </If>
          <If when={isSearch() && chosenPreset()?.supportsEngines}>
            <LabeledInput label={t("providers.panel.search_searxng_engines")} value={() => draft().engines} disabled={disabled}
              placeholder={() => t("providers.panel.search_comma_separated_engine_names")} change={value => setDraft("engines", value)} />
          </If>
          <If when={isSearch() && (chosenPreset()?.needsBaseUrl || selectedProvider()?.allow_private_upstream || !!draft().baseUrl.trim())}>
            <SearchToggle label={t("providers.panel.search_allow_private_upstream")} checked={() => draft().allowPrivate} disabled={disabled}
              change={value => setDraft("allowPrivate", value)} />
            <Text class="text-xs text-muted-foreground">{t("providers.panel.search_enable_only_for_a_trusted_private_service_save")}</Text>
          </If>
          <If when={!isSearch()}>
            <NumberField label={t("providers.panel.search_fetch_timeout_seconds")} sliderLabel={t("providers.panel.search_fetch_timeout_range")}
              value={() => draft().timeout} change={value => setDraft("timeout", value)} min={5} max={300} step={5} disabled={disabled} />
          </If>
        </PanelSection>
      </If>
      <If when={!!kind() && !supported()}>
        <Text class="text-sm text-muted-foreground">{t("providers.panel.search_provider_type_unavailable_kind", { kind: String(kind()) })}</Text>
        <If when={selectedProvider()?.base_url}><Text class="text-sm text-muted-foreground">{selectedProvider()?.base_url}</Text></If>
      </If>
      <PanelRow>
        <If when={supported()}>
          <PanelAction label={t("providers.panel.search_test_connection")} disabled={disabled() || (shared() && !selectedProvider()?.has_api_key)}
            onPress={() => void run(testProvider)} />
          <If when={!shared()}><PanelAction label={t("providers.panel.providers_save")} tone="primary" disabled={disabled()} onPress={() => void run(saveProvider)} /></If>
        </If>
        <If when={isSearch() && !adding()}>
          <If when={supported() && selectedProvider()?.name !== defaultProvider()}>
            <PanelAction label={t("providers.panel.embedding_providers_set_as_default")} disabled={disabled() || !selectedProvider()?.verified}
              onPress={() => void run(setDefault)} />
          </If>
          <PanelAction label={t("providers.panel.search_remove_provider")} tone="danger" disabled={disabled() || selectedProvider()?.name === defaultProvider()}
            onPress={() => confirmRemove.set(true)} />
        </If>
      </PanelRow>
      <If when={isSearch() && selectedProvider() && selectedProvider()?.name !== defaultProvider() && !selectedProvider()?.verified && supported()}>
        <Text class="text-sm text-muted-foreground">{t("providers.panel.search_verify_the_saved_connection_to_make_this_provider")}</Text>
      </If>
      <If when={confirmRemove()}>
        <PanelDialog title={t("providers.panel.search_remove_title", { title: String(title()) })}
          cancel={{ label: t("common.cancel"), run: () => { if (!busy()) confirmRemove.set(false); } }}
          confirm={{ label: t("providers.panel.search_confirm_removal"), tone: "danger", disabled: disabled(), run: () => run(removeProvider) }} />
      </If>
    </>;
  }

  function operationStatus() {
    return <>
      <If when={busy()}><PanelStatus message={t("providers.panel.search_working")} /></If>
      <If when={notice()}><PanelStatus message={notice()} /></If>
      <If when={restart()}><PanelStatus message={t("providers.panel.search_restart_gateway_to_apply_the_saved_settings")} /></If>
      <If when={actionError()}><PanelStatus error message={actionError()} /></If>
    </>;
  }

  function renderDetail() {
    return <>
      <If when={!selection()}><PanelEmpty text={t("providers.panel.search_select_a_provider_or_open_search_settings")} /></If>
      <If when={selection()?.kind === "global"}>{renderGlobals}</If>
      <If when={selection()?.kind === "provider"}>{renderProvider}</If>
      {operationStatus()}
      <If when={resource(selectedLane()).readback()}>
        <Text class="text-sm text-muted-foreground">{t("providers.panel.search_read_current_settings_before_making_another_change")}</Text>
        <PanelAction label={t("providers.panel.search_retry_readback")} disabled={busy()} onPress={() => void run(() => reconcile(selectedLane()))} />
      </If>
    </>;
  }

  void search.read();
  void fetch.read();
  return <ModelSettingsLayout page="search" t={props.t} wide={props.wide} detailOpen={() => selection() !== null}
    onBack={() => open(null)} backDisabled={busy} list={renderList} detail={renderDetail} />;
}

function LabeledInput(props: {
  label: string; value: () => string; disabled: () => boolean; change: (value: string) => void;
  masked?: boolean; placeholder?: () => string | undefined;
}) {
  return <PanelField label={props.label}>
    <PanelInput accessibilityLabel={props.label} value={props.value()} disabled={props.disabled()}
      masked={props.masked} placeholder={props.placeholder?.()} onChange={({ value }) => props.change(value)} />
  </PanelField>;
}

function SearchToggle(props: { label: string; checked: () => boolean; disabled: () => boolean; change: (value: boolean) => void }) {
  return <PanelCheck label={props.label} checked={props.checked()} disabled={props.disabled()} change={props.change} />;
}

function NumberField(props: {
  label: string; sliderLabel: string; value: () => string; change: (value: string) => void;
  min: number; max: number; step: number; disabled: () => boolean;
}) {
  return <PanelField label={props.label}>
    <PanelInput accessibilityLabel={props.label} value={props.value()} disabled={props.disabled()}
      onChange={({ value }) => props.change(value)} />
    <PanelSlider label={props.sliderLabel} disabled={props.disabled()} min={props.min} max={props.max} step={props.step}
      value={Number(props.value()) || props.min} change={value => props.change(String(value))} />
  </PanelField>;
}
