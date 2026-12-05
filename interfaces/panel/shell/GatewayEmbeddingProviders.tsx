import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input, Progress } from "nsh/base";
import { AddProviderRow, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation, modelSettingsButton, modelSettingsCheck, modelSettingsIndicator, modelSettingsInput, modelSettingsSave } from "./ModelSettingsLayout";
import type { ReembedJob } from "./reembedJob";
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
type Draft = { id: string; name: string; preset: string; apiBase: string; models: string; dimensions: string; apiKey: string; enabled: boolean };
const emptyDraft = (): Draft => ({ id: "", name: "", preset: "custom", apiBase: "", models: "", dimensions: "", apiKey: "", enabled: true });

type Label = (english: string, chinese: string) => string;
type Notice = (label: Label) => string;

export function GatewayEmbeddingProviders(props: ModelSettingsPresentation & { sdk: PanelSdk; reembed: ReembedJob }) {
  const sdk = props.sdk;
  const rows = signal<EmbeddingProvider[] | null>(null);
  const presets = signal<Preset[] | null>(null);
  const presetFailed = signal(false);
  const selectedId = signal<string | null>(null);
  const detailOpen = signal(false);
  const selected = () => rows()?.find((row) => row.id === selectedId()) ?? null;
  const draft = signal<Draft | null>(null);
  let initialDraft: Draft | null = null;
  const discard = signal<(() => void) | null>(null);
  const confirmDelete = signal(false);
  const busy = signal(false);
  const status = signal<Notice | null>(null);
  const label: Label = (english, chinese) => props.chinese() ? chinese : english;
  const setStatus = (english: string, chinese: string) => status.set((t) => t(english, chinese));
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readRows() {
    const providers = await sdk.invoke("embedding_providers.list") as EmbeddingProvider[] | null;
    if (!Array.isArray(providers)) throw new Error("Embedding provider directory unavailable");
    return providers;
  }

  async function request(action: () => Promise<void>, failure: Notice) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (!active()) return;
      if (error instanceof RpcError && error.code === -32000) {
        setStatus("Embedding provider settings require administrator permission.", "嵌入服务商设置需要管理员权限。");
      } else {
        status.set(failure);
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function loadPresets() {
    presetFailed.set(false);
    try {
      const value = await sdk.invoke("embedding_providers.presets") as Preset[] | null;
      if (!Array.isArray(value)) throw new Error("Embedding presets unavailable");
      if (active()) presets.set(value);
    } catch {
      if (active()) presetFailed.set(true);
    }
  }

  function refresh() {
    void loadPresets();
    return request(async () => {
      const providers = await readRows();
      if (!active()) return;
      const firstLoad = rows() === null;
      rows.set(providers);
      if (!selected()) selectedId.set(firstLoad ? providers.find((row) => row.is_active)?.id ?? null : null);
    }, (t) => t("Could not load embedding providers.", "无法加载嵌入服务商。"));
  }

  function navigate(action: () => void) {
    if (busy() || discard()) return;
    if (draft() && draft() !== initialDraft) {
      discard.set(action);
      return;
    }
    finishNavigation(action);
  }

  function finishNavigation(action: () => void) {
    draft.set(null);
    initialDraft = null;
    discard.set(null);
    confirmDelete.set(false);
    status.set(null);
    action();
  }

  function edit(row?: EmbeddingProvider, preset?: Preset) {
    navigate(() => {
      selectedId.set(row?.id ?? null);
      detailOpen.set(true);
      initialDraft = row ? {
        id: row.id, name: row.name, preset: row.preset, apiBase: row.api_base,
        models: row.models.join(", "), dimensions: String(row.dimensions), apiKey: "", enabled: row.enabled,
      } : preset ? {
        ...emptyDraft(), id: preset.id, name: preset.name, preset: preset.preset,
        apiBase: preset.api_base, models: preset.model, dimensions: String(preset.dimensions),
      } : emptyDraft();
      draft.set(initialDraft);
    });
  }

  function draftConfig(value: Draft) {
    const existing = selected();
    return {
      id: value.id.trim(), name: value.name.trim(), preset: value.preset,
      api_base: value.apiBase.trim(), models: value.models.split(",").map((model) => model.trim()).filter(Boolean),
      dimensions: Number(value.dimensions), enabled: value.enabled,
      ...(existing && { batch_size: existing.batch_size, timeout_ms: existing.timeout_ms, max_input_chars: existing.max_input_chars }),
      ...(value.apiKey.trim() ? { api_key: value.apiKey } : {}),
    };
  }

  function readDraft() {
    const value = draft();
    if (!value) return null;
    const config = draftConfig(value);
    if (!config.id || !config.name || !config.api_base || !config.models.length ||
        !Number.isInteger(config.dimensions) || config.dimensions < 1 || config.dimensions > 0xffffffff) {
      setStatus("Enter an id, name, API base URL, at least one model and a positive whole number of dimensions.",
        "请输入标识、名称、API 基础地址、至少一个模型和正整数维度。");
      return null;
    }
    if (!selected() && rows()?.some((row) => row.id === config.id)) {
      setStatus("An embedding provider with this id already exists.", "已有使用此标识的嵌入服务商。");
      return null;
    }
    return config;
  }

  function save() {
    if (discard()) return;
    const config = readDraft();
    if (!config) return;
    const id = selectedId();
    return request(async () => {
      const result = await sdk.invoke(id ? "embedding_providers.update" : "embedding_providers.add",
        id ? { id, config } : { config }) as { success?: boolean } | null;
      if (result?.success !== true) throw new Error("Embedding provider write was not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      rows.set(confirmed);
      const row = confirmed.find((item) => item.id === config.id);
      if (!row || row.name !== config.name || row.api_base !== config.api_base || row.preset !== config.preset ||
          row.enabled !== config.enabled || row.dimensions !== config.dimensions ||
          row.models?.length !== config.models.length || row.models.some((model, index) => model !== config.models[index]) ||
          (config.api_key && !row.has_api_key)) throw new Error("Embedding provider read-back did not match");
      selectedId.set(row.id);
      draft.set(null);
      initialDraft = null;
      setStatus("Embedding provider saved.", "已保存嵌入服务商。");
    }, (t) => t("Could not save and confirm the embedding provider. Reload to check the saved settings.",
      "无法确认嵌入服务商是否保存成功。请重新加载以核对设置。"));
  }

  function remove(row: EmbeddingProvider) {
    if (row.is_active || !confirmDelete()) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.remove", { id: row.id }) as { success?: boolean; credential_cleanup?: string } | null;
      if (result?.success !== true) throw new Error("Removal not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      rows.set(confirmed);
      if (confirmed.some((item) => item.id === row.id)) throw new Error("Provider is still present");
      finishNavigation(() => {
        selectedId.set(null);
        detailOpen.set(false);
      });
      if (result.credential_cleanup) {
        const detail = result.credential_cleanup;
        setStatus(`Provider deleted; credential cleanup failed: ${detail}`, `已删除服务商，凭据清理失败：${detail}`);
      } else setStatus("Embedding provider deleted.", "已删除嵌入服务商。");
    }, (t) => t("Could not confirm deletion of the embedding provider.", "无法确认嵌入服务商是否已删除。"));
  }

  function activate(row: EmbeddingProvider) {
    if (row.is_active || !row.enabled || !row.verified) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.setActive", { id: row.id }) as { success?: boolean } | null;
      if (result?.success !== true) throw new Error("Activation not confirmed");
      const confirmed = await readRows();
      if (!active()) return;
      rows.set(confirmed);
      if (!confirmed.some((item) => item.id === row.id && item.is_active)) throw new Error("Active provider read-back did not match");
      setStatus("Active embedding provider saved.", "已保存当前嵌入服务商。");
    }, (t) => t("Could not confirm the active provider. Reload to check the current selection.", "无法确认当前服务商。请重新加载以核对。"));
  }

  function testProvider(row?: EmbeddingProvider) {
    if (discard()) return;
    const config = row ? null : readDraft();
    if (!row && !config) return;
    return request(async () => {
      const result = await sdk.invoke("embedding_providers.test", row ? { id: row.id } : { config }) as { success?: boolean; message?: string };
      if (!active()) return;
      const message = result?.message ?? "";
      if (!result?.success) {
        status.set((t) => `${t("Connection test failed.", "连接测试失败。")} ${message}`.trim());
        return;
      }
      if (row || selected()) {
        const confirmed = await readRows();
        if (!active()) return;
        rows.set(confirmed);
        if (row && !confirmed.some((item) => item.id === row.id && item.verified)) {
          setStatus("The Gateway has not confirmed verification.", "网关尚未确认验证状态。");
          return;
        }
      }
      status.set((t) => `${row ? t("Connection test succeeded.", "连接测试成功。")
        : t("Draft connection test succeeded.", "草稿连接测试成功。")} ${message}`.trim());
    }, (t) => t("Embedding provider connection test could not be completed.", "无法完成嵌入服务商连接测试。"));
  }

  function patch(key: keyof Draft, value: string | boolean) {
    draft.update((current) => current && ({ ...current, [key]: value }));
  }

  void refresh();

  const reembedCard = () => <ReembedCard reembed={props.reembed} sdk={sdk} label={label} />;
  const providerList = () => <View class="gap-3">
    <View class="gap-2">
      <ProviderSectionTitle>{label("Configured providers", "已配置服务商")}</ProviderSectionTitle>
      <If when={!rows() && busy()}><Text class="text-muted-foreground">{label("Loading embedding providers…", "正在加载嵌入服务商…")}</Text></If>
      <If when={rows()?.length === 0}><Text class="text-muted-foreground">{label("No configured embedding providers.", "尚未配置嵌入服务商。")}</Text></If>
      <Each of={rows() ?? []} key={(item) => item.id}>{(item) =>
        <ProviderDirectoryRow title={item().name} subtitle={`${item().models[0] ?? ""} · ${item().dimensions} ${label("dimensions", "维")}`}
          badge={item().is_active ? label("Active", "当前启用") : undefined} selected={item().id === selectedId()} disabled={busy()}
          onPress={() => navigate(() => {
            selectedId.set(item().id);
            detailOpen.set(true);
          })} />}
      </Each>
    </View>
    <View class="gap-2">
      <ProviderSectionTitle>{label("Provider presets", "服务商预设")}</ProviderSectionTitle>
      <If when={presetFailed()}><Text class="text-muted-foreground">{label("Could not load provider presets.", "无法加载服务商预设。")}</Text></If>
      <Each of={(presets() ?? []).filter((preset) => !rows()?.some((item) => item.id === preset.id))} key={(preset) => preset.preset}>
        {(preset) => <ProviderDirectoryRow title={preset().name} subtitle={`${preset().model} · ${preset().dimensions} ${label("dimensions", "维")}`}
          disabled={busy() || !rows()} onPress={() => edit(undefined, preset())} />}
      </Each>
    </View>
    <AddProviderRow label={label("Add custom embedding provider", "添加自定义嵌入服务商")} disabled={busy() || !rows()} onPress={() => edit()} />
    <Button class={`${modelSettingsButton} self-start`} disabled={busy() || !!draft()} onPress={() => void refresh()}>
      <Text>{label("Refresh embedding providers", "刷新嵌入服务商")}</Text>
    </Button>
    <If when={!props.wide() && !detailOpen()}>{reembedCard}</If>
  </View>;

  const detail = () => <View class="gap-3">
    <If when={discard()}>{(action) => <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text>{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button class={modelSettingsButton} onPress={() => discard.set(null)}><Text>{label("Keep editing", "继续编辑")}</Text></Button>
        <Button class={modelSettingsButton} disabled={busy()} onPress={() => finishNavigation(action())}><Text>{label("Discard changes", "丢弃更改")}</Text></Button>
      </View>
    </View>}</If>
    <If when={!selected() && !draft()}><ProviderDetailEmpty title={label("Select a provider to view details", "选择提供商以查看详情")}
      description={label("or add a new embedding provider", "或添加新嵌入提供商")} /></If>
    <If when={selected() && !draft() ? selected() : null}>{(row) => <View class="gap-3">
      <View class="gap-1 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{row().name}</Text>
        <Text class="text-sm text-muted-foreground">{row().api_base}</Text>
      </View>
      <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
        <ProviderSectionTitle>{label("Connection and model", "连接与模型")}</ProviderSectionTitle>
        <Text>{row().models.join(", ")} · {row().dimensions} {label("dimensions", "维")}</Text>
        <Text>{row().has_api_key ? label("API key configured", "已配置 API 密钥") : label("No API key configured", "未配置 API 密钥")}</Text>
        <Text>{row().verified ? label("Verified", "已验证") : label("Verify the connection before activating.", "启用前请先验证连接。")}</Text>
        <Text>{row().enabled ? label("Enabled", "已启用") : label("Disabled", "已禁用")}</Text>
      </View>
      <View class="flex-row flex-wrap gap-2">
        <Button class={modelSettingsButton} disabled={busy()} onPress={() => edit(row())}><Text>{label("Edit embedding provider", "编辑嵌入服务商")}</Text></Button>
        <Button class={modelSettingsButton} disabled={busy()} onPress={() => void testProvider(row())}><Text>{label("Test embedding provider connection", "测试嵌入服务商连接")}</Text></Button>
        <If when={row().is_active} else={<Button class={modelSettingsButton} disabled={busy() || !row().verified || !row().enabled}
          accessibilityLabel={label(`Set ${row().name} as active embedding provider`, `将 ${row().name} 设为当前嵌入服务商`)}
          onPress={() => void activate(row())}><Text>{label("Set active", "设为当前")}</Text></Button>}>
          <Text>{label("Active in Gateway settings", "已设为网关当前服务商")}</Text>
        </If>
        <Button class={modelSettingsButton} disabled={busy() || row().is_active || confirmDelete()} onPress={() => confirmDelete.set(true)}>
          <Text>{label(`Delete ${row().name} embedding provider`, `删除嵌入服务商 ${row().name}`)}</Text>
        </Button>
      </View>
      <If when={confirmDelete()}><View class="gap-2">
        <Text>{label(`Delete ${row().name}?`, `删除 ${row().name}？`)}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={modelSettingsButton} disabled={busy()} onPress={() => void remove(row())}><Text>{label("Confirm embedding provider deletion", "确认删除嵌入服务商")}</Text></Button>
          <Button class={modelSettingsButton} disabled={busy()} onPress={() => confirmDelete.set(false)}><Text>{label("Cancel deletion", "取消删除")}</Text></Button>
        </View>
      </View></If>
    </View>}</If>
    <If when={draft()}>{(value) => <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
      <Text class="text-lg font-semibold text-foreground">{selected()
        ? label("Embedding provider configuration", "嵌入服务商配置") : label("New embedding provider", "新增嵌入服务商")}</Text>
      <EmbeddingField label={label("Embedding provider id", "嵌入服务商标识")} value={value().id} disabled={busy() || !!selected()} onChange={(next) => patch("id", next)} />
      <EmbeddingField label={label("Embedding provider name", "嵌入服务商名称")} value={value().name} disabled={busy()} onChange={(next) => patch("name", next)} />
      <EmbeddingField label={label("Embedding API base URL", "嵌入 API 基础地址")} value={value().apiBase} disabled={busy()} onChange={(next) => patch("apiBase", next)} />
      <EmbeddingField label={label("Embedding provider models", "嵌入模型")} value={value().models} disabled={busy()} onChange={(next) => patch("models", next)} />
      <Text class="text-xs text-muted-foreground">{label("Separate fallback models with commas. The first model is tried first.", "用逗号分隔备用模型，首项优先。")}</Text>
      <EmbeddingField label={label("Embedding dimensions", "嵌入维度")} value={value().dimensions} disabled={busy()} onChange={(next) => patch("dimensions", next)} />
      <EmbeddingField label={label("Embedding API key", "嵌入 API 密钥")} value={value().apiKey} masked disabled={busy()} onChange={(next) => patch("apiKey", next)} />
      <If when={selected()?.has_api_key}><Text class="text-xs text-muted-foreground">{label("An API key is stored. Leave blank to keep it.", "已有保存的 API 密钥。留空可保留原密钥。")}</Text></If>
      <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={value().enabled} disabled={busy()} onChange={({ checked }) => patch("enabled", checked)}>
        <Text>{label("Embedding provider enabled", "启用嵌入服务商")}</Text>
      </Checkbox>
      <View class="flex-row flex-wrap gap-2">
        <Button class={modelSettingsSave} disabled={busy() || !!discard()} onPress={() => void save()}><Text class="text-primary-foreground">{label("Save embedding provider", "保存嵌入服务商")}</Text></Button>
        <Button class={modelSettingsButton} disabled={busy() || !!discard()} onPress={() => void testProvider()}><Text>{label("Test embedding provider connection", "测试嵌入服务商连接")}</Text></Button>
        <Button class={modelSettingsButton} disabled={busy() || !!discard()} onPress={() => navigate(() => { if (!selected()) detailOpen.set(false); })}><Text>{label("Cancel embedding provider edit", "取消编辑嵌入服务商")}</Text></Button>
      </View>
    </View>}</If>
    {reembedCard()}
  </View>;

  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="embedding" chinese={props.chinese} wide={props.wide} detailOpen={detailOpen}
      backLabel={() => label("Back to embedding providers", "返回嵌入服务商")}
      onBack={() => navigate(() => detailOpen.set(false))} backDisabled={() => busy() || !!discard()} list={providerList} detail={detail} />
    <If when={status()}>{(message) => <Text class="border-t border-border px-6 py-2 text-sm text-muted-foreground" accessibilityLiveRegion="polite">{message()(label)}</Text>}</If>
  </View>;
}

