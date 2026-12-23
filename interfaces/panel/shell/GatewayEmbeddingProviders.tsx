import { type Translator } from "../i18n";
import { batch, cleanup, computed, signal, Text, View } from "nsh";
import { Progress } from "nsh/base";
import { PanelAction, PanelCheck, PanelDialog, PanelSection, PanelStatus } from "../ui";
import {
  AddProviderRow, ModelSettingsField, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle,
  ProviderStatusBadge, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import type { ReembedJob } from "./reembedJob";
import type { SettingsNavigationGuard } from "./Settings";
import { RpcError, type PanelSdk } from "./sdk";

type EmbeddingProvider = {
  id: string;
  name: string;
  preset: string;
  api_base: string;
  models: string[];
  dimensions: number;
  batch_size?: number;
  timeout_ms?: number;
  max_input_chars?: number;
  enabled: boolean;
  verified: boolean;
  is_active: boolean;
  has_api_key: boolean;
};
type Preset = { preset: string; id: string; name: string; api_base: string; model: string; dimensions: number };
type RuntimeStatus = {
  saved_selector: string;
  desired_provider_id: string | null;
  live_provider_id: string | null;
  state: "ready" | "restart_required" | "unavailable";
};
type Draft = { id: string; name: string; preset: string; apiBase: string; models: string; dimensions: string; apiKey: string; enabled: boolean };
export type EmbeddingDraftRecovery = {
  current: { id: string | null; initial: Draft; edits: Partial<Omit<Draft, "apiKey">> } | null;
  trackEdit: () => () => boolean;
};
type Label = Translator;
type Notice = (label: Label) => string;
const presetColors: Record<string, string> = { silicon_flow: "#6C5CE7", open_ai: "#10A37F", ollama: "#1D1D1F" };
const emptyDraft: Draft = { id: "", name: "", preset: "custom", apiBase: "", models: "", dimensions: "", apiKey: "", enabled: true };

function providerDraft(row: EmbeddingProvider): Draft {
  return { ...emptyDraft, id: row.id, name: row.name, preset: row.preset, apiBase: row.api_base,
    models: row.models.join(", "), dimensions: String(row.dimensions), enabled: row.enabled };
}

export function GatewayEmbeddingProviders(props: ModelSettingsPresentation & {
  sdk: PanelSdk;
  recovery: EmbeddingDraftRecovery;
  reembed: ReembedJob;
  guardNavigation: (guard: SettingsNavigationGuard) => () => void;
}) {
  const { sdk, recovery } = props;
  let interrupted: (() => boolean) | undefined;
  const rows = signal<EmbeddingProvider[] | null>(null);
  const presets = signal<Preset[] | null>(null);
  const runtime = signal<RuntimeStatus | null>(null);
  const presetFailed = signal(false);
  const selectedId = signal<string | null>(null);
  const detailOpen = signal(false);
  const byId = computed(() => new Map((rows() ?? []).map(row => [row.id, row])));
  const selected = () => byId().get(selectedId() ?? "");
  const custom = computed(() => {
    const builtIns = new Set(presets()?.map(preset => preset.id));
    return (rows() ?? []).filter(row => !builtIns.has(row.id));
  });
  const draft = signal<Draft | null>(null);
  const savedDraft = signal<Draft | null>(null);
  const dirty = computed(() => {
    const value = draft();
    const saved = savedDraft();
    return !!value && !!saved && (Object.keys(value) as (keyof Draft)[]).some(key => value[key] !== saved[key]);
  });
  const discard = signal<{ proceed: () => void; stay?: () => void } | null>(null);
  const confirmDelete = signal(false);
  const busy = signal(false);
  const status = signal<Notice | null>(null);
  const label = props.t;
  let disposed = false;
  let refreshQueued = false;
  const active = () => !disposed && sdk.active();

  function resetDraft(value: Draft | null) {
    batch(() => {
      savedDraft.set(value);
      draft.set(value);
    });
  }

  function openRow(row: EmbeddingProvider) {
    selectedId.set(row.id);
    resetDraft(providerDraft(row));
  }

  const navigate: SettingsNavigationGuard = (action, stay) => {
    if (busy()) { stay?.(); return; }
    if (discard() && !stay) return;
    if (dirty()) discard.set({ proceed: () => finishNavigation(action), stay });
    else finishNavigation(action);
  };

  function finishNavigation(action: () => void) {
    const current = selected();
    resetDraft(current ? providerDraft(current) : null);
    discard.set(null);
    confirmDelete.set(false);
    status.set(null);
    action();
  }

  function select(row: EmbeddingProvider) {
    navigate(() => { openRow(row); detailOpen.set(true); });
  }

  function add(preset?: Preset) {
    navigate(() => {
      selectedId.set(null);
      detailOpen.set(true);
      resetDraft(preset ? { ...emptyDraft, id: preset.id, name: preset.name, preset: preset.preset,
        apiBase: preset.api_base, models: preset.model, dimensions: String(preset.dimensions) } : emptyDraft);
    });
  }

  async function readDirectory() {
    const [providers, running] = await Promise.all([
      sdk.invoke("embedding_providers.list"),
      sdk.invoke("embedding_providers.runtimeStatus").catch(() => null),
    ]);
    if (!Array.isArray(providers)) throw new Error("Embedding provider directory unavailable");
    return { providers: providers as EmbeddingProvider[], running: running as RuntimeStatus | null };
  }

  function applyDirectory({ providers, running }: Awaited<ReturnType<typeof readDirectory>>) {
    const first = rows() === null;
    rows.set(providers);
    runtime.set(running);
    const retained = recovery.current;
    if (first && retained) {
      recovery.current = null;
      const row = retained.id && byId().get(retained.id);
      if (!retained.id || row) {
        selectedId.set(retained.id);
        const initial = row ? providerDraft(row) : retained.initial;
        interrupted = recovery.trackEdit();
        savedDraft.set(initial);
        draft.set({ ...initial, ...retained.edits });
        detailOpen.set(true);
        return;
      }
    }
    const current = selected();
    if (current && !dirty()) openRow(current);
    else if (selectedId() && !current && !dirty()) {
      selectedId.set(null);
      resetDraft(null);
      detailOpen.set(false);
    } else if (first && !draft()) {
      const configured = providers.find(provider => provider.is_active || provider.id === running?.desired_provider_id);
      if (configured) openRow(configured);
    }
  }

  async function request(action: () => Promise<void>, failure: Notice, clearStatus = true) {
    if (busy() || !active()) return;
    busy.set(true);
    if (clearStatus) status.set(null);
    try {
      await action();
    } catch (error) {
      if (!active()) return;
      if (error instanceof RpcError && error.code === -32000) {
        status.set((t) => t({ key: "providers.panel.embedding_providers_embedding_provider_settings_require_administrator_permission", args: undefined }));
      } else status.set(failure);
    } finally {
      if (active()) {
        busy.set(false);
        if (refreshQueued) {
          refreshQueued = false;
          void refreshDirectory();
        }
      }
    }
  }

  function refreshDirectory() {
    if (busy()) { refreshQueued = true; return; }
    return request(async () => {
      const confirmed = await readDirectory();
      if (active()) applyDirectory(confirmed);
    }, t => t("providers.panel.embedding_providers_could_not_load_embedding_providers"), false);
  }

  async function loadPresets() {
    presetFailed.set(false);
    try {
      const value = await sdk.invoke("embedding_providers.presets");
      if (!Array.isArray(value)) throw new Error("Embedding presets unavailable");
      if (active()) presets.set(value as Preset[]);
    } catch {
      if (active()) presetFailed.set(true);
    }
  }

  function refresh() { void loadPresets(); void refreshDirectory(); }
  const releaseGuard = props.guardNavigation(navigate);
  const unsubscribe = sdk.on("config.embedding.providers.changed", () => void refreshDirectory());
  cleanup(() => {
    disposed = true;
    releaseGuard();
    unsubscribe();
    const initial = savedDraft();
    const value = draft();
    if (!initial || !value || !interrupted?.()) return;
    const edits = Object.entries(value).filter(([key, field]) => key !== "apiKey" && field !== initial[key as keyof Draft]);
    if (edits.length) recovery.current = { id: selectedId(), initial: { ...initial, apiKey: "" }, edits: Object.fromEntries(edits) };
  });
  refresh();

  function readDraft() {
    const value = draft();
    if (!value) return null;
    const existing = selected();
    const config = {
      id: value.id.trim(), name: value.name.trim(), preset: value.preset, api_base: value.apiBase.trim(),
      models: value.models.split(",").map(model => model.trim()).filter(Boolean), dimensions: Number(value.dimensions),
      enabled: value.enabled,
      ...(existing && { batch_size: existing.batch_size, timeout_ms: existing.timeout_ms, max_input_chars: existing.max_input_chars }),
      ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
    };
    if (!config.id || !config.name || !config.api_base || !config.models.length ||
        !Number.isInteger(config.dimensions) || config.dimensions < 1 || config.dimensions > 0xffffffff) {
      status.set((t) => t({ key: "providers.panel.embedding_providers_enter_an_id_name_api_base_url_at", args: undefined }));
      return null;
    }
    if (!selectedId() && byId().has(config.id)) {
      status.set((t) => t({ key: "providers.panel.embedding_providers_an_embedding_provider_with_this_id_already_exists", args: undefined }));
      return null;
    }
    return config;
  }

  function save() {
    const config = readDraft();
    if (!config) return;
    const id = selectedId();
    return request(async () => {
      const reply = await sdk.invoke(id ? "embedding_providers.update" : "embedding_providers.add",
        id ? { id, config } : { config }) as { success?: boolean } | null;
      if (!reply?.success) throw new Error("Embedding provider write was not confirmed");
      const confirmed = await readDirectory();
      if (!active()) return;
      applyDirectory(confirmed);
      const saved = byId().get(config.id);
      if (!saved || saved.name !== config.name || saved.api_base !== config.api_base || saved.preset !== config.preset ||
          saved.enabled !== config.enabled || saved.dimensions !== config.dimensions ||
          saved.models.length !== config.models.length || saved.models.some((model, index) => model !== config.models[index]) ||
          (config.api_key && !saved.has_api_key)) throw new Error("Embedding provider readback did not match");
      openRow(saved);
      status.set((t) => t({ key: "providers.panel.embedding_providers_embedding_provider_saved", args: undefined }));
    }, t => t("providers.panel.embedding_providers_could_not_save_and_confirm_the_embedding_provider"));
  }

  function remove(row: EmbeddingProvider) {
    if (row.is_active || !confirmDelete()) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.remove", { id: row.id }) as { success?: boolean; credential_cleanup?: string } | null;
      if (!result?.success) throw new Error("Removal not confirmed");
      const confirmed = await readDirectory();
      if (!active()) return;
      if (confirmed.providers.some(item => item.id === row.id)) throw new Error("Provider is still present");
      selectedId.set(null);
      resetDraft(null);
      detailOpen.set(false);
      confirmDelete.set(false);
      applyDirectory(confirmed);
      if (result.credential_cleanup) {
        status.set((t) => t({ key: "providers.panel.embedding_providers_provider_deleted_credential_cleanup_failed_credential_cleanup", args: { credential_cleanup: String(result.credential_cleanup) } }));
      } else status.set((t) => t({ key: "providers.panel.embedding_providers_embedding_provider_deleted", args: undefined }));
    }, t => t("providers.panel.embedding_providers_could_not_confirm_deletion_of_the_embedding_provider"));
  }

  function activate(row: EmbeddingProvider) {
    if (dirty() || row.is_active || !row.enabled || !row.verified) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.setActive", { id: row.id }) as { success?: boolean } | null;
      if (!result?.success) throw new Error("Default selection was not confirmed");
      const confirmed = await readDirectory();
      if (!active()) return;
      applyDirectory(confirmed);
      if (!byId().get(row.id)?.is_active) throw new Error("Default provider readback did not match");
      status.set((t) => t({ key: "providers.panel.embedding_providers_active_embedding_provider_saved", args: undefined }));
    }, t => t("providers.panel.embedding_providers_could_not_confirm_the_default_provider_refresh_to"));
  }

  function testProvider() {
    const row = !dirty() ? selected() : undefined;
    const config = row ? null : readDraft();
    if (!row && !config) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.test", row ? { id: row.id } : { config }) as { success?: boolean; message?: string };
      if (!active()) return;
      const message = result?.message ?? "";
      if (!result?.success) {
        status.set(t => `${t("providers.panel.embedding_providers_connection_test_failed")} ${message}`.trim());
        return;
      }
      if (row) {
        const confirmed = await readDirectory();
        if (!active()) return;
        applyDirectory(confirmed);
        if (!byId().get(row.id)?.verified) {
          status.set((t) => t({ key: "providers.panel.embedding_providers_the_gateway_has_not_confirmed_verification", args: undefined }));
          return;
        }
      }
      status.set(t => `${row ? t("providers.panel.embedding_providers_connection_test_succeeded") : t("providers.panel.embedding_providers_draft_connection_test_succeeded")} ${message}`.trim());
    }, t => t("providers.panel.embedding_providers_embedding_provider_connection_test_could_not_be_completed"));
  }

  function patch<K extends keyof Draft>(key: K, value: Draft[K]) {
    detailOpen.set(true);
    if (!dirty()) interrupted = recovery.trackEdit();
    draft.update(current => current && ({ ...current, [key]: value }));
  }

  const subtitle = (model: string, dimensions: number) => `${model} · ${dimensions} ${label("providers.panel.embedding_providers_dimensions")}`;
  const configuredRow = (row: () => EmbeddingProvider) => <ProviderDirectoryRow
    title={row().name} subtitle={subtitle(row().models[0] ?? "", row().dimensions)} color={presetColors[row().preset]}
    defaultBadge={row().is_active ? label("providers.panel.embedding_providers_active") : undefined} verifiedBadge={row().verified ? label("providers.panel.embedding_providers_verified") : undefined}
    selected={row().id === selectedId()} disabled={busy()} onPress={() => select(row())} />;
  const displayProvider = (id: string | null | undefined) => id ? byId().get(id)?.name ?? id : label("providers.panel.embedding_providers_none");
  const reembedCard = () => <ReembedCard reembed={props.reembed} sdk={sdk} label={label}
    runtime={runtime} displayProvider={displayProvider} settingsBusy={busy} />;
  const providerList = () => <View class="gap-4">
    <If when={!rows() && busy()}><Text class="text-muted-foreground">{label("providers.panel.embedding_providers_loading_embedding_providers")}</Text></If>
    <View class="gap-2">
      <ProviderSectionTitle>{label("providers.panel.embedding_providers_built_in_providers")}</ProviderSectionTitle>
      <If when={presetFailed()}><Text class="text-muted-foreground">{label("providers.panel.embedding_providers_could_not_load_provider_presets")}</Text></If>
      <Each of={presets() ?? []} key={item => item.id}>{preset =>
        <If when={byId().get(preset().id)} else={<ProviderDirectoryRow title={preset().name}
          subtitle={subtitle(preset().model, preset().dimensions)} color={presetColors[preset().preset]}
          selected={detailOpen() && !selectedId() && draft()?.id === preset().id}
          disabled={busy() || !rows()} onPress={() => add(preset())} />}>
          {row => configuredRow(row)}
        </If>}
      </Each>
    </View>
    <If when={custom().length > 0}><View class="gap-2">
      <ProviderSectionTitle>{label("providers.panel.embedding_providers_custom_providers")}</ProviderSectionTitle>
      <Each of={custom()} key={row => row.id}>{configuredRow}</Each>
    </View></If>
    <AddProviderRow label={label("providers.panel.embedding_providers_add_custom_embedding_provider")} disabled={busy() || !rows()} onPress={() => add()} />
    <PanelAction class="self-start" disabled={busy() || !!discard()} onPress={refresh}
      label={label("providers.panel.embedding_providers_refresh_embedding_providers")} />
    <If when={!props.wide() && !detailOpen()}>{reembedCard}</If>
  </View>;

  const detail = () => <View class="gap-4">
    <If when={discard()}>{action => <PanelSection>
      <Text class="text-sm text-foreground">{label("providers.panel.embedding_providers_discard_unsaved_changes")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={label("providers.panel.embedding_providers_keep_editing")} onPress={() => {
          const stay = action().stay;
          discard.set(null);
          stay?.();
        }} />
        <PanelAction tone="danger" label={label("providers.panel.embedding_providers_discard_changes")} onPress={() => action().proceed()} />
      </View>
    </PanelSection>}</If>
    <If when={!draft()}><ProviderDetailEmpty title={label("providers.panel.embedding_providers_select_a_provider_to_view_details")}
      description={label("providers.panel.embedding_providers_or_add_a_new_embedding_provider")} /></If>
    <If when={draft()}>{value => <View class="gap-4">
      <View class="gap-2 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{selected()?.name ?? (value().preset === "custom"
          ? label("providers.panel.embedding_providers_new_custom_embedding_provider")
          : label("providers.panel.embedding_providers_add_name", { name: String(value().name) }))}</Text>
        <If when={selected()}>{row => <View class="flex-row flex-wrap items-center gap-2">
          <Text class="text-sm text-muted-foreground">{row().id}</Text>
          <ProviderStatusBadge label={row().is_active ? label("providers.panel.embedding_providers_default") : undefined} tone="primary" />
          <ProviderStatusBadge label={row().verified ? label("providers.panel.embedding_providers_verified") : undefined} tone="success" />
        </View>}</If>
      </View>
      <PanelSection gap="gap-3">
        <ProviderSectionTitle>{label("providers.panel.embedding_providers_connection_and_model")}</ProviderSectionTitle>
        <If when={!selectedId()}><EmbeddingField label={label("providers.panel.embedding_providers_embedding_provider_id")} value={value().id}
          disabled={busy() || value().preset !== "custom"} onChange={next => patch("id", next)} /></If>
        <EmbeddingField label={label("providers.panel.embedding_providers_embedding_provider_name")} value={value().name} disabled={busy()} onChange={next => patch("name", next)} />
        <EmbeddingField label={label("providers.panel.embedding_providers_embedding_api_key")} value={value().apiKey} masked disabled={busy()} onChange={next => patch("apiKey", next)}
          hint={selected()?.has_api_key ? label("providers.panel.embedding_providers_an_api_key_is_stored_leave_blank_to")
            : label("providers.panel.embedding_providers_required_by_some_providers_keys_are_stored_in")} />
        <EmbeddingField label={label("providers.panel.embedding_providers_embedding_provider_models")} value={value().models} disabled={busy()} onChange={next => patch("models", next)}
          hint={label("providers.panel.embedding_providers_separate_models_with_commas_the_first_is_the")} />
        <EmbeddingField label={label("providers.panel.embedding_providers_embedding_api_base_url")} value={value().apiBase} disabled={busy()} onChange={next => patch("apiBase", next)}
          hint={label("providers.panel.embedding_providers_use_the_provider_s_openai_compatible_api_base")} />
        <EmbeddingField label={label("providers.panel.embedding_providers_embedding_dimensions")} value={value().dimensions} disabled={busy()} onChange={next => patch("dimensions", next)}
          hint={label("providers.panel.embedding_providers_match_the_embedding_model_s_output_dimensions")} />
        <PanelCheck label={label("providers.panel.embedding_providers_embedding_provider_enabled")} checked={value().enabled} disabled={busy()}
          change={checked => patch("enabled", checked)} />
      </PanelSection>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction disabled={busy() || !!discard()} onPress={() => void testProvider()}
          label={label("providers.panel.embedding_providers_test_embedding_provider_connection")} />
        <PanelAction tone="primary" disabled={busy() || !!discard() || (!!selectedId() && !dirty())} onPress={() => void save()}
          label={selectedId() ? label("providers.panel.embedding_providers_save_embedding_provider") : label("providers.panel.embedding_providers_add_embedding_provider")} />
        <If when={!selectedId()}><PanelAction disabled={busy() || !!discard()}
          onPress={() => navigate(() => detailOpen.set(false))} label={label("common.cancel")} /></If>
      </View>
      <If when={selected()}>{row => <View class="gap-2">
        <If when={!row().verified && !row().is_active}><Text class="text-sm text-muted-foreground">
          {label("providers.panel.embedding_providers_test_the_saved_connection_before_setting_this_provider")}
        </Text></If>
        <View class="flex-row flex-wrap gap-2">
          <If when={!row().is_active}><PanelAction disabled={busy() || dirty() || !!discard() || !row().verified || !row().enabled}
            accessibilityLabel={label("providers.panel.embedding_providers_set_name_as_active_embedding_provider", { name: String(row().name) })}
            onPress={() => void activate(row())} label={label("providers.panel.embedding_providers_set_as_default")} /></If>
          <PanelAction tone="danger" disabled={busy() || dirty() || row().is_active || confirmDelete() || !!discard()}
            onPress={() => confirmDelete.set(true)} label={label("providers.panel.embedding_providers_delete_name_embedding_provider", { name: String(row().name) })} />
        </View>
        <If when={confirmDelete()}>
          <PanelDialog title={label("providers.panel.embedding_providers_delete_name", { name: String(row().name) })}
            cancel={{ label: label("providers.panel.embedding_providers_cancel_deletion"), run: () => confirmDelete.set(false) }}
            confirm={{ label: label("providers.panel.embedding_providers_confirm_embedding_provider_deletion"), tone: "danger", disabled: busy(),
              run: () => remove(row()) }} />
        </If>
      </View>}</If>
    </View>}</If>
    {reembedCard()}
  </View>;

  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="embedding" t={props.t} wide={props.wide} detailOpen={detailOpen}
      backLabel={() => label("providers.panel.embedding_providers_back_to_embedding_providers")}
      onBack={() => navigate(() => detailOpen.set(false))} backDisabled={() => busy() || !!discard()} list={providerList} detail={detail} />
    <If when={status()}>{message => <Text class="border-t border-border px-6 py-2 text-sm text-muted-foreground" accessibilityLiveRegion="polite">{message()(label)}</Text>}</If>
  </View>;
}

