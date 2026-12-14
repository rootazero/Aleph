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
type Label = (english: string, chinese: string) => string;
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
  const label: Label = (english, chinese) => props.chinese() ? chinese : english;
  const setStatus = (english: string, chinese: string) => status.set(t => t(english, chinese));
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
        setStatus("Embedding provider settings require administrator permission.", "嵌入服务商设置需要管理员权限。");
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
    }, t => t("Could not load embedding providers.", "无法加载嵌入服务商。"), false);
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
      setStatus("Enter an id, name, API base URL, at least one model and a positive whole number of dimensions.",
        "请输入标识、名称、API 基础地址、至少一个模型和正整数维度。");
      return null;
    }
    if (!selectedId() && byId().has(config.id)) {
      setStatus("An embedding provider with this id already exists.", "已有使用此标识的嵌入服务商。");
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
      setStatus("Embedding provider saved.", "已保存嵌入服务商。");
    }, t => t("Could not save and confirm the embedding provider. Refresh to check the saved settings.",
      "无法确认嵌入服务商是否保存成功。请刷新以核对设置。"));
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
        setStatus(`Provider deleted. Credential cleanup failed: ${result.credential_cleanup}`, `已删除服务商。凭据清理失败：${result.credential_cleanup}`);
      } else setStatus("Embedding provider deleted.", "已删除嵌入服务商。");
    }, t => t("Could not confirm deletion of the embedding provider.", "无法确认嵌入服务商是否已删除。"));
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
      setStatus("Active embedding provider saved.", "已保存默认嵌入服务商。");
    }, t => t("Could not confirm the default provider. Refresh to check the saved settings.", "无法确认默认服务商。请刷新以核对设置。"));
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
        status.set(t => `${t("Connection test failed.", "连接测试失败。")} ${message}`.trim());
        return;
      }
      if (row) {
        const confirmed = await readDirectory();
        if (!active()) return;
        applyDirectory(confirmed);
        if (!byId().get(row.id)?.verified) {
          setStatus("The Gateway has not confirmed verification.", "网关尚未确认验证状态。");
          return;
        }
      }
      status.set(t => `${row ? t("Connection test succeeded.", "连接测试成功。") : t("Draft connection test succeeded.", "草稿连接测试成功。")} ${message}`.trim());
    }, t => t("Embedding provider connection test could not be completed.", "无法完成嵌入服务商连接测试。"));
  }

  function patch<K extends keyof Draft>(key: K, value: Draft[K]) {
    detailOpen.set(true);
    if (!dirty()) interrupted = recovery.trackEdit();
    draft.update(current => current && ({ ...current, [key]: value }));
  }

  const subtitle = (model: string, dimensions: number) => `${model} · ${dimensions} ${label("dimensions", "维")}`;
  const configuredRow = (row: () => EmbeddingProvider) => <ProviderDirectoryRow
    title={row().name} subtitle={subtitle(row().models[0] ?? "", row().dimensions)} color={presetColors[row().preset]}
    defaultBadge={row().is_active ? label("Active", "默认") : undefined} verifiedBadge={row().verified ? label("Verified", "已验证") : undefined}
    selected={row().id === selectedId()} disabled={busy()} onPress={() => select(row())} />;
  const displayProvider = (id: string | null | undefined) => id ? byId().get(id)?.name ?? id : label("None", "无");
  const reembedCard = () => <ReembedCard reembed={props.reembed} sdk={sdk} label={label}
    runtime={runtime} displayProvider={displayProvider} settingsBusy={busy} />;
  const providerList = () => <View class="gap-4">
    <If when={!rows() && busy()}><Text class="text-muted-foreground">{label("Loading embedding providers…", "正在加载嵌入服务商…")}</Text></If>
    <View class="gap-2">
      <ProviderSectionTitle>{label("Built-in providers", "内置服务商")}</ProviderSectionTitle>
      <If when={presetFailed()}><Text class="text-muted-foreground">{label("Could not load provider presets.", "无法加载服务商预设。")}</Text></If>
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
      <ProviderSectionTitle>{label("Custom providers", "自定义服务商")}</ProviderSectionTitle>
      <Each of={custom()} key={row => row.id}>{configuredRow}</Each>
    </View></If>
    <AddProviderRow label={label("Add custom embedding provider", "添加自定义嵌入服务商")} disabled={busy() || !rows()} onPress={() => add()} />
    <PanelAction class="self-start" disabled={busy() || !!discard()} onPress={refresh}
      label={label("Refresh embedding providers", "刷新嵌入服务商")} />
    <If when={!props.wide() && !detailOpen()}>{reembedCard}</If>
  </View>;

  const detail = () => <View class="gap-4">
    <If when={discard()}>{action => <PanelSection>
      <Text class="text-sm text-foreground">{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={label("Keep editing", "继续编辑")} onPress={() => {
          const stay = action().stay;
          discard.set(null);
          stay?.();
        }} />
        <PanelAction tone="danger" label={label("Discard changes", "丢弃更改")} onPress={() => action().proceed()} />
      </View>
    </PanelSection>}</If>
    <If when={!draft()}><ProviderDetailEmpty title={label("Select a provider to view details", "选择服务商以查看详情")}
      description={label("or add a new embedding provider", "或添加新的嵌入服务商")} /></If>
    <If when={draft()}>{value => <View class="gap-4">
      <View class="gap-2 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{selected()?.name ?? (value().preset === "custom"
          ? label("New custom embedding provider", "新增自定义嵌入服务商")
          : label(`Add ${value().name}`, `添加 ${value().name}`))}</Text>
        <If when={selected()}>{row => <View class="flex-row flex-wrap items-center gap-2">
          <Text class="text-sm text-muted-foreground">{row().id}</Text>
          <ProviderStatusBadge label={row().is_active ? label("Default", "默认") : undefined} tone="primary" />
          <ProviderStatusBadge label={row().verified ? label("Verified", "已验证") : undefined} tone="success" />
        </View>}</If>
      </View>
      <PanelSection gap="gap-3">
        <ProviderSectionTitle>{label("Connection and model", "连接与模型")}</ProviderSectionTitle>
        <If when={!selectedId()}><EmbeddingField label={label("Embedding provider id", "嵌入服务商标识")} value={value().id}
          disabled={busy() || value().preset !== "custom"} onChange={next => patch("id", next)} /></If>
        <EmbeddingField label={label("Embedding provider name", "嵌入服务商名称")} value={value().name} disabled={busy()} onChange={next => patch("name", next)} />
        <EmbeddingField label={label("Embedding API key", "嵌入 API 密钥")} value={value().apiKey} masked disabled={busy()} onChange={next => patch("apiKey", next)}
          hint={selected()?.has_api_key ? label("An API key is stored. Leave blank to keep it.", "已有保存的 API 密钥。留空可保留原密钥。")
            : label("Required by some providers. Keys are stored in the Gateway vault.", "部分服务商需要密钥。密钥保存在 Gateway Vault 中。")} />
        <EmbeddingField label={label("Embedding provider models", "嵌入模型")} value={value().models} disabled={busy()} onChange={next => patch("models", next)}
          hint={label("Separate models with commas. The first is the default.", "用逗号分隔模型，首项为默认模型。")} />
        <EmbeddingField label={label("Embedding API base URL", "嵌入 API 基础地址")} value={value().apiBase} disabled={busy()} onChange={next => patch("apiBase", next)}
          hint={label("Use the provider's OpenAI-compatible API base URL.", "请输入服务商兼容 OpenAI 的 API 基础地址。")} />
        <EmbeddingField label={label("Embedding dimensions", "嵌入维度")} value={value().dimensions} disabled={busy()} onChange={next => patch("dimensions", next)}
          hint={label("Match the embedding model's output dimensions.", "填写嵌入模型输出的向量维度。")} />
        <PanelCheck label={label("Embedding provider enabled", "启用嵌入服务商")} checked={value().enabled} disabled={busy()}
          change={checked => patch("enabled", checked)} />
      </PanelSection>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction disabled={busy() || !!discard()} onPress={() => void testProvider()}
          label={label("Test embedding provider connection", "测试嵌入服务商连接")} />
        <PanelAction tone="primary" disabled={busy() || !!discard() || (!!selectedId() && !dirty())} onPress={() => void save()}
          label={selectedId() ? label("Save embedding provider", "保存嵌入服务商") : label("Add embedding provider", "添加嵌入服务商")} />
        <If when={!selectedId()}><PanelAction disabled={busy() || !!discard()}
          onPress={() => navigate(() => detailOpen.set(false))} label={label("Cancel", "取消")} /></If>
      </View>
      <If when={selected()}>{row => <View class="gap-2">
        <If when={!row().verified && !row().is_active}><Text class="text-sm text-muted-foreground">
          {label("Test the saved connection before setting this provider as default.", "将此服务商设为默认前，请先测试已保存的连接。")}
        </Text></If>
        <View class="flex-row flex-wrap gap-2">
          <If when={!row().is_active}><PanelAction disabled={busy() || dirty() || !!discard() || !row().verified || !row().enabled}
            accessibilityLabel={label(`Set ${row().name} as active embedding provider`, `将 ${row().name} 设为默认嵌入服务商`)}
            onPress={() => void activate(row())} label={label("Set as default", "设为默认")} /></If>
          <PanelAction tone="danger" disabled={busy() || dirty() || row().is_active || confirmDelete() || !!discard()}
            onPress={() => confirmDelete.set(true)} label={label(`Delete ${row().name} embedding provider`, `删除嵌入服务商 ${row().name}`)} />
        </View>
        <If when={confirmDelete()}>
          <PanelDialog title={label(`Delete ${row().name}?`, `删除 ${row().name}？`)}
            cancel={{ label: label("Cancel deletion", "取消删除"), run: () => confirmDelete.set(false) }}
            confirm={{ label: label("Confirm embedding provider deletion", "确认删除嵌入服务商"), tone: "danger", disabled: busy(),
              run: () => remove(row()) }} />
        </If>
      </View>}</If>
    </View>}</If>
    {reembedCard()}
  </View>;

  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="embedding" chinese={props.chinese} wide={props.wide} detailOpen={detailOpen}
      backLabel={() => label("Back to embedding providers", "返回嵌入服务商")}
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
    <Text class="font-semibold text-foreground">{t("Re-embedding", "重嵌入")}</Text>
    <Text class="text-sm text-muted-foreground">{t("Rebuild stored embeddings with the running provider.", "使用正在运行的服务商重建已存储的嵌入向量。")}</Text>
    <If when={props.runtime()}>{state => <View class="gap-1">
      <Text class="text-sm text-muted-foreground">{t("Saved:", "已保存：")} {state().saved_selector === "auto" || !state().saved_selector
        ? t(`Automatic · ${props.displayProvider(state().desired_provider_id)}`, `自动 · ${props.displayProvider(state().desired_provider_id)}`)
        : props.displayProvider(state().desired_provider_id ?? state().saved_selector)}</Text>
      <Text class="text-sm text-muted-foreground">{t("Running:", "正在运行：")} {props.displayProvider(state().live_provider_id)}</Text>
      <If when={state().state === "restart_required"}><Text accessibilityLiveRegion="polite" class="text-sm text-muted-foreground">
        {t("Restart the Gateway to apply the saved embedding settings.", "重启 Gateway 后应用已保存的嵌入设置。")}
      </Text></If>
    </View>}</If>
    <If when={!props.settingsBusy() && (!props.runtime() || props.runtime()?.state === "unavailable")}>
      <Text class="text-sm text-muted-foreground">{t("Embedding runtime is unavailable.", "嵌入运行服务不可用。")}</Text>
    </If>
    <If when={reembed.pending() === "start"}><Text accessibilityLiveRegion="polite">{t("Starting re-embedding…", "正在启动重嵌入…")}</Text></If>
    <If when={running()}>{(job) => <View class="gap-2">
      <If when={job().stale} else={<Text accessibilityLiveRegion="polite">{t("Re-embedding started.", "重嵌入已启动。")}</Text>}>
        <Text accessibilityLiveRegion="polite">{t("Re-embedding live status unknown after disconnect.", "事件中断后，重嵌入实时状态未知。")}</Text>
      </If>
      <Text class="text-sm text-muted-foreground">{job().stale ? t("Last known phase", "最后已知阶段") : t("Re-embedding in progress", "正在重嵌入")}
        {` · ${job().progress?.phase === "notes" ? t("notes", "笔记") : job().progress?.phase ?? t("starting", "启动中")}`}</Text>
      <If when={job().progress}>{(progress) => <View class="gap-1">
        <Text class="text-sm tabular-nums text-foreground">{progress().completed ?? 0}/{progress().total ?? 0} · {progress().failed ?? 0} {t("failed", "失败")}</Text>
        <If when={(progress().total ?? 0) > 0}><Progress value={percent()} accessibilityLabel={t("Re-embedding progress", "重嵌入进度")} /></If>
      </View>}</If>
      <If when={job().cancelling}><Text accessibilityLiveRegion="polite">{t("Cancellation requested; waiting for the job to finish.", "已请求取消，正在等待任务结束。")}</Text></If>
      <If when={job().cancelFailed}><Text accessibilityLiveRegion="polite">{t("Could not confirm the cancellation request.", "无法确认是否已请求取消。")}</Text></If>
      <If when={!job().stale && !reembed.canCancel() && !reembed.checking()}>
        <Text class="text-sm text-muted-foreground">{t("Task-specific cancellation is unavailable on this connection.", "当前连接无法按任务取消。")}</Text>
      </If>
    </View>}</If>
    <If when={finished()}>{(outcome) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{outcome().error ? t("Re-embedding failed.", "重嵌入失败。")
        : outcome().cancelled ? t("Re-embedding cancelled.", "重嵌入已取消。")
          : outcome().errors?.length ? t("Re-embedding completed with errors.", "重嵌入已完成，部分记忆处理失败。")
            : t(`Re-embedding completed. ${outcome().facts_updated ?? 0} memories updated.`, `重嵌入已完成。已更新 ${outcome().facts_updated ?? 0} 条记忆。`)}</Text>
      <If when={outcome().error}>{error => <PanelStatus error message={error()} />}</If>
      <If when={outcome().facts_total !== undefined}>
        <Text class="text-sm text-muted-foreground">
          {outcome().facts_total} {t("scanned", "条已扫描")}
          {outcome().facts_skipped === undefined ? "" : ` · ${outcome().facts_skipped} ${t("skipped", "条已跳过")}`}
        </Text>
      </If>
      <Each of={outcome().errors ?? []}>{(error) => <PanelStatus error message={error()} />}</Each>
    </View>}</If>
    <If when={startStatus()}>{(failure) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{failure().kind === "start-failed"
        ? t("Could not start memory re-embedding.", "无法启动记忆重嵌入。")
        : t("The Gateway did not confirm whether re-embedding started.", "网关未确认重嵌入是否已启动。")}</Text>
      <If when={failure().detail}><Text class="text-sm text-muted-foreground">{failure().detail}</Text></If>
    </View>}</If>
    <Text class={unconfirmed() ? "text-sm text-muted-foreground" : "hidden"} accessibilityLiveRegion="polite">
      {unconfirmed() ? t("The Gateway has no record of the tracked migration.", "网关没有保留所跟踪任务的记录。") : ""}
    </Text>
    <Text class={reembed.checking() || reembed.statusUnavailable() ? "text-sm text-muted-foreground" : "hidden"} accessibilityLiveRegion="polite">
      {reembed.checking() ? t("Checking re-embedding status…", "正在查询重嵌入状态…")
        : reembed.statusUnavailable() ? t("Could not read re-embedding status from this Gateway.", "无法从当前网关读取重嵌入状态。") : ""}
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
          label={actionBlocked() ? "" : running() ? t("Cancel memory re-embedding", "取消记忆重嵌入")
            : startStatus() ? t("Retry re-embedding", "重试重嵌入") : t("Re-embed memories", "重新嵌入记忆")} />
      </View>
      <PanelAction disabled={busy()} onPress={() => void reembed.reconcile(props.sdk, "current")}
        label={t("Check current migration", "查询当前迁移")} />
    </View>
  </PanelSection>;
}
