import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { ModelSettingsLayout, type ModelSettingsPresentation } from "./ModelSettingsLayout";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";

type Preset = { key: string; name: string; endpoint: string; model: string };
type Entry = { id: string; name: string; provider: string; endpoint: string; model: string };
type Persisted = {
  enabled: boolean;
  provider: string;
  api_base: string;
  models: string[];
  timeout_ms: number;
  rerank_weight: number;
  verified: boolean;
};
type Draft = {
  enabled: boolean;
  endpoint: string;
  models: string;
  timeout: string;
  weight: string;
  secret: string;
};

// The Gateway keeps one reranking configuration. A custom endpoint is saved
// as the vLLM provider, the one provider type that takes a user endpoint.
const CUSTOM_ID = "custom";
const CUSTOM_PROVIDER = "vllm";
const DEFAULT_TIMEOUT = "5000";
const DEFAULT_WEIGHT = "0.6";

function read(raw: unknown): { config: Persisted; hasApiKey: boolean } | null {
  if (!raw || typeof raw !== "object") return null;
  const record = raw as Record<string, unknown>;
  if (typeof record.provider !== "string") return null;
  const models = Array.isArray(record.models)
    ? record.models.filter((model): model is string => typeof model === "string")
    : [];
  return {
    config: {
      enabled: record.enabled === true,
      provider: record.provider,
      api_base: typeof record.api_base === "string" ? record.api_base : "",
      models,
      timeout_ms: typeof record.timeout_ms === "number" ? record.timeout_ms : Number(DEFAULT_TIMEOUT),
      rerank_weight: typeof record.rerank_weight === "number" ? record.rerank_weight : Number(DEFAULT_WEIGHT),
      verified: record.verified === true,
    },
    hasApiKey: record.has_api_key === true,
  };
}

