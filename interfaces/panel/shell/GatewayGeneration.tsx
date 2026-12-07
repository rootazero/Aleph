import { openUrl, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { AddProviderRow, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation, modelSettingsButton, modelSettingsCheck, modelSettingsIndicator, modelSettingsInput, modelSettingsSave } from "./ModelSettingsLayout";
import type { PanelSdk } from "./sdk";

const modalities = {
  image: ["Image", "图像"], video: ["Video", "视频"], audio: ["Audio", "音频"],
  speech: ["Speech", "语音合成"], transcription: ["Transcription", "转录"],
} as const;
type Modality = keyof typeof modalities;
type Preset = { id: string; display_name: string; provider_type: string; base_url?: string; default_model: string; modalities: Modality[];
  notes?: string | null; homepage?: string | null; signup_url?: string | null };
type ProviderConfig = {
  provider_type: string; models: string[]; enabled: boolean; base_url?: string | null;
  edit_url?: string | null; voices_url?: string | null; timeout_seconds?: number | null;
  capabilities?: Modality[]; verified?: boolean;
  defaults?: { voice?: string | null; speed?: number | null; language?: string | null; [key: string]: unknown };
};
type Provider = { name: string; config: ProviderConfig; generation_type: Modality; is_default_for: Modality[]; has_api_key: boolean };
type Settings = { output_dir: string | null; auto_paste_threshold_mb: number; background_task_threshold_seconds: number };
type Draft = {
  row?: Provider; name: string; type: string; endpoint: string; editEndpoint: string; voicesEndpoint: string;
  models: string; timeout: string; voice: string; speed: string; language: string; enabled: boolean; key: string;
};
type MediaDraft = { output: string; paste: string; background: string };
type Voice = { id: string; name: string };
type Label = readonly [string, string];
type Page = { kind: "empty" } | { kind: "picker" } | { kind: "preset"; preset: Preset } |
  { kind: "custom" } | { kind: "existing"; name: string } | { kind: "media" };

function fields(row?: Provider, preset?: Preset): Draft {
  const config = row?.config;
  return {
    row, name: row?.name ?? preset?.id ?? "", type: config?.provider_type ?? preset?.provider_type ?? "",
    endpoint: config?.base_url ?? preset?.base_url ?? "", editEndpoint: config?.edit_url ?? "",
    voicesEndpoint: config?.voices_url ?? "", models: config?.models.join(", ") ?? preset?.default_model ?? "",
    timeout: String(config?.timeout_seconds ?? ""), voice: config?.defaults?.voice ?? "",
    speed: String(config?.defaults?.speed ?? ""), language: config?.defaults?.language ?? "",
    enabled: config?.enabled ?? true, key: "",
  };
}

export function GatewayGeneration(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const t = ([en, zh]: Label) => props.chinese() ? zh : en;
  const modality = signal<Modality>("image");
  const rows = signal<Provider[] | null>(null);
  const presets = signal<Preset[]>([]);
  const page = signal<Page>({ kind: "empty" });
  const catalogueQuery = signal("");
  const draft = signal<Draft | null>(null);
  const media = signal<MediaDraft | null>(null);
  const voices = signal<Voice[]>([]);
  const pending = signal(false);
  const discard = signal<(() => void) | null>(null);
  const deleting = signal(false);
  const status = signal<Label | string | null>(null);
  let original: Draft | null = null;
  let savedMedia: MediaDraft | null = null;
  const locked = () => pending() || !!discard();

  async function run(action: () => Promise<void>) {
    if (locked() || !sdk.active()) return;
    pending.set(true);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (sdk.active()) status.set(error instanceof Error ? error.message : String(error));
    } finally {
      if (sdk.active()) pending.set(false);
    }
  }

  async function directory() {
    const value = await sdk.invoke("generation_providers.list") as Provider[] | null;
    if (!Array.isArray(value)) throw new Error(t(["Could not load generation providers.", "无法加载生成服务商。"]));
    if (sdk.active()) rows.set(value);
    return value;
  }

  async function readMedia() {
    const config = await sdk.invoke("generation_config.get") as Settings | null;
    if (typeof config?.auto_paste_threshold_mb !== "number" || typeof config.background_task_threshold_seconds !== "number") {
      throw new Error(t(["Could not load generated media settings.", "无法加载生成媒体设置。"]));
    }
    return config;
  }

  function applyMedia(config: Settings) {
    savedMedia = { output: config.output_dir ?? "", paste: String(config.auto_paste_threshold_mb),
      background: String(config.background_task_threshold_seconds) };
    media.set(savedMedia);
  }

  async function refresh() {
    await Promise.all([
      directory(),
      sdk.invoke("generation_providers.list_presets").then((catalogue) => {
        if (sdk.active() && Array.isArray(catalogue)) presets.set(catalogue as Preset[]);
      }),
      readMedia().then((config) => { if (sdk.active()) applyMedia(config); }),
    ]);
  }

  function applyDraft(next: Draft | null) {
    original = next;
    draft.set(next);
    voices.set([]);
    deleting.set(false);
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
      if (row && detail?.name !== row.name) throw new Error(t(["Could not read the selected provider.", "无法读取所选服务商。"]));
      if (!sdk.active()) return;
      if (detail) modality.set(detail.generation_type);
      page.set(detail ? { kind: "existing", name: detail.name } : preset ? { kind: "preset", preset } : { kind: "custom" });
      applyDraft(fields(detail, preset));
    }));
  }

  function patch(values: Partial<Draft>) {
    if (!locked()) draft.update((current) => current && { ...current, ...values });
  }

  function positive(value: string, integer = true) {
    const number = Number(value);
    if (!Number.isFinite(number) || number <= 0 || (integer && !Number.isSafeInteger(number))) {
      throw new Error(t(integer ? ["Enter a positive whole number.", "请输入正整数。"] : ["Enter a positive number.", "请输入正数。"]));
    }
    return number;
  }

  async function write(method: string, params: Record<string, unknown>) {
    const receipt = await sdk.invoke(method, params) as { success?: boolean; credential_cleanup?: string } | null;
    if (receipt?.success !== true) throw new Error(t(["Gateway did not confirm the change. Refresh to check it.", "网关未确认更改，请刷新核对。"]));
    return receipt;
  }

  function saveProvider(current: Draft) {
    void run(async () => {
      const name = current.name.trim();
      const type = current.type.trim();
      if (!name || !type) throw new Error(t(["Enter a provider name and type.", "请输入服务商名称和类型。"]));
      const previous = current.row?.config;
      const config = {
        ...previous, provider_type: type, base_url: current.endpoint.trim() || null,
        edit_url: current.editEndpoint.trim() || null, voices_url: current.voicesEndpoint.trim() || null,
        models: current.models.split(",").map((model) => model.trim()).filter(Boolean), enabled: current.enabled,
        capabilities: previous?.capabilities ?? [modality()], timeout_seconds: current.timeout.trim() ? positive(current.timeout) : null,
        defaults: { ...previous?.defaults, voice: current.voice.trim() || null,
          speed: current.speed.trim() ? positive(current.speed, false) : null, language: current.language.trim() || null },
        ...(current.key.trim() && { api_key: current.key }),
      };
      await write(current.row ? "generation_providers.update" : "generation_providers.create",
        { name, config, generation_type: modality() });
      const confirmed = (await directory()).find((row) => row.name === name && row.generation_type === modality());
      if (!sdk.active()) return;
      if (!confirmed || confirmed.config.provider_type !== type || confirmed.config.enabled !== config.enabled ||
          confirmed.config.models.join(",") !== config.models.join(",") || (current.key.trim() && !confirmed.has_api_key)) {
        throw new Error(t(["Could not confirm the saved generation provider.", "无法确认已保存的生成服务商。"]));
      }
      page.set({ kind: "existing", name });
      applyDraft(fields(confirmed));
      status.set(["Generation provider saved.", "已保存生成服务商。"]);
    });
  }

  function changeProvider(row: Provider, remove: boolean) {
    void run(async () => {
      const receipt = await write(remove ? "generation_providers.delete" : "generation_providers.setDefault",
        remove ? { name: row.name } : { name: row.name, generation_type: modality() });
      const confirmed = (await directory()).find((record) => record.name === row.name);
      if (!sdk.active()) return;
      if (remove ? !!confirmed : !confirmed?.is_default_for.includes(modality())) {
        throw new Error(t(["Gateway read-back did not confirm the change.", "网关回读未确认更改。"]));
      }
      applyDraft(confirmed ? fields(confirmed) : null);
      if (remove) {
        page.set({ kind: "empty" });
      }
      if (remove && receipt.credential_cleanup?.startsWith("failed:")) {
        status.set([`Generation provider removed. Credential cleanup ${receipt.credential_cleanup}`,
          `已删除生成服务商。凭据清理失败（${receipt.credential_cleanup.slice("failed:".length).trim()}）。`]);
      } else {
        status.set(remove ? ["Generation provider removed.", "已删除生成服务商。"] : ["Default generation provider saved.", "已保存默认生成服务商。"]);
      }
    });
  }

  function probe(current: Draft) {
    void run(async () => {
      const result = await sdk.invoke("generation_providers.test", {
        name: current.row?.name, provider_type: current.type.trim(), api_key: current.key || null,
        base_url: current.endpoint.trim() || null,
      }) as { success?: boolean; message?: string } | null;
      if (!sdk.active()) return;
      const confirmed = current.row && result?.success ? (await directory()).find((row) => row.name === current.row?.name) : undefined;
      if (!sdk.active()) return;
      if (confirmed) draft.set({ ...current, row: confirmed });
      status.set(result?.success ? ["Generation connection test succeeded.", "生成连接测试成功。"]
        : result?.message ?? ["Generation connection test failed.", "生成连接测试失败。"]);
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
        throw new Error(t(["Could not confirm the saved media settings.", "无法确认已保存的媒体设置。"]));
      }
      applyMedia(confirmed);
      status.set(["Generated media settings saved.", "已保存生成媒体设置。"]);
    });
  }

  function openPresetLink(url: string) {
    void openUrl(url).then(
      (result) => { if (sdk.active() && !result.opened) status.set(["Could not open the provider link.", "无法打开服务商链接。"]); },
      () => { if (sdk.active()) status.set(["Could not open the provider link.", "无法打开服务商链接。"]); },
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
    return presets().filter((entry) => entry.modalities.includes(modality()) &&
      [entry.display_name, entry.id, entry.default_model].some((value) => value.toLowerCase().includes(query)));
  };
  const modalityMarks: Record<Modality, string> = { image: "▧", video: "▷", audio: "♫", speech: "◖", transcription: "≡" };
  const providerRows = (entries: Provider[]) => <Each of={entries} key={(row) => row.name}>{(row) => <ProviderDirectoryRow
    title={row().name} subtitle={[row().config.models[0] || row().config.provider_type,
      row().config.verified ? t(["Verified", "已验证"]) : null,
      !row().config.enabled && row().is_default_for.includes(modality()) ? t(["Disabled", "已禁用"]) : null].filter(Boolean).join(" · ")}
    mark={modalityMarks[modality()]}
    badge={row().is_default_for.includes(modality()) ? t(["Default", "默认"]) : !row().config.enabled ? t(["Disabled", "已禁用"]) : undefined}
    selected={selectedProvider() === row().name} disabled={locked()} onPress={() => openProvider(row())} />}</Each>;
  const list = () => <View class="gap-4">
    <View class="flex-row flex-wrap gap-1 border-b border-border pb-3">
      <Each of={Object.keys(modalities) as Modality[]} key={(key) => key}>{(key) =>
        <Button disabled={locked()} accessibilityLabel={t(modalities[key()])} accessibilityState={{ selected: key() === modality() }}
          class={`rounded-(--radius) border px-2 py-1 ${key() === modality() ? "border-primary bg-sidebar-accent" : "border-border bg-card"}`}
          onPress={() => navigate(() => selectModality(key()))}>
          <View class="flex-row items-center gap-1"><Text>{modalityMarks[key()]}</Text><Text class="text-sm">{t(modalities[key()])}</Text></View>
        </Button>}
      </Each>
    </View>
    <View class="gap-2">
      <AddProviderRow label={page().kind === "picker" ? t(["Hide generation provider catalogue", "隐藏生成服务商目录"])
        : t(["Browse generation provider presets", "浏览生成服务商预设"])} disabled={locked() || !rows()}
        onPress={() => navigate(() => { page.set(page().kind === "picker" ? { kind: "empty" } : { kind: "picker" }); applyDraft(null); })} />
    </View>
    <View class="gap-2">
      <ProviderSectionTitle>{t(["Configured providers", "已配置服务商"])}</ProviderSectionTitle>
      <If when={rows() && !visibleRows().length}><Text class="text-sm text-muted-foreground">{t(["No providers for this modality.", "此模态暂无服务商。"])}</Text></If>
      <If when={visibleRows().some(isPreset)}>
        <ProviderSectionTitle>{t(["Configured presets", "已配置预设"])}</ProviderSectionTitle>
        {() => providerRows(visibleRows().filter(isPreset))}
      </If>
      <If when={visibleRows().some((row) => !isPreset(row))}>
        <ProviderSectionTitle>{t(["Custom providers", "自定义服务商"])}</ProviderSectionTitle>
        {() => providerRows(visibleRows().filter((row) => !isPreset(row)))}
      </If>
    </View>
    <AddProviderRow label={t(["Add custom generation provider", "添加自定义生成服务商"])} disabled={locked() || !rows()} onPress={() => openProvider()} />
    <View class="border-t border-border pt-4">
      <Button class={`${modelSettingsButton} justify-start`} disabled={locked() || !media()} onPress={() => navigate(() => { page.set({ kind: "media" }); applyDraft(null); })}>
        <Text class="text-lg font-semibold">{t(["Generated media settings", "生成媒体设置"])}</Text>
      </Button>
      <Button class={`${modelSettingsButton} self-start`} disabled={locked()} onPress={() => navigate(() => void run(refresh))}>
        <Text>{t(["Refresh generation settings", "刷新生成设置"])}</Text>
      </Button>
    </View>
  </View>;

  const detail = () => <View class="gap-3">
    <If when={discard()}><View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text>{t(["Discard unsaved changes?", "丢弃未保存的更改？"])}</Text>
      <View class="flex-row gap-2">
        <Button class={modelSettingsButton} onPress={() => discard.set(null)}><Text>{t(["Keep editing", "继续编辑"])}</Text></Button>
        <Button class={modelSettingsButton} onPress={discardChanges}><Text>{t(["Discard changes", "丢弃更改"])}</Text></Button>
      </View>
    </View></If>
    <If when={page().kind === "picker"}><View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
      <ProviderSectionTitle>{t(["Generation provider presets", "生成服务商预设"])}</ProviderSectionTitle>
      <Input class={modelSettingsInput} accessibilityLabel={t(["Search generation presets", "搜索生成服务商预设"])}
        placeholder={t(["Search name or model…", "搜索名称或模型…"])} value={catalogueQuery()}
        onChange={({ value }) => catalogueQuery.set(value)} />
      <If when={catalogue().length === 0}>
        <Text class="text-sm text-muted-foreground">{t(["No matching presets for this modality.", "此模态没有匹配的预设。"])}</Text>
      </If>
      <Each of={catalogue()} key={(entry) => entry.id}>{(entry) => <ProviderDirectoryRow title={entry().display_name} subtitle={entry().default_model}
        badge={configuredPreset(entry().id) ? t(["Configured", "已配置"]) : undefined}
        mark={modalityMarks[modality()]} disabled={locked() || !rows()}
        onPress={() => {
          const provider = configuredPreset(entry().id);
          if (provider) openProvider(provider);
          else openProvider(undefined, entry());
        }} />}</Each>
    </View></If>
    <If when={page().kind === "media" ? media() : null}>{(value) => <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
      <Text class="text-lg font-semibold text-foreground">{t(["Generated media", "生成媒体"])}</Text>
      {field(["Generation output directory", "生成文件输出目录"], () => value().output, (output) => media.set({ ...value(), output }))}
      {field(["Generation attachment threshold", "附件自动粘贴阈值（MB）"], () => value().paste, (paste) => media.set({ ...value(), paste }))}
      {field(["Generation background threshold", "转后台任务阈值（秒）"], () => value().background, (background) => media.set({ ...value(), background }))}
      <Button class={modelSettingsSave} disabled={locked()} onPress={() => saveMedia(value())}><Text class="text-primary-foreground">{t(["Save generated media settings", "保存生成媒体设置"])}</Text></Button>
    </View>}</If>
    <If when={page().kind === "empty"}><ProviderDetailEmpty title={t(["Select a provider to view details", "选择提供商以查看详情"])} /></If>
    <If when={page().kind === "existing" || page().kind === "preset" || page().kind === "custom" ? draft() : null}>{(value) => <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
      <Text class="text-lg font-semibold text-foreground">{value().row?.name ?? t(["New generation provider", "新增生成服务商"])}</Text>
      <If when={selectedPreset()}>{(preset) => <View class="gap-2">
        <Text class="text-sm text-muted-foreground">{preset().display_name}</Text>
        <If when={preset().notes}><Text class="text-sm text-muted-foreground">{preset().notes}</Text></If>
        <If when={preset().homepage}><Button class={`${modelSettingsButton} self-start`} onPress={() => openPresetLink(preset().homepage!)}>
          <Text>{t(["Open provider homepage", "打开服务商主页"])}</Text></Button></If>
        <If when={preset().signup_url}><Button class={`${modelSettingsButton} self-start`} onPress={() => openPresetLink(preset().signup_url!)}>
          <Text>{t(["Open signup page", "打开注册页面"])}</Text></Button></If>
      </View>}</If>
      {field(["Generation provider name", "生成服务商名称"], () => value().name, (name) => patch({ name }), () => !!value().row)}
      {field(["Generation provider type", "生成服务商类型"], () => value().type, (type) => patch({ type }))}
      {field(["Generation API base URL", "生成 API 基础地址"], () => value().endpoint, (endpoint) => patch({ endpoint }))}
      <If when={modality() === "image"}>
        {field(["Image edit URL", "图像编辑地址"], () => value().editEndpoint, (editEndpoint) => patch({ editEndpoint }))}
      </If>
      {field(["Generation models", "生成模型"], () => value().models, (models) => patch({ models }))}
      {field(["Generation timeout", "生成超时（秒）"], () => value().timeout, (timeout) => patch({ timeout }))}
      {field(["Generation API key", "生成 API 密钥"], () => value().key, (key) => patch({ key }), () => false, true)}
      <If when={value().row?.has_api_key}><Text class="text-sm text-muted-foreground">{t(["An API key is stored. Leave blank to keep it.", "已有保存的 API 密钥。留空可保留原密钥。"])}</Text></If>
      <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} disabled={locked()} checked={value().enabled} onChange={({ checked }) => patch({ enabled: checked })}>
        <Text>{t(["Enable generation provider", "启用生成服务商"])}</Text>
      </Checkbox>
      <If when={modality() === "speech" || modality() === "transcription"}>
        {field(["Generation language", "生成语言"], () => value().language, (language) => patch({ language }))}
      </If>
      <If when={modality() === "speech"}>
        {field(["Default voice", "默认音色"], () => value().voice, (voice) => patch({ voice }))}
        {field(["Voice speed", "语速"], () => value().speed, (speed) => patch({ speed }))}
        {field(["Voice catalogue URL", "音色目录地址"], () => value().voicesEndpoint, (voicesEndpoint) => patch({ voicesEndpoint }))}
        <If when={value().row}><Button class={modelSettingsButton} disabled={locked()} onPress={() => void run(async () => {
          const items = await sdk.invoke("generation_providers.voices", { provider_id: value().name });
          if (sdk.active() && Array.isArray(items)) voices.set(items as Voice[]);
        })}><Text>{t(["Load available voices", "加载可用音色"])}</Text></Button></If>
        <Each of={voices()} key={(voice) => voice.id}>{(voice) => <Button class={modelSettingsButton} disabled={locked()} onPress={() => patch({ voice: voice().id })}>
          <Text>{voice().name}</Text>
        </Button>}</Each>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button class={modelSettingsSave} disabled={locked() || deleting()} onPress={() => saveProvider(value())}><Text class="text-primary-foreground">{t(["Save generation provider", "保存生成服务商"])}</Text></Button>
        <Button class={modelSettingsButton} disabled={locked() || deleting() || !value().type.trim()} onPress={() => probe(value())}>
          <Text>{t(["Test generation connection", "测试生成连接"])}</Text>
        </Button>
        <If when={value().row}>{(row) => <>
          <Text>{row().config.verified ? t(["Verified", "已验证"]) : t(["Unverified", "未验证"])}</Text>
          <Button class={modelSettingsButton} disabled={locked() || deleting() || !row().config.verified || !row().config.enabled || row().is_default_for.includes(modality())}
            onPress={() => changeProvider(row(), false)}><Text>{t(["Set default generation provider", "设为默认生成服务商"])}</Text></Button>
          <Button class={modelSettingsButton} disabled={locked() || deleting()} onPress={() => deleting.set(true)}><Text>{t(["Remove generation provider", "删除生成服务商"])}</Text></Button>
        </>}</If>
      </View>
      <If when={deleting() && value().row ? value().row : null}>{(row) => <View class="gap-2">
        <Text>{t([`Remove ${row().name}?`, `删除 ${row().name}？`])}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={modelSettingsButton} disabled={locked()} onPress={() => changeProvider(row(), true)}><Text>{t(["Confirm generation provider removal", "确认删除生成服务商"])}</Text></Button>
          <Button class={modelSettingsButton} disabled={pending()} onPress={() => deleting.set(false)}><Text>{t(["Cancel removal", "取消删除"])}</Text></Button>
        </View>
      </View>}</If>
    </View>}</If>
  </View>;

  void run(refresh);
  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="generation" chinese={props.chinese} wide={props.wide} detailOpen={() => page().kind !== "empty"} backDisabled={locked}
      backLabel={() => t(["Back to generation providers", "返回生成服务商"])}
      onBack={() => navigate(() => { page.set({ kind: "empty" }); applyDraft(null); })} list={list} detail={detail} />
    <If when={status()}>{(message) => <Text accessibilityLiveRegion="polite">{(() => {
      const value = message();
      return typeof value === "string" ? value : t(value);
    })()}</Text>}</If>
  </View>;
}

function GenerationField(props: { label: string; value: string; disabled: boolean; masked: boolean; change: (value: string) => void }) {
  return <View class="gap-1">
    <Text class="text-sm font-medium text-foreground">{props.label}</Text>
    <Input class={modelSettingsInput} accessibilityLabel={props.label} value={props.value} disabled={props.disabled} masked={props.masked}
      onChange={({ value }) => props.change(value)} />
  </View>;
}
