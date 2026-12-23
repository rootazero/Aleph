import { MessageError, resolveMessage, type MessageRef } from "../i18n";
import { cleanup, computed, signal, Text, View, type JSX } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  AddProviderRow, ModelSettingsField, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle,
  ProviderStatusBadge, type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import { PanelAction, PanelCheck, PanelDialog, PanelSection, PanelStatus } from "../ui";
import { RpcError, type PanelSdk } from "./sdk";

type Preset = { key: string; name: string; color: string; endpoint: string; model: string };
type Persisted = {
  enabled: boolean;
  provider: string;
  custom_name?: string | null;
  api_base: string;
  models: string[];
  timeout_ms: number;
  rerank_weight: number;
  verified: boolean;
  has_api_key: boolean;
};
type Update = Omit<Persisted, "verified" | "has_api_key"> & { api_key?: string };
type Draft = {
  enabled: boolean;
  name: string;
  endpoint: string;
  models: string;
  timeout: string;
  weight: string;
  secret: string;
};
type Target = { kind: "preset"; preset: Preset } | { kind: "custom"; adding: boolean };
type Operation = "load" | "select" | "save" | "test";
type Receipt = { success?: boolean; error?: string; results_count?: number; top_score?: number; reload_impact?: { kind: string } | null };
type Feedback = { message: string | MessageRef; tone: "error" | "success"; detail?: string | MessageRef };

const CUSTOM_PROVIDER = "vllm";
const DEFAULT_TIMEOUT = 5000;
const DEFAULT_WEIGHT = 0.6;
const presetOf = (target: Target | null) => target?.kind === "preset" ? target.preset : undefined;
const providerOf = (target: Target) => presetOf(target)?.key ?? CUSTOM_PROVIDER;
const isCustom = (config: Persisted | null) => config?.provider === CUSTOM_PROVIDER && typeof config.custom_name === "string";
const sameModels = (left: string[], right: string[]) => left.length === right.length && left.every((model, index) => model === right[index]);
const modelsFrom = (value: string) => value.split(",").map(model => model.trim()).filter(Boolean);

function matchesTarget(target: Target, config: Persisted | null): config is Persisted {
  return config !== null && providerOf(target) === config.provider && (target.kind === "custom"
    ? !target.adding && isCustom(config) : !isCustom(config));
}

function draftFor(target: Target, config: Persisted): Draft {
  const saved = matchesTarget(target, config) ? config : null;
  const preset = presetOf(target);
  return {
    enabled: saved?.enabled ?? true,
    name: saved?.custom_name ?? "",
    endpoint: saved?.api_base ?? preset?.endpoint ?? "",
    models: saved?.models.join(", ") ?? preset?.model ?? "",
    timeout: String(saved?.timeout_ms ?? DEFAULT_TIMEOUT),
    weight: saved ? String(Number(saved.rerank_weight.toPrecision(7))) : String(DEFAULT_WEIGHT),
    secret: "",
  };
}

function matchesConnection(draft: Draft, target: Target, config: Persisted): boolean {
  return providerOf(target) === config.provider && draft.endpoint.trim() === config.api_base
    && sameModels(modelsFrom(draft.models), config.models) && Number(draft.timeout) === config.timeout_ms
    && !draft.secret.trim();
}

function RerankField(props: {
  label: string;
  disabled: boolean;
  value: string;
  placeholder?: string;
  hint?: string;
  masked?: boolean;
  keyboardType?: "number-pad" | "decimal-pad" | "url";
  action?: () => JSX.Element;
  onChange: (value: string) => void;
}) {
  return <ModelSettingsField title={props.label} disabled={props.disabled} value={props.value} placeholder={props.placeholder}
    masked={props.masked} keyboardType={props.keyboardType} headerAction={props.action} hint={props.hint}
    onChange={({ value }) => props.onChange(value)} />;
}