export function GatewayReranking(props: ModelSettingsPresentation & { sdk: PanelSdk }) {
  const sdk = props.sdk;
  const presets = PanelModel.rerankingPresets() as Preset[];
  const saved = signal<Persisted | null>(null);
  const keyStored = signal(false);
  const targetId = signal<string>("");
  const draft = signal<Draft | null>(null);
  const opened = signal(false);
  const confirmDiscard = signal(false);
  const pending = signal(false);
  const status = signal<string | null>(null);
  let draftAtOpen: Draft | null = null;
  let discardIntent: { kind: "target"; id: string } | { kind: "back" } | null = null;
  let disposed = false;
  cleanup(() => { disposed = true; });

  const label = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const backLabel = () => label("Back to reranking providers", "返回重排序服务商");

  const customEntry = (): Entry => ({
    id: CUSTOM_ID, name: label("Custom", "自定义"), provider: CUSTOM_PROVIDER, endpoint: "", model: "",
  });
  const entries = (): Entry[] => [
    ...presets.map((preset) => ({
      id: preset.key, name: preset.name, provider: preset.key, endpoint: preset.endpoint, model: preset.model,
    })),
    customEntry(),
  ];
  const entryFor = (id: string) => entries().find((entry) => entry.id === id) ?? null;
  const entryForProvider = (provider: string) =>
    entries().find((entry) => entry.provider === provider && entry.id !== CUSTOM_ID) ?? null;

  const activeName = () => {
    const persisted = saved();
    if (!persisted) return "";
    return entryForProvider(persisted.provider)?.name ?? persisted.provider;
  };
  const verified = () => {
    const persisted = saved();
    const entry = entryFor(targetId());
    return !!persisted && !!entry && persisted.provider === entry.provider && persisted.verified;
  };
  const dirty = () => draft() !== null && JSON.stringify(draft()) !== JSON.stringify(draftAtOpen);

  async function run(operation: () => Promise<void>) {
    if (pending() || disposed) return;
    pending.set(true);
    status.set(null);
    try {
      await operation();
    } catch (failure) {
      if (disposed) return;
      status.set(failure instanceof RpcError && failure.code === -32000
        ? label("Reranking settings require administrator permission.", "重排序设置需要管理员权限。")
        : failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (!disposed) pending.set(false);
    }
  }

  function applyDraft(next: Draft) {
    draft.set(next);
    draftAtOpen = next;
    confirmDiscard.set(false);
    discardIntent = null;
  }

  // The saved configuration of a provider that is the active one; a provider
  // that is not active starts from its own defaults.
  function seed(entry: Entry, persisted: Persisted | null): Draft {
    if (persisted && persisted.provider === entry.provider) {
      return {
        enabled: persisted.enabled,
        endpoint: persisted.api_base,
        models: persisted.models.join(", "),
        timeout: String(persisted.timeout_ms),
        weight: String(persisted.rerank_weight),
        secret: "",
      };
    }
    return {
      enabled: true,
      endpoint: entry.endpoint,
      models: entry.model,
      timeout: DEFAULT_TIMEOUT,
      weight: DEFAULT_WEIGHT,
      secret: "",
    };
  }

  async function loadActive() {
    const raw = await sdk.invoke("rerank_config.get");
    const parsed = read(raw);
    if (!parsed) throw new Error(label("Gateway returned unreadable reranking settings.", "Gateway 返回了无法读取的重排序设置。"));
    if (disposed) return;
    saved.set(parsed.config);
    keyStored.set(parsed.hasApiKey);
    const entry = entryForProvider(parsed.config.provider) ?? customEntry();
    targetId.set(entry.id);
    applyDraft(seed(entry, parsed.config));
  }

  // Reads the target provider: the Gateway answers with the key state of the
  // provider that was asked for, not of the active one.
  async function selectTarget(id: string) {
    const entry = entryFor(id);
    if (!entry) return;
    const raw = await sdk.invoke("rerank_config.get", { provider: entry.provider });
    const parsed = read(raw);
    if (!parsed) throw new Error(label("Gateway returned unreadable reranking settings.", "Gateway 返回了无法读取的重排序设置。"));
    if (disposed) return;
    saved.set(parsed.config);
    keyStored.set(parsed.hasApiKey);
    targetId.set(entry.id);
    applyDraft(seed(entry, parsed.config));
    opened.set(true);
  }

  function patch(fields: Partial<Draft>) {
    const current = draft();
    if (current && !pending()) draft.set({ ...current, ...fields });
  }

  function buildParams(current: Draft, entry: Entry) {
    const timeout = Number(current.timeout);
    const weight = Number(current.weight);
    if (!Number.isSafeInteger(timeout) || timeout < 1 || !current.weight.trim() || !Number.isFinite(weight) || weight < 0 || weight > 1) {
      throw new Error(label("Enter a positive whole timeout and a weight between 0 and 1.", "请输入正整数超时和 0 到 1 之间的权重。"));
    }
    const models = current.models.split(",").map((model) => model.trim()).filter(Boolean);
    if (models.length === 0) throw new Error(label("Enter at least one reranking model.", "请至少输入一个重排序模型。"));
    return {
      provider: entry.provider,
      enabled: current.enabled,
      api_base: current.endpoint.trim(),
      models,
      timeout_ms: timeout,
      rerank_weight: weight,
      ...(current.secret.trim() ? { api_key: current.secret } : {}),
    };
  }

  // A probe verifies the saved configuration only when it matches the saved
  // provider, endpoint, models, timeout and the stored credential.
  function matchesSaved(current: Draft, entry: Entry, persisted: Persisted): boolean {
    const models = current.models.split(",").map((model) => model.trim()).filter(Boolean);
    return persisted.provider === entry.provider
      && current.endpoint.trim() === persisted.api_base
      && models.join(",") === persisted.models.join(",")
      && Number(current.timeout) === persisted.timeout_ms
      && !current.secret.trim();
  }

  async function save() {
    const current = draft();
    const entry = entryFor(targetId());
    if (!current || !entry) return;
    const params = buildParams(current, entry);
    const receipt = await sdk.invoke("rerank_config.update", {
      ...params, idempotency_key: newIdempotencyKey(),
    }) as { success?: boolean; error?: string } | null;
    if (!receipt || receipt.success !== true) {
      throw new Error(receipt?.error ?? "Gateway did not confirm the reranking operation. Refresh the settings.");
    }
    const raw = await sdk.invoke("rerank_config.get", { provider: entry.provider });
    const parsed = read(raw);
    if (!parsed) throw new Error(label("Gateway returned unreadable reranking settings.", "Gateway 返回了无法读取的重排序设置。"));
    if (disposed) return;
    saved.set(parsed.config);
    keyStored.set(parsed.hasApiKey);
    applyDraft(seed(entry, parsed.config));
    status.set(label("Reranking settings saved.", "重排序设置已保存。"));
  }

  async function probe() {
    const current = draft();
    const entry = entryFor(targetId());
    if (!current || !entry) return;
    const params = buildParams(current, entry);
    const receipt = await sdk.invoke("rerank_config.test", {
      ...params, idempotency_key: newIdempotencyKey(),
    }) as { success?: boolean; error?: string } | null;
    if (!receipt || receipt.success !== true) {
      throw new Error(receipt?.error ?? "Gateway did not confirm the reranking operation. Refresh the settings.");
    }
    const raw = await sdk.invoke("rerank_config.get", { provider: entry.provider });
    const parsed = read(raw);
    if (!parsed) throw new Error(label("Gateway returned unreadable reranking settings.", "Gateway 返回了无法读取的重排序设置。"));
    if (disposed) return;
    saved.set(parsed.config);
    keyStored.set(parsed.hasApiKey);
    status.set(matchesSaved(current, entry, parsed.config)
      ? label("Reranking connection verified.", "重排序连接已验证。")
      : label("Reranking draft tested. Save it to record the verification.", "重排序草稿已测试。保存后才会记录验证结果。"));
  }

  function requestTarget(id: string) {
    if (pending()) return;
    if (dirty()) {
      discardIntent = { kind: "target", id };
      confirmDiscard.set(true);
      return;
    }
    void run(() => selectTarget(id));
  }

  function requestBack() {
    if (pending()) return;
    if (dirty()) {
      discardIntent = { kind: "back" };
      confirmDiscard.set(true);
      return;
    }
    opened.set(false);
    confirmDiscard.set(false);
  }

  function keepEditing() {
    confirmDiscard.set(false);
    discardIntent = null;
  }

  function discardChanges() {
    const intent = discardIntent;
    confirmDiscard.set(false);
    discardIntent = null;
    if (!intent) return;
    if (intent.kind === "back") {
      opened.set(false);
      return;
    }
    void run(() => selectTarget(intent.id));
  }

  const list = () => <View class="gap-2">
    <Text>{`${label("Active provider", "当前服务商")}: ${activeName()}`}</Text>
    <Each of={entries()} key={(entry) => entry.id}>{(entry) => <Button
      disabled={pending()}
      onPress={() => requestTarget(entry().id)}><Text>{entry().name}</Text></Button>}</Each>
  </View>;

  const detail = () => <View class="gap-2">
    <If when={confirmDiscard()}>
      <View class="gap-2 rounded-(--radius) border border-border p-3">
        <Text>{label("Discard unsaved changes?", "丢弃未保存的更改？")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={keepEditing}><Text>{label("Keep editing", "继续编辑")}</Text></Button>
          <Button onPress={discardChanges}><Text>{label("Discard changes", "丢弃更改")}</Text></Button>
        </View>
      </View>
    </If>
    <If when={draft()}>{(current) => <View class="gap-2">
      <Text class="text-lg text-foreground">{entryFor(targetId())?.name}</Text>
      <Checkbox checked={current().enabled} disabled={pending()}
        onChange={({ checked }) => patch({ enabled: checked })}><Text>{label("Enable reranking", "启用重排序")}</Text></Checkbox>
      <Text>{label("Reranking endpoint", "重排序服务端点")}</Text>
      <Input accessibilityLabel="Reranking endpoint" value={current().endpoint} disabled={pending()}
        onChange={({ value }) => patch({ endpoint: value })} />
      <Text>{label("Reranking models, comma-separated", "重排序模型，用逗号分隔")}</Text>
      <Input accessibilityLabel="Reranking models" value={current().models} disabled={pending()}
        onChange={({ value }) => patch({ models: value })} />
      <Text>{label("Reranking timeout, in milliseconds", "重排序超时时间，单位毫秒")}</Text>
      <Input accessibilityLabel="Reranking timeout" value={current().timeout} disabled={pending()}
        onChange={({ value }) => patch({ timeout: value })} />
      <Text>{label("Reranking weight, from 0 to 1", "重排序权重，0 到 1")}</Text>
      <Input accessibilityLabel="Reranking weight" value={current().weight} disabled={pending()}
        onChange={({ value }) => patch({ weight: value })} />
      <Text>{keyStored() ? label("API key stored in Gateway", "Gateway 已存储 API 密钥") : label("API key", "API 密钥")}</Text>
      <Input accessibilityLabel="Reranking API key" masked value={current().secret} disabled={pending()}
        onChange={({ value }) => patch({ secret: value })} />
      <If when={keyStored()}><Text>{label("An API key is stored. Leave blank to keep it.", "已存储 API 密钥。留空则保留原有密钥。")}</Text></If>
      <Text>{verified() ? label("Verified", "已验证") : label("Unverified", "未验证")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={pending()} onPress={() => void run(save)}><Text>{label("Save reranking settings", "保存重排序设置")}</Text></Button>
        <Button disabled={pending()} onPress={() => void run(probe)}><Text>{label("Test reranking connection", "测试重排序连接")}</Text></Button>
      </View>
    </View>}</If>
  </View>;

  void run(loadActive);
  return <View class="gap-2">
    <Text class="text-lg text-foreground">{label("Reranking providers", "重排序提供商")}</Text>
    <Button disabled={pending()} onPress={() => { void run(loadActive); }}><Text>{label("Refresh reranking settings", "刷新重排序设置")}</Text></Button>
    <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
    <ModelSettingsLayout chinese={props.chinese} wide={props.wide} detailOpen={() => props.wide() || opened()}
      onBack={requestBack} backLabel={backLabel} backDisabled={pending} list={list} detail={detail} />
  </View>;
}