function EmbeddingField(props: { label: string; value: string; disabled: boolean; masked?: boolean; hint?: string; onChange: (value: string) => void }) {
  return <ModelSettingsField title={props.label} value={props.value} disabled={props.disabled} masked={props.masked}
    hint={props.hint} onChange={({ value }) => props.onChange(value)} />;
}

function ReembedCard(props: {
  reembed: ReembedJob;
  sdk: PanelSdk;
  label: Label;
  runtime: () => RuntimeStatus | null;
  displayProvider: (id: string | null) => string;
  settingsBusy: () => boolean;
}) {
  const reembed = props.reembed;
  const t = props.label;
  const target = () => props.runtime()?.state === "ready" ? props.runtime()?.live_provider_id : null;
  const running = () => {
    const job = reembed.job();
    return job?.kind === "running" ? job : null;
  };
  const finished = () => {
    const job = reembed.job();
    return job?.kind === "finished" ? job.outcome : null;
  };
  const startStatus = () => {
    const job = reembed.job();
    return job?.kind === "start-failed" || job?.kind === "start-unknown" ? job : null;
  };
  const unconfirmed = () => reembed.job()?.kind === "unconfirmed";
  const actionBlocked = () => unconfirmed() || startStatus()?.kind === "start-unknown";
  const busy = () => !!reembed.pending() || reembed.checking();
  const percent = () => {
    const progress = running()?.progress;
    return progress?.total ? 100 * ((progress.completed ?? 0) + (progress.failed ?? 0)) / progress.total : 0;
  };
  return <PanelSection>
    <Text class="font-semibold text-foreground">{t("providers.panel.embedding_providers_re_embedding")}</Text>
    <Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_rebuild_stored_embeddings_with_the_running_provider")}</Text>
    <If when={props.runtime()}>{state => <View class="gap-1">
      <Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_saved")} {state().saved_selector === "auto" || !state().saved_selector
        ? t("providers.panel.embedding_providers_automatic_value1", { value1: String(props.displayProvider(state().desired_provider_id)) })
        : props.displayProvider(state().desired_provider_id ?? state().saved_selector)}</Text>
      <Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_running")} {props.displayProvider(state().live_provider_id)}</Text>
      <If when={state().state === "restart_required"}><Text accessibilityLiveRegion="polite" class="text-sm text-muted-foreground">
        {t("providers.panel.embedding_providers_restart_the_gateway_to_apply_the_saved_embedding")}
      </Text></If>
    </View>}</If>
    <If when={!props.settingsBusy() && (!props.runtime() || props.runtime()?.state === "unavailable")}>
      <Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_embedding_runtime_is_unavailable")}</Text>
    </If>
    <If when={reembed.pending() === "start"}><Text accessibilityLiveRegion="polite">{t("providers.panel.embedding_providers_starting_re_embedding")}</Text></If>
    <If when={running()}>{(job) => <View class="gap-2">
      <If when={job().stale} else={<Text accessibilityLiveRegion="polite">{t("providers.panel.embedding_providers_re_embedding_started")}</Text>}>
        <Text accessibilityLiveRegion="polite">{t("providers.panel.embedding_providers_re_embedding_live_status_unknown_after_disconnect")}</Text>
      </If>
      <Text class="text-sm text-muted-foreground">{job().stale ? t("providers.panel.embedding_providers_last_known_phase") : t("providers.panel.embedding_providers_re_embedding_in_progress")}
        {` · ${job().progress?.phase === "notes" ? t("providers.panel.embedding_providers_notes") : job().progress?.phase ?? t("providers.panel.embedding_providers_starting")}`}</Text>
      <If when={job().progress}>{(progress) => <View class="gap-1">
        <Text class="text-sm tabular-nums text-foreground">{progress().completed ?? 0}/{progress().total ?? 0} · {progress().failed ?? 0} {t("providers.panel.embedding_providers_failed")}</Text>
        <If when={(progress().total ?? 0) > 0}><Progress value={percent()} accessibilityLabel={t("providers.panel.embedding_providers_re_embedding_progress")} /></If>
      </View>}</If>
      <If when={job().cancelling}><Text accessibilityLiveRegion="polite">{t("providers.panel.embedding_providers_cancellation_requested_waiting_for_the_job_to_finish")}</Text></If>
      <If when={job().cancelFailed}><Text accessibilityLiveRegion="polite">{t("providers.panel.embedding_providers_could_not_confirm_the_cancellation_request")}</Text></If>
      <If when={!job().stale && !reembed.canCancel() && !reembed.checking()}>
        <Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_task_specific_cancellation_is_unavailable_on_this_connection")}</Text>
      </If>
    </View>}</If>
    <If when={finished()}>{(outcome) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{outcome().error ? t("providers.panel.embedding_providers_re_embedding_failed")
        : outcome().cancelled ? t("providers.panel.embedding_providers_re_embedding_cancelled")
          : outcome().errors?.length ? t("providers.panel.embedding_providers_re_embedding_completed_with_errors")
            : t("providers.panel.embedding_providers_re_embedding_completed_value1_memories_updated", { value1: String(outcome().facts_updated ?? 0) })}</Text>
      <If when={outcome().error}>{error => <PanelStatus error message={error()} />}</If>
      <If when={outcome().facts_total !== undefined}>
        <Text class="text-sm text-muted-foreground">
          {outcome().facts_total} {t("providers.panel.embedding_providers_scanned")}
          {outcome().facts_skipped === undefined ? "" : ` · ${outcome().facts_skipped} ${t("providers.panel.embedding_providers_skipped")}`}
        </Text>
      </If>
      <Each of={outcome().errors ?? []}>{(error) => <PanelStatus error message={error()} />}</Each>
    </View>}</If>
    <If when={startStatus()}>{(failure) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{failure().kind === "start-failed"
        ? t("providers.panel.embedding_providers_could_not_start_memory_re_embedding")
        : t("providers.panel.embedding_providers_the_gateway_did_not_confirm_whether_re_embedding")}</Text>
      <If when={failure().detail}><Text class="text-sm text-muted-foreground">{failure().detail}</Text></If>
    </View>}</If>
    <Text class={unconfirmed() ? "text-sm text-muted-foreground" : "hidden"} accessibilityLiveRegion="polite">
      {unconfirmed() ? t("providers.panel.embedding_providers_the_gateway_has_no_record_of_the_tracked") : ""}
    </Text>
    <Text class={reembed.checking() || reembed.statusUnavailable() ? "text-sm text-muted-foreground" : "hidden"} accessibilityLiveRegion="polite">
      {reembed.checking() ? t("providers.panel.embedding_providers_checking_re_embedding_status")
        : reembed.statusUnavailable() ? t("providers.panel.embedding_providers_could_not_read_re_embedding_status_from_this") : ""}
    </Text>
    <View class="flex-row flex-wrap gap-2">
      <View class={actionBlocked() ? "hidden" : "self-start"}>
        <PanelAction disabled={busy() || actionBlocked() || (running()
          ? !reembed.canCancel() || !!running()?.cancelling || !!running()?.stale
          : !target() || props.settingsBusy())}
          onPress={() => {
            if (running()) void reembed.cancel(props.sdk);
            else { const id = target(); if (id) void reembed.start(props.sdk, id); }
          }}
          label={actionBlocked() ? "" : running() ? t("providers.panel.embedding_providers_cancel_memory_re_embedding")
            : startStatus() ? t("providers.panel.embedding_providers_retry_re_embedding") : t("providers.panel.embedding_providers_re_embed_memories")} />
      </View>
      <PanelAction disabled={busy()} onPress={() => void reembed.reconcile(props.sdk, "current")}
        label={t("providers.panel.embedding_providers_check_current_migration")} />
    </View>
  </PanelSection>;
}
