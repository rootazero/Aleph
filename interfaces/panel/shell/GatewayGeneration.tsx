import { MessageError, type MessageRef, type Translator } from "../i18n";
import { cleanup, openUrl, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelDialog, PanelEmpty, PanelInput, PanelSection, PanelSelect, PanelStatus } from "../ui";
import { AddProviderRow, ModelSettingsField, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { GenerationRange } from "./GenerationSettingsControls";
import type { PanelSdk } from "./sdk";

const modalities = {
  image: ({ key: "providers.panel.generation_image", args: undefined } as const), video: ({ key: "providers.panel.generation_video", args: undefined } as const), audio: ({ key: "providers.panel.generation_audio", args: undefined } as const),
  speech: ({ key: "providers.panel.generation_speech", args: undefined } as const), transcription: ({ key: "providers.panel.generation_transcription", args: undefined } as const),
} as const;
type Modality = keyof typeof modalities;
type Preset = { id: string; display_name: string; provider_type: string; base_url?: string; default_model: string; modalities: (Modality | "music")[];
  notes?: string | null; homepage?: string | null; signup_url?: string | null };
type ProviderConfig = {
  provider_type: string; models: string[]; enabled: boolean; base_url?: string | null;
  edit_url?: string | null; voices_url?: string | null; timeout_seconds?: number | null;
  capabilities?: Modality[]; verified?: boolean; color?: string;
  defaults?: { voice?: string | null; speed?: number | null; language?: string | null; format?: string | null; [key: string]: unknown };
};
type Provider = { name: string; config: ProviderConfig; generation_type: Modality; is_default_for: Modality[]; has_api_key: boolean };
type Settings = { output_dir: string | null; auto_paste_threshold_mb: number; background_task_threshold_seconds: number };
type Draft = {
  row?: Provider; name: string; type: string; endpoint: string; editEndpoint: string; voicesEndpoint: string;
  models: string; timeout: string; automaticTimeout: boolean; voice: string; speed: string; language: string;
  format: string; enabled: boolean; key: string;
};
type MediaDraft = { output: string; paste: string; background: string };
type Voice = { id: string; name: string };
type Label = MessageRef;
type Page = { kind: "empty" } | { kind: "picker" } | { kind: "preset"; preset: Preset } |
  { kind: "custom" } | { kind: "existing"; name: string } | { kind: "media" };
type ProviderPage = Extract<Page, { kind: "custom" | "existing" | "preset" }>;
type RecoveredDraft =
  | { page: ProviderPage; modality: Modality; initial: Draft; draft: Draft; acknowledged: boolean }
  | { page: { kind: "media" }; modality: Modality; initial: MediaDraft; draft: MediaDraft };
export type GenerationDraftRecovery = { current: RecoveredDraft | null };

const speechFormats = (t: Translator) => [{ value: "mp3", title: t("providers.panel.field_mp3") }, { value: "opus", title: t("providers.panel.field_opus") },
  { value: "aac", title: t("providers.panel.field_aac") }, { value: "flac", title: t("providers.panel.field_flac") }];
const optional = (value: string) => value.trim() || null;
const modelNames = (value: string) => value.split(",").map((item) => item.trim()).filter(Boolean);
const sameItems = (left: readonly string[], right: readonly string[]) =>
  left.length === right.length && left.every((item, index) => item === right[index]);

function speechEndpoint(type: string, endpoint: string) {
  const adapter = type.trim().toLowerCase();
  const configured = endpoint.trim();
  if (adapter === "local") return `${(configured || "http://127.0.0.1:8000/v1").replace(/\/+$/, "")}/audio/speech`;
  // The OpenAI TTS adapter completes bases with the Core URL resolver.
  if (adapter !== "openai_tts" && adapter !== "tts") return null;
  const base = (configured || "https://api.openai.com").replace(/\/+$/, "");
  if (!/^https?:\/\/[^/]+/.test(base)) return null;
  const address = base.replace(/^https?:\/\//, "");
  if (address.endsWith("/v1")) return `${base.slice(0, -3)}/v1/audio/speech`;
  return address.includes("/") ? base : `${base}/v1/audio/speech`;
}

function fields(row?: Provider, preset?: Preset): Draft {
  const config = row?.config;
  return {
    row, name: row?.name ?? preset?.id ?? "", type: config?.provider_type ?? preset?.provider_type ?? "",
    endpoint: config?.base_url ?? preset?.base_url ?? "", editEndpoint: config?.edit_url ?? "",
    voicesEndpoint: config?.voices_url ?? "", models: config?.models.join(", ") ?? preset?.default_model ?? "",
    timeout: String(config?.timeout_seconds ?? 60), automaticTimeout: config?.timeout_seconds == null,
    voice: config?.defaults?.voice ?? "", speed: String(config?.defaults?.speed ?? ""),
    language: config?.defaults?.language ?? "", format: config?.defaults?.format ?? "",
    enabled: config?.enabled ?? true, key: "",
  };
}

function recoverEdits<T extends object>(persisted: T, initial: T, draft: T, excluded: ReadonlySet<string>) {
  const changed = Object.entries(draft).filter(([name, value]) =>
    !excluded.has(name) && value !== initial[name as keyof T]);
  return { ...persisted, ...Object.fromEntries(changed) };
}

const recoveryExcludedFields = new Set(["row", "key"]);

export function GatewayGeneration(props: ModelSettingsPresentation & { sdk: PanelSdk; recovery: GenerationDraftRecovery }) {
  const { sdk, recovery } = props;
  const t = props.t;
  const modality = signal<Modality>("image");
  const rows = signal<Provider[] | null>(null);
  const presets = signal<Preset[]>([]);
  const page = signal<Page>({ kind: "empty" });
  const catalogueQuery = signal("");
  const draft = signal<Draft | null>(null);
  const media = signal<MediaDraft | null>(null);
  const voices = signal<Voice[]>([]);
  const voiceState = signal<"idle" | "loading" | "empty" | "ready" | "failed">("idle");
  let voiceRequest = 0;
  const pending = signal(false);
  const discard = signal<(() => void) | null>(null);
  const deleting = signal(false);
  const status = signal<Label | string | null>(null);
  let original: Draft | null = null;
  let acknowledgedDraft: Draft | null = null;
  let savedMedia: MediaDraft | null = null;
  const locked = () => pending() || !!discard();

  cleanup(() => {
    const current = page();
    const provider = draft();
    const changedMedia = media();
    if ((current.kind === "custom" || current.kind === "existing" || current.kind === "preset") &&
        original && provider && provider !== original) {
      recovery.current = { page: current, modality: modality(), initial: original,
        draft: { ...provider, key: "" }, acknowledged: acknowledgedDraft === provider };
    } else if (current.kind === "media" && savedMedia && changedMedia && changedMedia !== savedMedia) {
      recovery.current = { page: current, modality: modality(), initial: savedMedia, draft: changedMedia };
    }
  });

  async function run(action: () => Promise<void>) {
    if (locked() || !sdk.active()) return;
    pending.set(true);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (sdk.active()) status.set(error instanceof MessageError ? error.ref : error instanceof Error ? error.message : String(error));
    } finally {
      if (sdk.active()) pending.set(false);
    }
  }

  async function directory() {
    const value = await sdk.invoke("generation_providers.list") as Provider[] | null;
    if (!Array.isArray(value)) throw new MessageError(t, ({ key: "providers.panel.generation_could_not_load_generation_providers", args: undefined } as const));
    if (sdk.active()) rows.set(value);
    return value;
  }

  async function readMedia() {
    const config = await sdk.invoke("generation_config.get") as Settings | null;
    if (typeof config?.auto_paste_threshold_mb !== "number" || typeof config.background_task_threshold_seconds !== "number") {
      throw new MessageError(t, ({ key: "providers.panel.generation_could_not_load_generated_media_settings", args: undefined } as const));
    }
    return config;
  }

  function applyMedia(config: Settings) {
    savedMedia = { output: config.output_dir ?? "", paste: String(config.auto_paste_threshold_mb),
      background: String(config.background_task_threshold_seconds) };
    media.set(savedMedia);
  }

  async function refreshMedia() {
    const config = await readMedia();
    if (sdk.active()) applyMedia(config);
  }

  async function refresh() {
    await Promise.all([
      directory(),
      sdk.invoke("generation_providers.list_presets").then((catalogue) => {
        if (!sdk.active()) return;
        if (!Array.isArray(catalogue)) throw new MessageError(t, ({ key: "providers.panel.generation_could_not_load_generation_presets", args: undefined } as const));
        presets.set(catalogue as Preset[]);
      }),
      ...(page().kind === "media" ? [refreshMedia()] : []),
    ]);
  }

  function storedConnection(current: Draft) {
    const stored = current.row?.config;
    return !!stored && !current.key.trim() && current.type.trim() === stored.provider_type &&
      optional(current.endpoint) === (stored.base_url ?? null) && sameItems(modelNames(current.models), stored.models);
  }

  function hasStoredVoiceSource(current: Draft) {
    const stored = current.row?.config;
    return modality() === "speech" && !!stored && storedConnection(current) &&
      optional(current.voicesEndpoint) === (stored.voices_url ?? null);
  }

  function clearVoices() {
    voiceRequest++;
    voices.set([]);
    voiceState.set("idle");
  }

  async function loadVoices(current: Draft) {
    if (!hasStoredVoiceSource(current)) return;
    const request = ++voiceRequest;
    voiceState.set("loading");
    try {
      const items = await sdk.invoke("generation_providers.voices", { provider_id: current.name });
      if (!sdk.active() || request !== voiceRequest) return;
      if (!Array.isArray(items)) throw new Error("Malformed voice catalogue");
      const available = (items as Voice[]).filter((item) => typeof item?.id === "string" && item.id && typeof item.name === "string");
      const unique = [...new Map(available.map((item) => [item.id, item])).values()];
      voices.set(unique);
      voiceState.set(unique.length ? "ready" : "empty");
    } catch {
      if (sdk.active() && request === voiceRequest) {
        voices.set([]);
        voiceState.set("failed");
      }
    }
  }

  async function loadPage() {
    await refresh();
    if (sdk.active()) await restoreDraft();
  }

  async function restoreDraft() {
    const recovered = recovery.current;
    if (!recovered) return;
    if (!("acknowledged" in recovered)) {
      await refreshMedia();
      if (!sdk.active() || !savedMedia) return;
      modality.set(recovered.modality);
      page.set({ kind: "media" });
      media.set(recoverEdits(savedMedia, recovered.initial, recovered.draft, recoveryExcludedFields));
    } else {
      const name = recovered.draft.name.trim();
      const persisted = recovered.page.kind === "existing" || recovered.acknowledged;
      const detail = persisted ? await sdk.invoke("generation_providers.get", { name }) as Provider : undefined;
      if (!sdk.active()) return;
      const stillListed = rows()?.some((row) => row.name === name && row.generation_type === recovered.modality);
      if (persisted && (detail?.name !== name || !stillListed)) {
        throw new MessageError(t, ({ key: "providers.panel.generation_could_not_reload_the_provider_for_the_retained", args: undefined } as const));
      }
      modality.set(recovered.modality);
      page.set(detail ? { kind: "existing", name } : recovered.page);
      const initial = detail ? fields({ ...detail, generation_type: recovered.modality }) : recovered.initial;
      const restored = recoverEdits(initial, recovered.initial, recovered.draft, recoveryExcludedFields);
      applyDraft(initial, restored);
      if (recovered.acknowledged) acknowledgedDraft = restored;
    }
    recovery.current = null;
    status.set({ key: "providers.panel.generation_recovered_unsaved_generation_settings", args: undefined });
  }

  function applyDraft(next: Draft | null, edited = next) {
    original = next;
    acknowledgedDraft = null;
    draft.set(edited);
    clearVoices();
    deleting.set(false);
    if (edited) void loadVoices(edited);
  }

  function navigate(action: () => void) {
    if (locked()) return;
    if ((draft() && draft() !== original) || (page().kind === "media" && media() !== savedMedia)) {
      discard.set(action);
    } else {
      status.set(null);
      action();
    }
  }

  function discardChanges() {
    const action = discard();
    if (!action || pending()) return;
    discard.set(null);
    status.set(null);
    draft.set(original);
    media.set(savedMedia);
    action();
  }

  function selectModality(next: Modality) {
    modality.set(next);
    applyDraft(null);
    page.set({ kind: "empty" });
  }

  function openProvider(row?: Provider, preset?: Preset) {
    navigate(() => void run(async () => {
      const detail = row ? await sdk.invoke("generation_providers.get", { name: row.name }) as Provider : undefined;
      if (row && detail?.name !== row.name) throw new MessageError(t, ({ key: "providers.panel.generation_could_not_read_the_selected_provider", args: undefined } as const));
      if (!sdk.active()) return;
      const saved = row && detail ? { ...detail, generation_type: row.generation_type } : undefined;
      if (saved) modality.set(saved.generation_type);
      page.set(saved ? { kind: "existing", name: saved.name } : preset ? { kind: "preset", preset } : { kind: "custom" });
      const next = fields(saved, preset);
      if (!row && !preset) next.type = modality() === "speech" ? "openai_tts" : modality() === "image" ? "openai" : "openai_compat";
      applyDraft(next);
    }));
  }

  function patch(values: Partial<Draft>) {
    const current = draft();
    if (locked() || !current) return;
    const next = { ...current, ...values };
    draft.set(next);
    if (hasStoredVoiceSource(current) && !hasStoredVoiceSource(next)) clearVoices();
    if (!hasStoredVoiceSource(current) && hasStoredVoiceSource(next)) void loadVoices(next);
  }

  function positive(value: string, integer = true) {
    const number = Number(value);
    if (!Number.isFinite(number) || number <= 0 || (integer && !Number.isSafeInteger(number))) {
      throw new MessageError(t, {
        key: integer ? "providers.panel.generation_enter_a_positive_whole_number" : "providers.panel.generation_enter_a_positive_number",
        args: undefined,
      });
    }
    return number;
  }

  async function write(method: string, params: Record<string, unknown>) {
    const receipt = await sdk.invoke(method, params) as { success?: boolean; credential_cleanup?: string } | null;
    if (receipt?.success !== true) throw new MessageError(t, ({ key: "providers.panel.generation_gateway_did_not_confirm_the_change_refresh_to", args: undefined } as const));
    return receipt;
  }

  function saveProvider(current: Draft) {
    void run(async () => {
      const name = current.name.trim();
      const type = current.type.trim();
      if (!name || !type) throw new MessageError(t, ({ key: "providers.panel.generation_enter_a_provider_name_and_type", args: undefined } as const));
      const previous = current.row?.config;
      const config = {
        ...previous, provider_type: type, base_url: optional(current.endpoint),
        edit_url: optional(current.editEndpoint), voices_url: optional(current.voicesEndpoint),
        models: modelNames(current.models), enabled: current.enabled,
        capabilities: previous?.capabilities ?? [modality()],
        timeout_seconds: current.automaticTimeout ? null : positive(current.timeout),
        defaults: { ...previous?.defaults, voice: optional(current.voice),
          speed: current.speed.trim() ? positive(current.speed, false) : null,
          language: optional(current.language), format: optional(current.format) },
        ...(current.key.trim() && { api_key: current.key.trim() }),
      };
      if (acknowledgedDraft !== current) {
        const update = current.row || acknowledgedDraft?.name.trim() === name;
        await write(update ? "generation_providers.update" : "generation_providers.create",
          { name, config, generation_type: modality() });
        acknowledgedDraft = current;
      }
      const confirmed = (await directory()).find((row) => row.name === name && row.generation_type === modality());
      if (!sdk.active()) return;
      const actual = confirmed?.config;
      const defaults = actual?.defaults;
      // Core resolves empty bases and model lists from the active preset configuration.
      if (!actual || actual.provider_type !== type || actual.enabled !== config.enabled ||
          (config.base_url !== null && actual.base_url !== config.base_url) ||
          (config.models.length > 0 && !sameItems(actual.models, config.models)) ||
          (actual.edit_url ?? null) !== config.edit_url || (actual.voices_url ?? null) !== config.voices_url ||
          (actual.timeout_seconds ?? null) !== config.timeout_seconds ||
          (defaults?.voice ?? null) !== config.defaults.voice || (defaults?.format ?? null) !== config.defaults.format ||
          (defaults?.language ?? null) !== config.defaults.language ||
          (defaults?.speed == null ? null : Math.fround(defaults.speed)) !==
            (config.defaults.speed == null ? null : Math.fround(config.defaults.speed)) ||
          (previous?.capabilities && !sameItems(actual.capabilities ?? [], previous.capabilities)) ||
          ((current.key.trim() || current.row?.has_api_key) && !confirmed?.has_api_key)) {
        throw new MessageError(t, ({ key: "providers.panel.generation_could_not_confirm_the_saved_generation_provider", args: undefined } as const));
      }
      page.set({ kind: "existing", name });
      applyDraft(fields(confirmed));
      status.set({ key: "providers.panel.generation_generation_provider_saved", args: undefined });
    });
  }

  function changeProvider(row: Provider, remove: boolean) {
    void run(async () => {
      const receipt = await write(remove ? "generation_providers.delete" : "generation_providers.setDefault",
        remove ? { name: row.name } : { name: row.name, generation_type: modality() });
      const confirmed = (await directory()).find((record) =>
        record.name === row.name && (remove || record.generation_type === modality()));
      if (!sdk.active()) return;
      if (remove ? !!confirmed : !confirmed?.is_default_for.includes(modality())) {
        throw new MessageError(t, ({ key: "providers.panel.generation_gateway_read_back_did_not_confirm_the_change", args: undefined } as const));
      }
      applyDraft(confirmed ? fields(confirmed) : null);
      if (remove) {
        page.set({ kind: "empty" });
      }
      if (remove && receipt.credential_cleanup?.startsWith("failed:")) {
        status.set({ key: "providers.panel.credential_cleanup", args: { detail: String(receipt.credential_cleanup) } });
      } else {
        status.set(remove ? ({ key: "providers.panel.generation_generation_provider_removed", args: undefined } as const) : ({ key: "providers.panel.generation_default_generation_provider_saved", args: undefined } as const));
      }
    });
  }

  function probe(current: Draft) {
    void run(async () => {
      const saved = storedConnection(current) ? current.row : undefined;
      const key = optional(current.key);
      if (!saved && !key) {
        throw new MessageError(t, ({ key: "providers.panel.generation_enter_an_api_key_to_test_this_draft", args: undefined } as const));
      }
      const result = await sdk.invoke("generation_providers.test", {
        ...(saved && { name: saved.name }), provider_type: current.type.trim(), api_key: key,
        base_url: optional(current.endpoint),
      }) as { success?: boolean; message?: string } | null;
      if (typeof result?.success !== "boolean") {
        throw new MessageError(t, ({ key: "providers.panel.generation_gateway_did_not_return_a_connection_test_result", args: undefined } as const));
      }
      if (!sdk.active()) return;
      if (saved) {
        const confirmed = (await directory()).find((row) => row.name === saved.name && row.generation_type === saved.generation_type);
        if (!sdk.active()) return;
        if (!confirmed) throw new MessageError(t, ({ key: "providers.panel.generation_could_not_read_the_saved_verification_status", args: undefined } as const));
        const next = { ...current, row: confirmed };
        if (current === original) original = next;
        else if (original) original = { ...original, row: confirmed };
        draft.set(next);
      }
      status.set(result.success ? ({ key: "providers.panel.generation_generation_connection_test_succeeded", args: undefined } as const)
        : result.message ?? ({ key: "providers.panel.generation_generation_connection_test_failed", args: undefined } as const));
    });
  }

  function saveMedia(value: MediaDraft) {
    void run(async () => {
      const latest = await readMedia();
      const next = { ...latest, output_dir: value.output.trim() || null,
        auto_paste_threshold_mb: positive(value.paste), background_task_threshold_seconds: positive(value.background) };
      await write("generation_config.update", next);
      const confirmed = await readMedia();
      if (!sdk.active()) return;
      if (confirmed.output_dir !== next.output_dir || confirmed.auto_paste_threshold_mb !== next.auto_paste_threshold_mb ||
          confirmed.background_task_threshold_seconds !== next.background_task_threshold_seconds) {
        throw new MessageError(t, ({ key: "providers.panel.generation_could_not_confirm_the_saved_media_settings", args: undefined } as const));
      }
      applyMedia(confirmed);
      status.set({ key: "providers.panel.generation_generated_media_settings_saved", args: undefined });
    });
  }

  function openPresetLink(url: string) {
    void openUrl(url).then(
      (result) => { if (sdk.active() && !result.opened) status.set({ key: "providers.panel.generation_could_not_open_the_provider_link", args: undefined }); },
      () => { if (sdk.active()) status.set({ key: "providers.panel.generation_could_not_open_the_provider_link", args: undefined }); },
    );
  }

  const field = (name: Label, value: () => string, update: (value: string) => void, disabled: () => boolean = () => false, masked = false) =>
    <GenerationField label={t(name)} value={value()} disabled={locked() || disabled()} masked={masked} change={update} />;
  const visibleRows = () => (rows() ?? []).filter((row) => row.generation_type === modality());
  const configuredPreset = (id: string) => rows()?.find((row) => row.name === id);
  const isPreset = (row: Provider) => presets().some((preset) => preset.id === row.name);
  const selectedProvider = () => { const current = page(); return current.kind === "existing" ? current.name : null; };
  const selectedPreset = () => { const current = page(); return current.kind === "preset" ? current.preset : null; };
  const catalogue = () => {
    const query = catalogueQuery().trim().toLowerCase();
    return presets().filter((entry) => (entry.modalities.includes(modality()) ||
      (modality() === "audio" && entry.modalities.includes("music"))) &&
      [entry.display_name, entry.id, entry.default_model].some((value) => value.toLowerCase().includes(query)));
  };
  const modalityMarks: Record<Modality, string> = { image: "▧", video: "▷", audio: "♫", speech: "◖", transcription: "≡" };
  const providerRows = (entries: Provider[]) => <Each of={entries} key={(row) => row.name}>{(row) => <ProviderDirectoryRow
    title={row().name} subtitle={[row().config.models[0] || row().config.provider_type,
      row().config.verified ? t("providers.panel.embedding_providers_verified") : null,
      !row().config.enabled && row().is_default_for.includes(modality()) ? t("providers.panel.generation_disabled") : null].filter(Boolean).join(" · ")}
    color={row().config.color} mark={modalityMarks[modality()]}
    badge={row().is_default_for.includes(modality()) ? t("providers.panel.embedding_providers_default") : !row().config.enabled ? t("providers.panel.generation_disabled") : undefined}
    selected={selectedProvider() === row().name} disabled={locked()} onPress={() => openProvider(row())} />}</Each>;
  const list = () => <View class="gap-4">
    <View class="flex-row flex-wrap gap-1 border-b border-border pb-3">
      <Each of={Object.keys(modalities) as Modality[]} key={(key) => key}>{(key) =>
        <PanelAction tone="quiet" disabled={locked()} accessibilityLabel={t(modalities[key()])}
          selected={key() === modality()} accessibilityState={{ selected: key() === modality() }}
          class="border-border selected:border-primary selected:bg-sidebar-accent"
          onPress={() => navigate(() => selectModality(key()))}>
          <View class="flex-row items-center gap-1"><Text class="text-sm">{modalityMarks[key()]}</Text><Text class="text-sm">{t(modalities[key()])}</Text></View>
        </PanelAction>}
      </Each>
    </View>
    <View class="gap-2">
      <AddProviderRow label={page().kind === "picker" ? t("providers.panel.generation_hide_generation_provider_catalogue")
        : t("providers.panel.generation_browse_generation_provider_presets")} disabled={locked() || !rows()}
        onPress={() => navigate(() => { page.set(page().kind === "picker" ? { kind: "empty" } : { kind: "picker" }); applyDraft(null); })} />
    </View>
    <View class="gap-2">
      <ProviderSectionTitle>{t("providers.panel.generation_configured_providers")}</ProviderSectionTitle>
      <If when={rows() && !visibleRows().length}><PanelEmpty text={t("providers.panel.generation_no_providers_for_this_modality")} /></If>
      <If when={visibleRows().some(isPreset)}>
        <ProviderSectionTitle>{t("providers.panel.generation_configured_presets")}</ProviderSectionTitle>
        {() => providerRows(visibleRows().filter(isPreset))}
      </If>
      <If when={visibleRows().some((row) => !isPreset(row))}>
        <ProviderSectionTitle>{t("providers.panel.embedding_providers_custom_providers")}</ProviderSectionTitle>
        {() => providerRows(visibleRows().filter((row) => !isPreset(row)))}
      </If>
    </View>
    <AddProviderRow label={t("providers.panel.generation_add_custom_generation_provider")} disabled={locked() || !rows()} onPress={() => openProvider()} />
    <View class="border-t border-border pt-4">
      <PanelAction class="justify-start" disabled={locked()} onPress={() => navigate(() => {
        page.set({ kind: "media" });
        applyDraft(null);
        void run(refreshMedia);
      })}>
        <Text class="text-lg font-semibold text-foreground">{t("providers.panel.generation_generated_media_settings")}</Text>
      </PanelAction>
      <PanelAction class="self-start" disabled={locked()} onPress={() => navigate(() => void run(loadPage))}
        label={t("providers.panel.generation_refresh_generation_settings")} />
    </View>
  </View>;

  const detail = () => <View class="gap-3">
    <If when={discard()}><PanelSection>
      <Text class="text-sm text-foreground">{t("providers.panel.embedding_providers_discard_unsaved_changes")}</Text>
      <View class="flex-row gap-2">
        <PanelAction onPress={() => discard.set(null)} label={t("providers.panel.embedding_providers_keep_editing")} />
        <PanelAction tone="danger" onPress={discardChanges} label={t("providers.panel.embedding_providers_discard_changes")} />
      </View>
    </PanelSection></If>
    <If when={page().kind === "picker"}><PanelSection gap="gap-3">
      <ProviderSectionTitle>{t("providers.panel.generation_generation_provider_presets")}</ProviderSectionTitle>
      <PanelInput accessibilityLabel={t("providers.panel.generation_search_generation_presets")}
        placeholder={t("providers.panel.generation_search_name_or_model")} value={catalogueQuery()}
        onChange={({ value }) => catalogueQuery.set(value)} />
      <If when={catalogue().length === 0}>
        <PanelEmpty text={t("providers.panel.generation_no_matching_presets_for_this_modality")} />
      </If>
      <Each of={catalogue()} key={(entry) => entry.id}>{(entry) => <ProviderDirectoryRow title={entry().display_name} subtitle={entry().default_model}
        badge={configuredPreset(entry().id) ? t("providers.panel.generation_configured") : undefined}
        mark={modalityMarks[modality()]} disabled={locked() || !rows()}
        onPress={() => {
          const provider = configuredPreset(entry().id);
          if (provider) openProvider(provider);
          else openProvider(undefined, entry());
        }} />}</Each>
    </PanelSection></If>
    <If when={page().kind === "media" && !media()}><PanelSection gap="gap-3">
      <Text class="text-lg font-semibold text-foreground">{t("providers.panel.generation_generated_media")}</Text>
      <PanelAction class="self-start" disabled={locked()}
        onPress={() => void run(refreshMedia)} label={t("providers.panel.generation_retry_generated_media_settings")} />
    </PanelSection></If>
    <If when={page().kind === "media" ? media() : null}>{(value) => <PanelSection gap="gap-3">
      <Text class="text-lg font-semibold text-foreground">{t("providers.panel.generation_generated_media")}</Text>
      <Text class="text-sm text-muted-foreground">{t("providers.panel.generation_aleph_saves_these_preferences_for_future_use")}</Text>
      {field(({ key: "providers.panel.generation_generation_output_directory", args: undefined } as const), () => value().output, (output) => media.set({ ...value(), output }))}
      <GenerationRange label={t("providers.panel.generation_generation_attachment_threshold")}
        sliderLabel={t("providers.panel.generation_attachment_threshold_slider")}
        hint={t("providers.panel.generation_maximum_generated_attachment_size_to_paste_automatically_in")}
        value={value().paste} min={1} max={100} step={1} fallback={10} disabled={locked()}
        onChange={(paste) => media.set({ ...value(), paste })} />
      <GenerationRange label={t("providers.panel.generation_generation_background_threshold")}
        sliderLabel={t("providers.panel.generation_background_threshold_slider")}
        hint={t("providers.panel.generation_time_before_generation_moves_to_the_background_in")}
        value={value().background} min={5} max={300} step={5} fallback={30} disabled={locked()}
        onChange={(background) => media.set({ ...value(), background })} />
      <PanelAction tone="primary" class="self-start" disabled={locked()} onPress={() => saveMedia(value())}
        label={t("providers.panel.generation_save_generated_media_settings")} />
    </PanelSection>}</If>
    <If when={page().kind === "empty"}><ProviderDetailEmpty title={t("providers.panel.generation_select_a_provider_to_view_details")} /></If>
    <If when={page().kind === "existing" || page().kind === "preset" || page().kind === "custom" ? draft() : null}>{(value) => <PanelSection gap="gap-3">
      <Text class="text-lg font-semibold text-foreground">{value().row?.name ?? (selectedPreset()
        ? t(({ key: "providers.panel.generation_set_up_display_name", args: { display_name: String(selectedPreset()?.display_name) } } as const))
        : t("providers.panel.generation_new_generation_provider"))}</Text>
      <If when={selectedPreset()}>{(preset) => <View class="gap-2">
        <If when={preset().notes}><Text class="text-sm text-muted-foreground">{preset().notes}</Text></If>
        <If when={preset().homepage}><PanelAction class="self-start" onPress={() => openPresetLink(preset().homepage!)}
          label={t("providers.panel.generation_open_provider_homepage")} /></If>
        <If when={preset().signup_url}><PanelAction class="self-start" onPress={() => openPresetLink(preset().signup_url!)}
          label={t("providers.panel.generation_open_signup_page")} /></If>
      </View>}</If>
      {field(({ key: "providers.panel.generation_generation_provider_name", args: undefined } as const), () => value().name, (name) => patch({ name }), () => !!value().row || !!selectedPreset())}
      <If when={page().kind === "custom"}>
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_use_a_name_that_is_unique_across_all")}</Text>
      </If>
      {field(({ key: "providers.panel.generation_generation_provider_type", args: undefined } as const), () => value().type, (type) => patch({ type }), () => !!selectedPreset())}
      <If when={page().kind === "custom" && modality() === "speech"}>
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_use_the_type_supported_by_your_speech_service")}</Text>
      </If>
      {field(({ key: "providers.panel.generation_generation_api_base_url", args: undefined } as const), () => value().endpoint, (endpoint) => patch({ endpoint }))}
      <If when={page().kind === "custom"}>
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_enter_the_provider_s_api_base_or_a")}</Text>
      </If>
      <If when={modality() === "image"}>
        {field(({ key: "providers.panel.generation_image_edit_url", args: undefined } as const), () => value().editEndpoint, (editEndpoint) => patch({ editEndpoint }))}
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_optional_endpoint_for_editing_existing_images")}</Text>
      </If>
      {field(({ key: "providers.panel.generation_generation_models", args: undefined } as const), () => value().models, (models) => patch({ models }))}
      <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_separate_model_ids_with_commas")}</Text>
      <PanelCheck label={t("providers.panel.generation_automatic_generation_timeout")} disabled={locked()}
        checked={value().automaticTimeout} change={(checked) => patch({ automaticTimeout: checked })} />
      <If when={value().automaticTimeout}>
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_use_the_configured_or_provider_default_timeout")}</Text>
      </If>
      <GenerationRange label={t("providers.panel.generation_generation_timeout")}
        sliderLabel={t("providers.panel.generation_generation_timeout_slider")} value={value().timeout}
        min={10} max={600} step={10} fallback={60} disabled={locked() || value().automaticTimeout}
        onChange={(timeout) => patch({ timeout })} />
      {field(({ key: "providers.panel.generation_generation_api_key", args: undefined } as const), () => value().key, (key) => patch({ key }), () => false, true)}
      <If when={value().row?.has_api_key}><Text class="text-sm text-muted-foreground">{t("providers.panel.embedding_providers_an_api_key_is_stored_leave_blank_to")}</Text></If>
      <PanelCheck label={t("providers.panel.generation_enable_generation_provider")} disabled={locked()}
        checked={value().enabled} change={(checked) => patch({ enabled: checked })} />
      <If when={modality() === "speech" || modality() === "transcription"}>
        {field(({ key: "providers.panel.generation_generation_language", args: undefined } as const), () => value().language, (language) => patch({ language }))}
      </If>
      <If when={modality() === "speech"}>
        <If when={voiceState() === "ready"}>
          <PanelSelect label={t("providers.panel.generation_available_voices")} value={value().voice || null}
            items={voices().map((voice) => ({ value: voice.id, title: voice.name }))} disabled={locked()}
            onChange={(voice) => { if (voice) patch({ voice }); }} />
        </If>
        {field(({ key: "providers.panel.generation_default_voice", args: undefined } as const), () => value().voice, (voice) => patch({ voice }))}
        <GenerationRange label={t("providers.panel.generation_voice_speed")} sliderLabel={t("providers.panel.generation_voice_speed_slider")}
          value={value().speed} min={0.25} max={4} step={0.25} fallback={1} disabled={locked()}
          onChange={(speed) => patch({ speed })} />
        <PanelSelect label={t("providers.panel.generation_speech_output_format")} value={value().format}
          items={[{ value: "", title: t("providers.panel.generation_provider_default") }, ...speechFormats(t),
            ...(value().format && !speechFormats(t).some((format) => format.value === value().format)
              ? [{ value: value().format, title: value().format }] : [])]}
          disabled={locked()} onChange={(format) => patch({ format: format ?? "" })} />
        {field(({ key: "providers.panel.generation_voice_catalogue_url", args: undefined } as const), () => value().voicesEndpoint, (voicesEndpoint) => patch({ voicesEndpoint }))}
        <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_leave_blank_to_derive_the_catalogue_url_from")}</Text>
        <If when={speechEndpoint(value().type, value().endpoint)}>{(endpoint) => <View class="gap-1">
          <Text class="text-sm font-medium text-foreground">{t("providers.panel.generation_speech_endpoint")}</Text>
          <Text class="text-xs text-muted-foreground">{endpoint()}</Text>
        </View>}</If>
        <If when={hasStoredVoiceSource(value())}>
          <PanelAction class="self-start" disabled={locked() || voiceState() === "loading"}
            onPress={() => void loadVoices(value())} label={t("providers.panel.generation_load_available_voices")} />
        </If>
        <If when={voiceState() === "loading"}>
          <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_loading_voice_catalogue")}</Text>
        </If>
        <If when={voiceState() === "failed" || voiceState() === "empty"}>
          <Text class="text-xs text-muted-foreground">{t("providers.panel.generation_the_voice_catalogue_is_unavailable_enter_a_voice")}</Text>
        </If>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction tone="primary" disabled={locked() || deleting()} onPress={() => saveProvider(value())}
          label={t("providers.panel.generation_save_generation_provider")} />
        <PanelAction disabled={locked() || deleting() || !value().type.trim()} onPress={() => probe(value())}
          label={t("providers.panel.generation_test_generation_connection")} />
        <If when={value().row}>{(row) => <>
          <Text class="text-sm text-muted-foreground">{row().config.verified ? t("providers.panel.embedding_providers_verified") : t("providers.panel.generation_unverified")}</Text>
          <PanelAction disabled={locked() || deleting() || value() !== original ||
            !row().config.verified || !row().config.enabled || row().is_default_for.includes(modality())}
            onPress={() => changeProvider(row(), false)} label={t("providers.panel.generation_set_default_generation_provider")} />
          <PanelAction tone="danger" disabled={locked() || deleting()} onPress={() => deleting.set(true)}
            label={t("providers.panel.generation_remove_generation_provider")} />
        </>}</If>
      </View>
      <If when={deleting() && value().row ? value().row : null}>{(row) =>
        <PanelDialog title={t(({ key: "providers.panel.generation_remove_name", args: { name: String(row().name) } } as const))}
          cancel={{ label: t("providers.panel.generation_cancel_removal"), run: () => { if (!pending()) deleting.set(false); } }}
          confirm={{ label: t("providers.panel.generation_confirm_generation_provider_removal"), tone: "danger", disabled: locked(),
            run: () => changeProvider(row(), true) }} />}</If>
    </PanelSection>}</If>
  </View>;

  void run(loadPage);
  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="generation" t={props.t} wide={props.wide} detailOpen={() => page().kind !== "empty"} backDisabled={locked}
      backLabel={() => t("providers.panel.generation_back_to_generation_providers")}
      onBack={() => navigate(() => { page.set({ kind: "empty" }); applyDraft(null); })} list={list} detail={detail} />
    <If when={status()}>{(message) => <PanelStatus message={(() => {
      const value = message();
      return typeof value === "string" ? value : t(value);
    })()} />}</If>
  </View>;
}

function GenerationField(props: { label: string; value: string; disabled: boolean; masked: boolean; change: (value: string) => void }) {
  return <ModelSettingsField title={props.label} value={props.value} disabled={props.disabled} masked={props.masked}
    onChange={({ value }) => props.change(value)} />;
}
