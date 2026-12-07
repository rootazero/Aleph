import { cleanup, signal, Text, View } from "nsh";
import { Button, Input, Progress, Switch } from "nsh/base";
import { AddProviderRow, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation, modelSettingsButton, modelSettingsCheck, modelSettingsInput, modelSettingsSave } from "./ModelSettingsLayout";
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
  const dirty = () => {
    const value = draft();
    return !!value && !!initialDraft && Object.entries(value).some(([key, entry]) => entry !== initialDraft?.[key as keyof Draft]);
  };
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
      if (firstLoad || !selected()) setSelected(firstLoad ? providers.find((row) => row.is_active) : undefined);
      else if (selected() && !dirty()) setSelected(selected() ?? undefined);
    }, (t) => t("Could not load embedding providers.", "无法加载嵌入服务商。"));
  }

  function navigate(action: () => void) {
    if (busy() || discard()) return;
    if (dirty()) {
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

  function setSelected(row?: EmbeddingProvider, preset?: Preset) {
    selectedId.set(row?.id ?? null);
    initialDraft = row ? {
      id: row.id, name: row.name, preset: row.preset ?? "custom", apiBase: row.api_base ?? "",
      models: row.models.join(", "), dimensions: String(row.dimensions), apiKey: "", enabled: row.enabled,
    } : preset ? {
      ...emptyDraft(), id: preset.id, name: preset.name, preset: preset.preset,
      apiBase: preset.api_base, models: preset.model, dimensions: String(preset.dimensions),
    } : null;
    draft.set(initialDraft);
  }

  function edit(row?: EmbeddingProvider, preset?: Preset) {
    navigate(() => {
      setSelected(row, preset);
      if (!row && !preset) {
        initialDraft = emptyDraft();
        draft.set(initialDraft);
      }
      detailOpen.set(true);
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
      setSelected(row);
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

  function back() {
    navigate(() => {
      setSelected(selected() ?? undefined);
      detailOpen.set(false);
    });
  }

  function patch(key: keyof Draft, value: string | boolean) {
    draft.update((current) => current && ({ ...current, [key]: value }));
  }

  void refresh();

  const reembedCard = () => <ReembedCard reembed={props.reembed} sdk={sdk} label={label} />;
  const badges = (row: EmbeddingProvider) => [
    ...(row.is_active ? [label("Active", "当前启用")] : []),
    row.verified ? label("Verified", "已验证") : label("Not verified", "未验证"),
    row.enabled ? label("Enabled", "已启用") : label("Disabled", "已禁用"),
  ];
  const providerRow = (item: () => EmbeddingProvider) => <ProviderDirectoryRow title={item().name}
    subtitle={`${item().models[0] ?? ""} · ${item().dimensions} ${label("dimensions", "维")}`}
    badges={badges(item())} selected={item().id === selectedId()} disabled={busy()} onPress={() => edit(item())} />;
  const providerList = () => <View class="gap-4">
    <If when={!rows() && busy()}><Text class="text-muted-foreground">{label("Loading embedding providers…", "正在加载嵌入服务商…")}</Text></If>
    <If when={rows()?.length === 0}><Text class="text-muted-foreground">{label("No configured embedding providers.", "尚未配置嵌入服务商。")}</Text></If>
    <If when={presetFailed()}><Text class="text-muted-foreground">{label("Could not load provider presets.", "无法加载服务商预设。")}</Text></If>
    <Each of={presets() ?? []} key={(preset) => preset.preset}>{(preset) => <View class="gap-2" accessibilityLabel={preset().name}>
      <ProviderSectionTitle>{preset().name}</ProviderSectionTitle>
      <Each of={(rows() ?? []).filter((row) => row.preset === preset().preset)} key={(row) => row.id}>{providerRow}</Each>
      <AddProviderRow label={label(`Add ${preset().name} embedding provider`, `添加 ${preset().name} 嵌入服务商`)}
        disabled={busy() || !rows()} onPress={() => edit(undefined, preset())} />
    </View>}</Each>
    <View class="gap-2" accessibilityLabel={label("Custom and other providers", "自定义及其他服务商")}>
      <ProviderSectionTitle>{label("Custom and other providers", "自定义及其他服务商")}</ProviderSectionTitle>
      <Each of={(rows() ?? []).filter((row) => !presets()?.some((preset) => preset.preset === row.preset))}
        key={(row) => row.id}>{providerRow}</Each>
      <AddProviderRow label={label("Add custom embedding provider", "添加自定义嵌入服务商")} disabled={busy() || !rows()} onPress={() => edit()} />
    </View>
    <Button class={`${modelSettingsButton} self-start`} disabled={busy() || dirty()} onPress={() => void refresh()}>
      <Text>{label("Refresh embedding providers", "刷新嵌入服务商")}</Text>
    </Button>
    <If when={!props.wide()}>{reembedCard}</If>
  </View>;

  const detail = () => <View class="gap-3">
    <If when={discard()}>{(action) => <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text>{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button class={modelSettingsButton} onPress={() => discard.set(null)}><Text>{label("Keep editing", "继续编辑")}</Text></Button>
        <Button class={modelSettingsButton} disabled={busy()} onPress={() => finishNavigation(action())}><Text>{label("Discard changes", "丢弃更改")}</Text></Button>
      </View>
    </View>}</If>
    <If when={!draft()}><ProviderDetailEmpty title={label("Select a provider to view details", "选择提供商以查看详情")}
      description={label("or add a new embedding provider", "或添加新嵌入提供商")} /></If>
    <If when={draft()}>{(value) => <View class="gap-4">
      <View class="gap-2 border-b border-border pb-4">
        <Text class="text-xl font-semibold text-foreground">{selected()?.name ?? (value().preset === "custom"
          ? label("New custom embedding provider", "新增自定义嵌入服务商")
          : label(`New ${presets()?.find((preset) => preset.preset === value().preset)?.name ?? value().name} embedding provider`,
            `新增 ${presets()?.find((preset) => preset.preset === value().preset)?.name ?? value().name} 嵌入服务商`))}</Text>
        <If when={selected()}>{(row) => <Text class="text-sm text-muted-foreground">{badges(row()).join(" · ")}</Text>}</If>
      </View>
      <View class="gap-3 rounded-(--radius) border border-border bg-card p-4">
        <ProviderSectionTitle>{label("Configuration", "配置")}</ProviderSectionTitle>
        <EmbeddingField label={label("Embedding provider id", "嵌入服务商标识")} value={value().id}
          hint={selected() ? undefined : label("Use a unique ID for this configuration, for example my-openai.", "请使用此配置独有的标识，例如 my-openai。")}
          disabled={busy() || !!selected()} onChange={(next) => patch("id", next)} />
        <EmbeddingField label={label("Embedding provider name", "嵌入服务商名称")} value={value().name} disabled={busy()} onChange={(next) => patch("name", next)} />
        <EmbeddingField label={label("Embedding API key", "嵌入 API 密钥")} value={value().apiKey} masked disabled={busy()}
          hint={selected()?.has_api_key ? label("An API key is stored. Leave blank to keep it.", "已有保存的 API 密钥。留空可保留原密钥。") : undefined}
          onChange={(next) => patch("apiKey", next)} />
        <EmbeddingField label={label("Embedding provider models", "嵌入模型")} value={value().models} disabled={busy()}
          hint={label("Separate fallback models with commas. The first model is tried first.", "用逗号分隔备用模型，首项优先。")}
          onChange={(next) => patch("models", next)} />
        <EmbeddingField label={label("Embedding API base URL", "嵌入 API 基础地址")} value={value().apiBase} disabled={busy()} onChange={(next) => patch("apiBase", next)} />
        <EmbeddingField label={label("Embedding dimensions", "嵌入维度")} value={value().dimensions} disabled={busy()}
          hint={label("Use the vector dimensions returned by the selected model.", "请使用所选模型返回的向量维度。")}
          onChange={(next) => patch("dimensions", next)} />
        <View class="gap-1">
          <Switch class={`${modelSettingsCheck} self-start`} accessibilityLabel={label("Embedding provider enabled", "启用嵌入服务商")}
            checked={value().enabled} disabled={busy()}
            trackClass={`h-5 w-9 shrink-0 flex-row rounded-full p-0.5 ${value().enabled ? "justify-end bg-primary" : "bg-muted"}`}
            thumbClass="size-4 rounded-full bg-background" onChange={({ checked }) => patch("enabled", checked)}>
            <Text>{label("Embedding provider enabled", "启用嵌入服务商")}</Text>
          </Switch>
          <Text class="text-xs text-muted-foreground">{label("Enabled providers can be made active after their connection is verified.", "已启用的服务商通过连接验证后可设为当前。")}</Text>
        </View>
        <View class="flex-row flex-wrap gap-2">
          <Button class={modelSettingsButton} disabled={busy() || !!discard()}
            onPress={() => void testProvider(dirty() ? undefined : selected() ?? undefined)}><Text>{label("Test embedding provider connection", "测试嵌入服务商连接")}</Text></Button>
          <Button class={modelSettingsSave} disabled={busy() || !!discard() || (!!selected() && !dirty())}
            onPress={() => void save()}><Text class="text-primary-foreground">{label("Save embedding provider", "保存嵌入服务商")}</Text></Button>
          <If when={!selected() || dirty()}><Button class={modelSettingsButton} disabled={busy() || !!discard()}
            onPress={() => navigate(() => {
              const row = selected();
              setSelected(row ?? undefined);
              if (!row) detailOpen.set(false);
            })}><Text>{label("Cancel embedding provider edit", "取消编辑嵌入服务商")}</Text></Button></If>
        </View>
      </View>
      <If when={selected()}>{(row) => <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
        <View class="flex-row flex-wrap gap-2">
          <If when={row().is_active} else={<Button class={modelSettingsButton} disabled={busy() || dirty() || !row().verified || !row().enabled || !!discard()}
            accessibilityLabel={label(`Set ${row().name} as active embedding provider`, `将 ${row().name} 设为当前嵌入服务商`)}
            onPress={() => void activate(row())}><Text>{label("Set active", "设为当前")}</Text></Button>}>
            <Text>{label("Active in Gateway settings", "已设为网关当前服务商")}</Text>
          </If>
          <Button class={modelSettingsButton} disabled={busy() || dirty() || row().is_active || confirmDelete() || !!discard()} onPress={() => confirmDelete.set(true)}>
            <Text>{label(`Delete ${row().name} embedding provider`, `删除嵌入服务商 ${row().name}`)}</Text>
          </Button>
        </View>
        <If when={row().is_active}>
          <Text class="text-xs text-muted-foreground">{label("Switch to another provider before deleting the active provider.", "请先切换至其他服务商，再删除当前服务商。")}</Text>
        </If>
        <If when={!row().is_active && !row().enabled}>
          <Text class="text-xs text-muted-foreground">{label("Enable and save this provider before activating.", "请先启用并保存此服务商，再将其设为当前。")}</Text>
        </If>
        <If when={!row().is_active && row().enabled && !row().verified}>
          <Text class="text-xs text-muted-foreground">{label("Verify the connection before activating.", "启用前请先验证连接。")}</Text>
        </If>
        <If when={confirmDelete()}><View class="gap-2">
          <Text>{label(`Delete ${row().name}?`, `删除 ${row().name}？`)}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button class={modelSettingsButton} disabled={busy() || dirty()} onPress={() => void remove(row())}><Text>{label("Confirm embedding provider deletion", "确认删除嵌入服务商")}</Text></Button>
            <Button class={modelSettingsButton} disabled={busy()} onPress={() => confirmDelete.set(false)}><Text>{label("Cancel deletion", "取消删除")}</Text></Button>
          </View>
        </View></If>
      </View>}</If>
    </View>}</If>
    {reembedCard()}
  </View>;

  return <View class="min-h-0 flex-1">
    <ModelSettingsLayout page="embedding" chinese={props.chinese} wide={props.wide} detailOpen={detailOpen}
      backLabel={() => label("Back to embedding providers", "返回嵌入服务商")}
      onBack={back} backDisabled={() => busy() || !!discard()} list={providerList} detail={detail} />
    <If when={status()}>{(message) => <Text class="border-t border-border px-6 py-2 text-sm text-muted-foreground" accessibilityLiveRegion="polite">{message()(label)}</Text>}</If>
  </View>;
}

function EmbeddingField(props: { label: string; value: string; disabled: boolean; masked?: boolean; hint?: string; onChange: (value: string) => void }) {
  return <View class="gap-1">
    <Text class="text-sm font-medium text-foreground">{props.label}</Text>
    <Input class={modelSettingsInput} accessibilityLabel={props.label} value={props.value} disabled={props.disabled} masked={props.masked}
      onChange={({ value }) => props.onChange(value)} />
    <If when={props.hint}><Text class="text-xs text-muted-foreground">{props.hint}</Text></If>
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
  const unconfirmed = () => reembed.job()?.kind === "unconfirmed";
  const progress = () => running()?.progress;
  const busy = () => !!reembed.pending() || reembed.checking();
  const actionBlocked = () => unconfirmed() || startStatus()?.kind === "start-unknown";
  const actionDisabled = () => {
    const job = running();
    return busy() || actionBlocked() || Boolean(job && (!reembed.canCancel() || job.cancelling || job.stale));
  };
  const statusText = () => {
    const job = running();
    if (job) return job.stale ? t("Re-embedding live status unknown after disconnect.", "事件中断后，重嵌入实时状态未知。")
      : t("Re-embedding started.", "重嵌入已启动。");
    const outcome = finished();
    if (outcome) {
      if (outcome.error) return t("Re-embedding failed.", "重嵌入失败。");
      if (outcome.cancelled) return t("Re-embedding cancelled.", "重嵌入已取消。");
      if (outcome.errors?.length) return t("Re-embedding completed with errors.", "重嵌入已完成，部分记忆处理失败。");
      return t(`Re-embedding completed. ${outcome.facts_updated ?? 0} memories updated.`, `重嵌入已完成。已更新 ${outcome.facts_updated ?? 0} 条记忆。`);
    }
    const failure = startStatus();
    if (failure) return failure.kind === "start-failed" ? t("Could not start memory re-embedding.", "无法启动重嵌入。")
      : t("The Gateway did not confirm whether re-embedding started.", "网关未确认重嵌入是否已启动。");
    if (unconfirmed()) return t("The Gateway has no record of the tracked migration.", "网关没有保留所跟踪任务的记录。");
    if (reembed.pending() === "start") return t("Starting re-embedding…", "正在启动重嵌入…");
    return "";
  };
  const connectionText = () => {
    if (reembed.checking()) return t("Checking re-embedding status…", "正在查询重嵌入状态…");
    if (reembed.statusUnavailable()) return t("Could not read re-embedding status from this Gateway.", "无法从当前网关读取重嵌入状态。");
    const job = running();
    if (job?.cancelling) return t("Cancellation requested; waiting for the job to finish.", "已请求取消，正在等待任务结束。");
    if (job?.cancelFailed) return t("Could not confirm the cancellation request.", "无法确认是否已请求取消。");
    if (job && !job.stale && !reembed.canCancel()) return t("Task-specific cancellation is unavailable on this connection.", "当前连接无法按任务取消。");
    return "";
  };
  const countText = () => {
    const value = progress();
    if (value) return t(`${value.completed ?? 0}/${value.total ?? 0} · ${value.failed ?? 0} failed`, `${value.completed ?? 0}/${value.total ?? 0} · ${value.failed ?? 0} 失败`);
    const outcome = finished();
    if (outcome?.facts_total === undefined) return "";
    const count = t(`${outcome.facts_updated ?? 0}/${outcome.facts_total} memories updated`, `已更新 ${outcome.facts_updated ?? 0}/${outcome.facts_total} 条记忆`);
    return outcome.facts_skipped === undefined ? count : `${count} · ${t(`${outcome.facts_skipped} already current`, `${outcome.facts_skipped} 条已是最新`)}`;
  };
  const phaseText = () => {
    const job = running();
    if (!job) return "";
    const phase = job.progress?.phase;
    const heading = job.stale ? t("Last known phase", "最后已知阶段") : t("Re-embedding in progress", "正在重嵌入");
    return `${heading} · ${phase === "notes" ? t("notes", "笔记") : phase ?? t("starting", "启动中")}`;
  };
  const percent = () => {
    const value = progress();
    return value?.total ? 100 * ((value.completed ?? 0) + (value.failed ?? 0)) / value.total : 0;
  };
  const errorText = () => {
    const outcome = finished();
    return [outcome?.error, ...(outcome?.errors ?? [])].filter(Boolean).join("\n");
  };
  const actionText = () => running() ? t("Cancel memory re-embedding", "取消记忆重嵌入")
    : startStatus() ? t("Retry re-embedding", "重试重嵌入") : t("Re-embed memories", "重新嵌入记忆");
  const lineClass = (value: string, style = "") => value ? style : "hidden";
  // Keep the live controls mounted when receipts arrive between native event callbacks.
  return <View class="gap-2 rounded-(--radius) border border-border bg-card p-4">
    <Text class="font-semibold text-foreground">{t("Re-embedding", "重嵌入")}</Text>
    <Text class="text-sm text-muted-foreground">{t("Rebuild stored embeddings with the provider loaded by the Gateway. Restart the Gateway after changing the active provider or its connection settings.", "使用网关已加载的服务商重建嵌入向量。切换当前服务商或更改其连接设置后，请重启网关。")}</Text>
    <Text class={lineClass(statusText())} accessibilityLiveRegion="polite">{statusText()}</Text>
    <Text class={lineClass(connectionText())} accessibilityLiveRegion="polite">{connectionText()}</Text>
    <Text class={lineClass(phaseText(), "text-sm text-muted-foreground")}>{phaseText()}</Text>
    <Text class={lineClass(countText(), "text-sm text-muted-foreground")}>{countText()}</Text>
    <View class={progress()?.total ? "gap-1" : "hidden"}>
      <Progress value={percent()} accessibilityLabel={t("Re-embedding progress", "重嵌入进度")} />
    </View>
    <Text class={lineClass(startStatus()?.detail ?? "", "text-muted-foreground")}>{startStatus()?.detail ?? ""}</Text>
    <Text class={finished()?.errors?.length ? "font-medium text-foreground" : "hidden"}>
      {finished()?.errors?.length ? t("Error details", "错误详情") : ""}
    </Text>
    <Text class={lineClass(errorText(), "text-destructive")}>{errorText()}</Text>
    <View class="flex-row flex-wrap gap-2">
      <View class={actionBlocked() ? "hidden" : "self-start"}>
        <Button class={modelSettingsButton} disabled={actionDisabled()}
          onPress={() => void (running() ? reembed.cancel(props.sdk) : reembed.start(props.sdk))}>
          <Text>{actionBlocked() ? "" : actionText()}</Text>
        </Button>
      </View>
      <Button class={modelSettingsButton} disabled={busy()}
        onPress={() => void reembed.reconcile(props.sdk, "current")}>
        <Text>{t("Check current migration", "查询当前迁移")}</Text>
      </Button>
    </View>
  </View>;
}