function EmbeddingField(props: { label: string; value: string; disabled: boolean; masked?: boolean; onChange: (value: string) => void }) {
  return <View class="gap-1">
    <Text class="text-sm font-medium text-foreground">{props.label}</Text>
    <Input class={modelSettingsInput} accessibilityLabel={props.label} value={props.value} disabled={props.disabled} masked={props.masked}
      onChange={({ value }) => props.onChange(value)} />
  </View>;
}

function ReembedCard(props: { reembed: ReembedJob; sdk: PanelSdk; label: Label }) {
  const reembed = props.reembed;
  const t = props.label;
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
  const percent = () => {
    const progress = running()?.progress;
    return progress?.total && progress.completed !== undefined ? 100 * progress.completed / progress.total : 0;
  };
  return <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
    <Text class="font-semibold text-foreground">{t("Re-embedding", "重嵌入")}</Text>
    <Text class="text-sm text-muted-foreground">{t("Rebuild stored embeddings with the active provider.", "使用当前启用的服务商重建已存储的嵌入向量。")}</Text>
    <If when={reembed.pending() === "start"}><Text accessibilityLiveRegion="polite">{t("Starting re-embedding…", "正在启动重嵌入…")}</Text></If>
    <If when={running()}>{(job) => <View class="gap-2">
      <If when={job().stale} else={<Text accessibilityLiveRegion="polite">{t("Re-embedding started.", "重嵌入已启动。")}</Text>}>
        <Text accessibilityLiveRegion="polite">{t("Re-embedding live status unknown after disconnect.", "事件中断后，重嵌入实时状态未知。")}</Text>
      </If>
      <Text class="text-sm text-muted-foreground">{job().stale ? t("Last known phase", "最后已知阶段") : t("Re-embedding in progress", "正在重嵌入")}
        {` · ${job().progress?.phase === "notes" ? t("notes", "笔记") : job().progress?.phase ?? t("starting", "启动中")}`}</Text>
      <If when={job().progress}>{(progress) => <View class="gap-1">
        <Text>{progress().completed ?? 0}/{progress().total ?? 0} · {progress().failed ?? 0} {t("failed", "失败")}</Text>
        <If when={(progress().total ?? 0) > 0}><Progress value={percent()} accessibilityLabel={t("Re-embedding progress", "重嵌入进度")} /></If>
      </View>}</If>
      <If when={job().cancelling}><Text accessibilityLiveRegion="polite">{t("Cancellation requested; waiting for the job to finish.", "已请求取消，正在等待任务结束。")}</Text></If>
      <If when={job().cancelFailed}><Text accessibilityLiveRegion="polite">{t("Could not confirm the cancellation request.", "无法确认是否已请求取消。")}</Text></If>
      <Button class={`${modelSettingsButton} self-start`} disabled={!!reembed.pending() || !!job().cancelling || !!job().stale}
        onPress={() => void reembed.cancel(props.sdk)}><Text>{t("Cancel memory re-embedding", "取消记忆重嵌入")}</Text></Button>
    </View>}</If>
    <If when={finished()}>{(outcome) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{outcome().error ? t("Re-embedding failed.", "重嵌入失败。")
        : outcome().cancelled ? t("Re-embedding cancelled.", "重嵌入已取消。")
          : t(`Re-embedding completed. ${outcome().facts_updated ?? 0} memories updated.`, `重嵌入已完成。已更新 ${outcome().facts_updated ?? 0} 条记忆。`)}</Text>
      <If when={outcome().error}><Text class="text-destructive">{outcome().error}</Text></If>
      <If when={outcome().facts_total !== undefined && outcome().cancelled}>
        <Text class="text-muted-foreground">{outcome().facts_updated ?? 0}/{outcome().facts_total} {t("memories updated", "条记忆已更新")}</Text>
      </If>
      <Each of={outcome().errors ?? []}>{(error) => <Text class="text-destructive">{error()}</Text>}</Each>
    </View>}</If>
    <If when={startStatus()}>{(failure) => <View class="gap-1">
      <Text accessibilityLiveRegion="polite">{failure().kind === "start-failed"
        ? t("Could not start memory re-embedding.", "无法启动记忆重嵌入。")
        : t("The Gateway did not confirm whether re-embedding started.", "网关未确认重嵌入是否已启动。")}</Text>
      <If when={failure().detail}><Text class="text-muted-foreground">{failure().detail}</Text></If>
    </View>}</If>
    <If when={!running() && startStatus()?.kind !== "start-unknown"}>
      <Button class={`${modelSettingsButton} self-start`} disabled={!!reembed.pending()} onPress={() => void reembed.start(props.sdk)}>
        <Text>{startStatus() ? t("Retry re-embedding", "重试重嵌入") : t("Re-embed memories", "重新嵌入记忆")}</Text>
      </Button>
    </If>
  </View>;
}