export function GatewayReranking(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const presets = PanelModel.rerankingPresets() as Preset[];
  const saved = signal<Persisted | null>(null);
  const keyStored = signal(false);
  const showKey = signal(false);
  const target = signal<Target | null>(null);
  const initialDraft = signal<Draft | null>(null);
  const draft = signal<Draft | null>(null);
  const opened = signal(false);
  const pending = signal<Operation | null>(null);
  const feedback = signal<Feedback | null>(null);
  const discard = signal<{ proceed: () => void } | null>(null);
  let disposed = false;
  cleanup(() => { disposed = true; });

  const t = props.t;
  const backLabel = () => t("providers.panel.reranking_back_to_reranking_providers");
  const addLabel = () => t("providers.panel.providers_add_custom_provider");
  const customTitle = () => saved()?.custom_name || t("providers.panel.reranking_custom_reranking_provider");
  const locked = () => pending() !== null || discard() !== null;
  const live = () => !disposed && sdk.active();
  const dirty = computed(() => {
    const initial = initialDraft();
    const current = draft();
    return !!initial && !!current && (Object.keys(initial) as (keyof Draft)[]).some(key => current[key] !== initial[key]);
  });
  const presetFor = (provider: string | undefined) => presets.find(row => row.key === provider);
  const customEndpoint = presetFor(CUSTOM_PROVIDER)?.endpoint;
  function targetFor(config: Persisted | null): Target | null {
    if (isCustom(config)) return { kind: "custom", adding: false };
    const preset = presetFor(config?.provider);
    return preset ? { kind: "preset", preset } : null;
  }
  const savedTarget = computed(() => targetFor(saved()));
  const activeLabel = () => t("providers.panel.reranking_active");
  const verifiedLabel = () => t("providers.panel.embedding_providers_verified");
  const verified = computed(() => {
    const selected = target();
    const current = draft();
    const config = saved();
    return !!selected && !!current && matchesTarget(selected, config)
      && config.verified && matchesConnection(current, selected, config);
  });

  async function run(operation: Operation, action: () => Promise<void>) {
    if (locked() || !live()) return;
    pending.set(operation);
    feedback.set(null);
    try {
      await action();
    } catch (failure) {
      if (!live()) return;
      const message: string | MessageRef = failure instanceof RpcError && failure.code === -32000
        ? { key: "providers.panel.reranking_reranking_settings_require_administrator_permission", args: undefined }
        : failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure);
      feedback.set({ message, tone: "error" });
    } finally {
      if (!disposed) pending.set(null);
    }
  }

  async function readSettings(provider?: string): Promise<Persisted> {
    const config = await sdk.invoke("rerank_config.get", provider ? { provider } : undefined) as Persisted | null;
    if (!config || typeof config.provider !== "string" || !Array.isArray(config.models) ||
      config.models.some(model => typeof model !== "string") || typeof config.api_base !== "string" ||
      !Number.isFinite(config.timeout_ms) || !Number.isFinite(config.rerank_weight)) {
      throw new MessageError(t, { key: "providers.panel.reranking_gateway_returned_unreadable_reranking_settings", args: undefined });
    }
    return config;
  }

  function show(next: Target | null, config: Persisted) {
    saved.set(config);
    keyStored.set(config.has_api_key === true);
    showKey.set(false);
    target.set(next);
    const nextDraft = next ? draftFor(next, config) : null;
    initialDraft.set(nextDraft);
    draft.set(nextDraft);
  }

  async function load() {
    const config = await readSettings();
    if (!live()) return;
    show(targetFor(config), config);
  }

  function requestChange(action: () => void) {
    if (locked()) return;
    if (dirty()) discard.set({ proceed: action });
    else action();
  }

  function select(next: Target) {
    requestChange(() => void run("select", async () => {
      const config = await readSettings(providerOf(next));
      if (!live()) return;
      show(next, config);
      opened.set(true);
    }));
  }

  function leaveDetail() {
    requestChange(() => {
      draft.set(initialDraft());
      showKey.set(false);
      feedback.set(null);
      opened.set(false);
    });
  }

  function cancelAdd() {
    requestChange(() => void run("load", async () => {
      await load();
      if (live()) opened.set(false);
    }));
  }

  function patch(fields: Partial<Draft>) {
    const current = draft();
    if (!current || locked()) return;
    draft.set({ ...current, ...fields });
    feedback.set(null);
  }

  function paramsFor(current: Draft, selected: Target): Update {
    const timeout = Number(current.timeout);
    const config = saved();
    const weight = matchesTarget(selected, config) && current.weight === initialDraft()?.weight
      ? config.rerank_weight : Number(current.weight);
    if (!Number.isSafeInteger(timeout) || timeout < 1 || !current.weight.trim() || !Number.isFinite(weight) || weight < 0 || weight > 1) {
      throw new MessageError(t, { key: "providers.panel.reranking_enter_a_positive_whole_timeout_and_a_weight", args: undefined });
    }
    const models = modelsFrom(current.models);
    if (!models.length) throw new MessageError(t, { key: "providers.panel.reranking_enter_at_least_one_reranking_model", args: undefined });
    const endpoint = current.endpoint.trim();
    if (selected.kind === "custom" && !endpoint) {
      throw new MessageError(t, { key: "providers.panel.reranking_api_base_url_is_required_for_custom_providers", args: undefined });
    }
    return {
      provider: providerOf(selected),
      enabled: current.enabled,
      api_base: endpoint,
      models,
      timeout_ms: timeout,
      rerank_weight: weight,
      ...(selected.kind === "custom" ? { custom_name: current.name.trim() }
        : selected.preset.key === CUSTOM_PROVIDER ? { custom_name: null } : {}),
      ...(current.secret.trim() ? { api_key: current.secret.trim() } : {}),
    };
  }

  async function apply(action: "save" | "test") {
    const current = draft();
    const selected = target();
    if (!current || !selected) return;
    const params = paramsFor(current, selected);
    const receipt = await sdk.invoke(action === "save" ? "rerank_config.update" : "rerank_config.test", params) as Receipt | null;
    if (!live()) return;
    if (receipt?.success !== true) {
      if (receipt?.error != null) throw new Error(receipt.error);
      throw new MessageError(t, { key: action === "save" ? "providers.panel.reranking_gateway_did_not_confirm_the_reranking_save" : "providers.panel.reranking_reranking_connection_test_failed", args: undefined });
    }
    const stored = await readSettings(params.provider);
    if (!live()) return;
    saved.set(stored);
    keyStored.set(stored.has_api_key === true);
    if (action === "save") {
      if (stored.provider !== params.provider || stored.api_base !== params.api_base || (stored.custom_name ?? null) !== (params.custom_name ?? null)
        || !sameModels(stored.models, params.models) || stored.timeout_ms !== params.timeout_ms || stored.enabled !== params.enabled
        || Math.abs(stored.rerank_weight - params.rerank_weight) > 0.000001 || (params.api_key && !stored.has_api_key)) {
        throw new MessageError(t, { key: "providers.panel.reranking_gateway_read_back_did_not_confirm_the_saved", args: undefined });
      }
      show(selected.kind === "custom" ? { kind: "custom", adding: false } : selected, stored);
      const detail: MessageRef | undefined = receipt.reload_impact?.kind === "restart"
        ? { key: "providers.panel.reranking_restart_aleph_server_to_apply_changes_to_memory", args: undefined } : undefined;
      feedback.set({ message: { key: "providers.panel.reranking_reranking_settings_saved", args: undefined }, detail, tone: "success" });
    } else {
      const message: MessageRef = verified()
        ? { key: "providers.panel.reranking_reranking_connection_verified", args: undefined }
        : { key: "providers.panel.reranking_reranking_connection_test_succeeded_save_and_retest_to", args: undefined };
      const count = receipt.results_count;
      const score = receipt.top_score;
      const detail: MessageRef | undefined = typeof count === "number" && typeof score === "number"
        ? { key: "providers.panel.reranking_results_count_top_score_value2", args: { count: String(count), value2: String(score.toFixed(3)) } } : undefined;
      feedback.set({ message, detail, tone: "success" });
    }
  }

  const feedbackView = () => <If when={feedback()}>{notice => <View class="gap-1">
    <PanelStatus error={notice().tone === "error"} message={resolveMessage(t, notice().message)} />
    <If when={notice().detail}><Text class="text-sm text-muted-foreground">{resolveMessage(t, notice().detail ?? "")}</Text></If>
  </View>}</If>;

  const list = () => <View class="gap-3">
    <ProviderSectionTitle>{t("providers.panel.reranking_preset_providers")}</ProviderSectionTitle>
    <If when={pending() === "load" && !saved()}><PanelStatus message={t("providers.panel.reranking_loading_reranking_providers")} /></If>
    <Each of={presets} key={row => row.key}>{row => <ProviderDirectoryRow
      title={row().name} subtitle={row().model} color={row().color}
      defaultBadge={savedTarget()?.kind === "preset" && row().key === saved()?.provider && saved()?.enabled ? activeLabel() : undefined}
      verifiedBadge={savedTarget()?.kind === "preset" && row().key === saved()?.provider && saved()?.verified ? verifiedLabel() : undefined}
      selected={presetOf(target())?.key === row().key} disabled={locked()}
      onPress={() => select({ kind: "preset", preset: row() })} />}</Each>
    <If when={isCustom(saved())}>
      <ProviderSectionTitle>{t("providers.panel.providers_custom_provider")}</ProviderSectionTitle>
      <ProviderDirectoryRow title={customTitle()} subtitle={saved()?.models[0]} defaultBadge={saved()?.enabled ? activeLabel() : undefined}
        verifiedBadge={saved()?.verified ? verifiedLabel() : undefined}
        selected={target()?.kind === "custom" && !adding()} disabled={locked()} onPress={() => select({ kind: "custom", adding: false })} />
    </If>
    <AddProviderRow label={addLabel()} disabled={locked()} onPress={() => select({ kind: "custom", adding: true })} />
    <PanelAction class="self-start" label={t("providers.panel.reranking_refresh_reranking_settings")}
      disabled={locked() || dirty()} onPress={() => void run("load", load)} />
    <If when={!props.wide() && !opened()}>{feedbackView()}</If>
  </View>;

  const adding = () => {
    const selected = target();
    return selected?.kind === "custom" && selected.adding;
  };
  const detailHeader = () => <>
    <If when={target()}>{selected => <View class="gap-2 border-b border-border px-6 pb-4 pt-4">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-lg font-semibold text-foreground">{presetOf(selected())?.name ?? (adding() ? addLabel() : customTitle())}</Text>
        <View class="flex-row flex-wrap gap-1">
          <ProviderStatusBadge label={matchesTarget(selected(), saved()) && saved()?.enabled ? activeLabel() : undefined} tone="primary" />
          <If when={adding()} else={<ProviderStatusBadge label={verified() ? verifiedLabel() : t("providers.panel.generation_unverified")}
            tone={verified() ? "success" : "neutral"} />}>
            <PanelAction tone="quiet" label={t("common.cancel")} disabled={locked()} onPress={cancelAdd} />
          </If>
        </View>
      </View>
      <Text class="text-sm text-muted-foreground">{selected().kind === "custom"
        ? t("providers.panel.reranking_configure_a_vllm_compatible_reranking_endpoint")
        : t("providers.panel.reranking_cross_encoder_reranking_provider")}</Text>
    </View>}</If>
    <If when={discard()}>{action => <PanelDialog title={t("providers.panel.embedding_providers_discard_unsaved_changes")}
      cancel={{ label: t("providers.panel.embedding_providers_keep_editing"), run: () => discard.set(null) }}
      confirm={{ label: t("providers.panel.embedding_providers_discard_changes"), tone: "danger", run: () => {
        const { proceed } = action();
        discard.set(null);
        proceed();
      } }} />}</If>
  </>;

  const detail = () => <View class="gap-4">
    <If when={!draft() && pending() !== "load"}><ProviderDetailEmpty title={t("providers.panel.reranking_select_a_provider_to_configure")}
      description={t("providers.panel.reranking_or_add_a_custom_reranking_provider")} /></If>
    <If when={draft()}>{current => <>
      <If when={target()?.kind === "custom"}>
        <PanelSection gap="gap-3">
          <ProviderSectionTitle>{t("providers.panel.reranking_provider_information")}</ProviderSectionTitle>
          <RerankField label={t("providers.panel.providers_provider_name")} value={current().name} disabled={locked()}
            placeholder={t("providers.panel.reranking_my_reranking_provider_optional")} onChange={name => patch({ name })} />
        </PanelSection>
      </If>
      <PanelSection gap="gap-3">
        <ProviderSectionTitle>{t("providers.panel.providers_configuration")}</ProviderSectionTitle>
        <RerankField label={t("providers.panel.reranking_reranking_api_key")} disabled={locked()} value={current().secret} masked={!showKey()}
          action={() => <PanelAction tone="quiet" label={showKey() ? t("providers.panel.reranking_hide_key") : t("providers.panel.reranking_show_key")}
            disabled={locked() || !current().secret} onPress={() => showKey.set(!showKey())} />}
          placeholder={t("providers.panel.reranking_enter_an_api_key")}
          hint={keyStored() ? t("providers.panel.reranking_api_key_stored_in_gateway_leave_blank_to")
            : target()?.kind === "custom" ? t("providers.panel.reranking_no_key_stored_optional_for_endpoints_without_authentication")
              : t("providers.panel.reranking_no_api_key_stored")}
          onChange={secret => patch({ secret })} />
        <RerankField label={t("providers.panel.reranking_reranking_models")} disabled={locked()} value={current().models}
          placeholder={t("providers.panel.reranking_model_identifiers")}
          hint={t("providers.panel.reranking_separate_model_ids_with_commas_the_first_model")}
          onChange={models => patch({ models })} />
        <RerankField label={t("providers.panel.reranking_reranking_endpoint")} disabled={locked()} value={current().endpoint} keyboardType="url"
          placeholder={presetOf(target())?.endpoint ?? customEndpoint}
          onChange={endpoint => patch({ endpoint })} />
        <If when={!adding()}><View class="gap-0.5">
          <PanelCheck label={t("providers.panel.reranking_enable_reranking")} checked={current().enabled} disabled={locked()}
            change={enabled => patch({ enabled })} />
          <Text class="text-xs text-muted-foreground">{t("providers.panel.reranking_reorder_retrieved_memory_results_with_this_provider")}</Text>
        </View></If>
      </PanelSection>
      <PanelSection gap="gap-3">
        <ProviderSectionTitle>{t("providers.panel.reranking_parameters")}</ProviderSectionTitle>
        <View class={props.wide() ? "flex-row gap-4" : "gap-3"}>
          <View class="min-w-0 flex-1"><RerankField label={t("providers.panel.reranking_reranking_timeout")} disabled={locked()} keyboardType="number-pad"
            value={current().timeout} hint={t("providers.panel.reranking_milliseconds")} onChange={timeout => patch({ timeout })} /></View>
          <View class="min-w-0 flex-1"><RerankField label={t("providers.panel.reranking_reranking_weight")} disabled={locked()} keyboardType="decimal-pad"
            value={current().weight} hint={t("providers.panel.reranking_0_uses_the_original_retrieval_score_1_uses")}
            onChange={weight => patch({ weight })} /></View>
        </View>
      </PanelSection>
    </>}</If>
    {feedbackView()}
    <If when={draft()}><View class="flex-row flex-wrap gap-2">
      <PanelAction label={pending() === "test" ? t("providers.panel.reranking_testing_connection") : t("providers.panel.reranking_test_reranking_connection")}
        disabled={locked()} onPress={() => void run("test", () => apply("test"))} />
      <PanelAction tone="primary" label={pending() === "save" ? t("providers.panel.providers_saving") : adding() ? t("providers.panel.reranking_add_provider") : t("providers.panel.reranking_save_reranking_settings")}
        disabled={locked()} onPress={() => void run("save", () => apply("save"))} />
    </View></If>
  </View>;

  void run("load", load);
  return <ModelSettingsLayout page="reranking" t={props.t} wide={props.wide} detailOpen={opened}
    onBack={leaveDetail} backLabel={backLabel} backDisabled={locked} list={list} detailHeader={detailHeader} detail={detail} />;
}
