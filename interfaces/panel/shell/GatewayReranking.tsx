import { cleanup, computed, signal, Text, View, type JSX } from "nsh";
import { Checkbox } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { AddProviderRow, ModelSettingsLayout, ProviderBadge, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle, type ModelSettingsPresentation, modelSettingsCheck, modelSettingsIndicator } from "./ModelSettingsLayout";
import { SettingsButton, SettingsGroup, SettingsInput } from "./SettingsControls";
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
type Feedback = { message: string; tone: "error" | "success"; detail?: string };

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
  return <View class="min-w-0 gap-1">
    <View class="flex-row flex-wrap items-center justify-between gap-1">
      <Text class="text-sm font-medium text-foreground">{props.label}</Text>
      {props.action?.()}
    </View>
    <SettingsInput accessibilityLabel={props.label} disabled={props.disabled} value={props.value} placeholder={props.placeholder}
      masked={props.masked} keyboardType={props.keyboardType} onChange={({ value }) => props.onChange(value)} />
    <If when={props.hint}><Text class="text-xs text-muted-foreground">{props.hint}</Text></If>
  </View>;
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

  const t = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const backLabel = () => t("Back to reranking providers", "返回重排序服务商");
  const addLabel = () => t("Add Custom Provider", "添加自定义提供商");
  const customTitle = () => saved()?.custom_name || t("Custom Reranking Provider", "自定义重排序提供商");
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
  const activeLabel = () => t("Active", "当前启用");
  const verifiedLabel = () => t("Verified", "已验证");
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
      const message = failure instanceof RpcError && failure.code === -32000
        ? t("Reranking settings require administrator permission.", "重排序设置需要管理员权限。")
        : failure instanceof Error ? failure.message : String(failure);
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
      throw new Error(t("Gateway returned unreadable reranking settings.", "Gateway 返回了无法读取的重排序设置。"));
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
      throw new Error(t("Enter a positive whole timeout and a weight between 0 and 1.", "请输入正整数超时和 0 到 1 之间的权重。"));
    }
    const models = modelsFrom(current.models);
    if (!models.length) throw new Error(t("Enter at least one reranking model.", "请至少输入一个重排序模型。"));
    const endpoint = current.endpoint.trim();
    if (selected.kind === "custom" && !endpoint) {
      throw new Error(t("API Base URL is required for custom providers.", "自定义提供商必须填写 API 基础 URL。"));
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
      throw new Error(receipt?.error ?? (action === "save"
        ? t("Gateway did not confirm the reranking save.", "网关未确认重排序设置已保存。")
        : t("Reranking connection test failed.", "重排序连接测试失败。")));
    }
    const stored = await readSettings(params.provider);
    if (!live()) return;
    saved.set(stored);
    keyStored.set(stored.has_api_key === true);
    if (action === "save") {
      if (stored.provider !== params.provider || stored.api_base !== params.api_base || (stored.custom_name ?? null) !== (params.custom_name ?? null)
        || !sameModels(stored.models, params.models) || stored.timeout_ms !== params.timeout_ms || stored.enabled !== params.enabled
        || Math.abs(stored.rerank_weight - params.rerank_weight) > 0.000001 || (params.api_key && !stored.has_api_key)) {
        throw new Error(t("Gateway read-back did not confirm the saved reranking settings.", "网关回读未确认已保存的重排序设置。"));
      }
      show(selected.kind === "custom" ? { kind: "custom", adding: false } : selected, stored);
      const detail = receipt.reload_impact?.kind === "restart"
        ? t("Restart aleph-server to apply changes to memory retrieval.", "重启 aleph-server 后，改动将应用到记忆检索。") : undefined;
      feedback.set({ message: t("Reranking settings saved.", "重排序设置已保存。"), detail, tone: "success" });
    } else {
      const message = verified()
        ? t("Reranking connection verified.", "重排序连接已验证。")
        : t("Reranking connection test succeeded. Save and retest to verify the stored configuration.", "重排序连接测试成功。请保存后重新测试以验证配置。");
      const count = receipt.results_count;
      const score = receipt.top_score;
      const detail = typeof count === "number" && typeof score === "number"
        ? t(`Results: ${count} · Top score: ${score.toFixed(3)}`, `结果数：${count} · 最高分：${score.toFixed(3)}`) : undefined;
      feedback.set({ message, detail, tone: "success" });
    }
  }

  const feedbackView = () => <If when={feedback()}>{notice => <View class={`gap-1 rounded-(--radius) border p-3 ${notice().tone === "error"
    ? "border-destructive bg-destructive/10" : "border-primary/30 bg-primary/10"}`}>
    <Text class={notice().tone === "error" ? "text-sm text-destructive" : "text-sm text-foreground"}
      accessibilityLiveRegion="polite">{notice().message}</Text>
    <If when={notice().detail}><Text class="text-sm text-muted-foreground">{notice().detail}</Text></If>
  </View>}</If>;

  const list = () => <View class="gap-3">
    <ProviderSectionTitle>{t("Preset Providers", "预设提供商")}</ProviderSectionTitle>
    <If when={pending() === "load" && !saved()}><Text accessibilityLiveRegion="polite">{t("Loading reranking providers…", "正在加载重排序提供商…")}</Text></If>
    <Each of={presets} key={row => row.key}>{row => <ProviderDirectoryRow
      title={row().name} subtitle={row().model} color={row().color}
      badge={savedTarget()?.kind === "preset" && row().key === saved()?.provider && saved()?.enabled ? activeLabel() : undefined}
      verifiedBadge={savedTarget()?.kind === "preset" && row().key === saved()?.provider && saved()?.verified ? verifiedLabel() : undefined}
      selected={presetOf(target())?.key === row().key} disabled={locked()}
      onPress={() => select({ kind: "preset", preset: row() })} />}</Each>
    <If when={isCustom(saved())}>
      <ProviderSectionTitle>{t("Custom Provider", "自定义提供商")}</ProviderSectionTitle>
      <ProviderDirectoryRow title={customTitle()} subtitle={saved()?.models[0]} badge={saved()?.enabled ? activeLabel() : undefined}
        verifiedBadge={saved()?.verified ? verifiedLabel() : undefined}
        selected={target()?.kind === "custom" && !adding()} disabled={locked()} onPress={() => select({ kind: "custom", adding: false })} />
    </If>
    <AddProviderRow label={addLabel()} disabled={locked()} onPress={() => select({ kind: "custom", adding: true })} />
    <SettingsButton class="self-start" label={t("Refresh reranking settings", "刷新重排序设置")}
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
          <ProviderBadge label={matchesTarget(selected(), saved()) && saved()?.enabled ? activeLabel() : undefined} />
          <If when={adding()} else={<ProviderBadge label={verified() ? verifiedLabel() : t("Unverified", "未验证")} verified={verified()} />}>
            <SettingsButton label={t("Cancel", "取消")} disabled={locked()} onPress={cancelAdd} />
          </If>
        </View>
      </View>
      <Text class="text-sm text-muted-foreground">{selected().kind === "custom"
        ? t("Configure a vLLM-compatible reranking endpoint.", "配置兼容 vLLM 的重排序端点。")
        : t("Cross-encoder reranking provider.", "交叉编码器重排序提供商。")}</Text>
    </View>}</If>
    <If when={discard()}>{action => <View class="px-6 py-3"><SettingsGroup title={t("Discard unsaved changes?", "丢弃未保存的更改？")}>
      <View class="flex-row flex-wrap gap-2">
        <SettingsButton label={t("Keep editing", "继续编辑")} onPress={() => discard.set(null)} />
        <SettingsButton label={t("Discard changes", "丢弃更改")} tone="danger" onPress={() => {
          const { proceed } = action();
          discard.set(null);
          proceed();
        }} />
      </View>
    </SettingsGroup></View>}</If>
  </>;

  const detail = () => <View class="gap-4">
    <If when={!draft() && pending() !== "load"}><ProviderDetailEmpty title={t("Select a provider to configure", "选择提供商以配置")}
      description={t("or add a custom reranking provider", "或添加自定义重排序提供商")} /></If>
    <If when={draft()}>{current => <>
      <If when={target()?.kind === "custom"}>
        <SettingsGroup gap="gap-3">
          <ProviderSectionTitle>{t("Provider Information", "提供商信息")}</ProviderSectionTitle>
          <RerankField label={t("Provider name", "提供商名称")} value={current().name} disabled={locked()}
            placeholder={t("My reranking provider (optional)", "我的重排序提供商（可选）")} onChange={name => patch({ name })} />
        </SettingsGroup>
      </If>
      <SettingsGroup gap="gap-3">
        <ProviderSectionTitle>{t("Configuration", "配置")}</ProviderSectionTitle>
        <RerankField label={t("Reranking API key", "重排序 API 密钥")} disabled={locked()} value={current().secret} masked={!showKey()}
          action={() => <SettingsButton label={showKey() ? t("Hide key", "隐藏密钥") : t("Show key", "显示密钥")}
            disabled={locked() || !current().secret} onPress={() => showKey.set(!showKey())} />}
          placeholder={t("Enter an API key", "输入 API 密钥")}
          hint={keyStored() ? t("API key stored in Gateway. Leave blank to keep it.", "Gateway 已存储 API 密钥。留空则保留原有密钥。")
            : target()?.kind === "custom" ? t("No key stored. Optional for endpoints without authentication.", "未存储密钥。端点无需认证时可留空。")
              : t("No API key stored.", "未存储 API 密钥。")}
          onChange={secret => patch({ secret })} />
        <RerankField label={t("Reranking models", "重排序模型")} disabled={locked()} value={current().models}
          placeholder={t("Model identifiers", "模型标识符")}
          hint={t("Separate model IDs with commas. The first model is used for reranking.", "用逗号分隔模型标识符。第一个模型用于重排序。")}
          onChange={models => patch({ models })} />
        <RerankField label={t("Reranking endpoint", "重排序服务端点")} disabled={locked()} value={current().endpoint} keyboardType="url"
          placeholder={presetOf(target())?.endpoint ?? customEndpoint}
          onChange={endpoint => patch({ endpoint })} />
        <If when={!adding()}><Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={current().enabled}
          disabled={locked()} onChange={({ checked }) => patch({ enabled: checked })}>
          <View class="gap-1">
            <Text>{t("Enable reranking", "启用重排序")}</Text>
            <Text class="text-xs text-muted-foreground">{t("Reorder retrieved memory results with this provider.", "使用此提供商对检索到的记忆结果重新排序。")}</Text>
          </View>
        </Checkbox></If>
      </SettingsGroup>
      <SettingsGroup gap="gap-3">
        <ProviderSectionTitle>{t("Parameters", "参数")}</ProviderSectionTitle>
        <View class={props.wide() ? "flex-row gap-4" : "gap-3"}>
          <View class="min-w-0 flex-1"><RerankField label={t("Reranking timeout", "重排序超时")} disabled={locked()} keyboardType="number-pad"
            value={current().timeout} hint={t("Milliseconds", "单位为毫秒")} onChange={timeout => patch({ timeout })} /></View>
          <View class="min-w-0 flex-1"><RerankField label={t("Reranking weight", "重排序权重")} disabled={locked()} keyboardType="decimal-pad"
            value={current().weight} hint={t("0 uses the original retrieval score. 1 uses the reranking score.", "0 使用原始检索分数，1 使用重排序分数。")}
            onChange={weight => patch({ weight })} /></View>
        </View>
      </SettingsGroup>
    </>}</If>
    {feedbackView()}
    <If when={draft()}><View class="flex-row flex-wrap gap-2">
      <SettingsButton label={pending() === "test" ? t("Testing connection…", "正在测试连接…") : t("Test reranking connection", "测试重排序连接")}
        disabled={locked()} onPress={() => void run("test", () => apply("test"))} />
      <SettingsButton tone="primary" label={pending() === "save" ? t("Saving…", "正在保存…") : adding() ? t("Add Provider", "添加提供商") : t("Save reranking settings", "保存重排序设置")}
        disabled={locked()} onPress={() => void run("save", () => apply("save"))} />
    </View></If>
  </View>;

  void run("load", load);
  return <ModelSettingsLayout page="reranking" chinese={props.chinese} wide={props.wide} detailOpen={opened}
    onBack={leaveDetail} backLabel={backLabel} backDisabled={locked} list={list} detailHeader={detailHeader} detail={detail} />;
}
