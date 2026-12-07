import { horizontalSizeClass, Scroll, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { PanelAction, PanelInput } from "../shell/panelLook";
import { modelSettingsCheck, modelSettingsIndicator } from "../shell/ModelSettingsLayout";
import { SettingsGroup } from "../shell/SettingsControls";
import { SettingsSelect } from "../shell/SettingsSelect";
import { type PanelSdk, RpcError } from "../shell/sdk";

type ModelRef = { provider: string; model: string };
export type AgentDefinition = {
  id: string;
  name?: string;
  identity?: { description?: string; emoji?: string };
  model?: string | ModelRef;
  allowed_users?: string[];
};
type CatalogEntry = { id: string; display_name: string; roster: { id: string }[] };
type ModelOption = { reference: ModelRef; label: string };
type Principal = { user_id: string; display_name: string; status: string };
type Patch = { name?: string; identity?: { description?: string; emoji?: string }; model?: ModelRef | null; allowed_users?: string[] };

function matchesModel(current: AgentDefinition["model"], requested: ModelRef | null) {
  if (requested === null) return current == null;
  return typeof current === "object" && current !== null
    && current.provider === requested.provider && current.model === requested.model;
}

function sameUsers(left: string[], right: string[]) {
  return left.length === right.length && left.every((user) => right.includes(user));
}

export function createAgentOptions(sdk: PanelSdk) {
  function read<T>(method: string, params: Record<string, unknown>, extract: (value: unknown) => T[] | undefined) {
    let saved: T[] | undefined;
    let pending: Promise<T[] | undefined> | undefined;
    return () => {
      if (saved) return Promise.resolve(saved);
      if (pending) return pending;
      pending = sdk.invoke(method, params).then((value) => {
        const result = extract(value);
        if (sdk.active() && Array.isArray(result)) saved = result;
        return result;
      }).finally(() => { pending = undefined; });
      return pending;
    };
  }
  return {
    catalog: read<CatalogEntry>("providers.catalog", { view: "configured" }, (value) => (value as { items?: CatalogEntry[] } | null)?.items),
    principals: read<Principal>("users.list", {}, (value) => (value as { users?: Principal[] } | null)?.users),
  };
}

export function createAgentSettingsState(props: {
  active: () => boolean;
  sdk: Pick<PanelSdk, "active" | "invoke">;
  definition: AgentDefinition;
  options: ReturnType<typeof createAgentOptions>;
  chinese: () => boolean;
  beginWrite: () => boolean;
  endWrite: () => void;
  onConfirmed: (definition: AgentDefinition) => void;
}) {
  const { sdk, definition } = props;
  const name = signal(definition.name ?? "");
  const description = signal(definition.identity?.description ?? "");
  const emoji = signal(definition.identity?.emoji ?? "");
  const selectedModel = signal<ModelRef | null | undefined>(undefined);
  const baseline = signal(definition);
  const users = signal(definition.allowed_users ?? []);
  const modelOptions = signal<ModelOption[] | null>(null);
  const principals = signal<Principal[] | null>(null);
  let optionsPromise: Promise<void> | null = null;
  const loading = signal(true);
  const saving = signal(false);
  const status = signal<{ message: string; error?: boolean } | null>(null);
  const acknowledged = signal<{ patch: Patch; allowedUsersAppliedLive?: boolean } | null>(null);
  const active = () => props.active() && sdk.active();
  const label = (zh: string, en: string) => props.chinese() ? zh : en;

  async function loadOptions() {
    if (modelOptions() !== null && principals() !== null) { loading.set(false); return; }
    if (optionsPromise) return optionsPromise;
    loading.set(true);
    optionsPromise = (async () => {
      const [catalog, roster] = await Promise.allSettled([
        props.options.catalog(),
        props.options.principals(),
      ]);
      if (!active()) return;
      const entries = catalog.status === "fulfilled" ? catalog.value : undefined;
      modelOptions.set(Array.isArray(entries) ? entries.flatMap((entry) => (entry.roster ?? []).map(({ id }) => ({
        reference: { provider: entry.id, model: id },
        label: `${entry.display_name} / ${id}`,
      }))) : null);
      const available = roster.status === "fulfilled" ? roster.value : undefined;
      principals.set(Array.isArray(available) ? available : null);
      loading.set(false);
    })();
    try { await optionsPromise; } finally { optionsPromise = null; }
  }

  function patch(): Patch {
    const changes: Patch = {};
    const current = baseline();
    if (name() !== (current.name ?? "")) changes.name = name();
    const identity: NonNullable<Patch["identity"]> = {};
    if (description() !== (current.identity?.description ?? "")) identity.description = description();
    if (emoji() !== (current.identity?.emoji ?? "")) identity.emoji = emoji();
    if (Object.keys(identity).length) changes.identity = identity;
    const model = selectedModel();
    if (model !== undefined && !matchesModel(current.model, model)) changes.model = model;
    if (!sameUsers(users(), current.allowed_users ?? [])) changes.allowed_users = users();
    return changes;
  }

  function acceptDefinition(current: AgentDefinition, edits: Patch = {}) {
    baseline.set(current);
    name.set(edits.name ?? current.name ?? "");
    description.set(edits.identity?.description ?? current.identity?.description ?? "");
    emoji.set(edits.identity?.emoji ?? current.identity?.emoji ?? "");
    users.set(edits.allowed_users ?? current.allowed_users ?? []);
    selectedModel.set(edits.model);
  }

  async function confirmReadBack(admitted = false) {
    if (saving()) return;
    const receipt = acknowledged();
    if (!receipt || (!admitted && !props.beginWrite())) return;
    saving.set(true);
    try {
      const response = await sdk.invoke("agents.get", { id: definition.id }) as { definition?: AgentDefinition };
      if (!active()) return;
      const current = response.definition;
      const changes = receipt.patch;
      if (current?.id !== definition.id
        || (changes.name !== undefined && current.name !== changes.name)
        || (changes.identity?.description !== undefined && current.identity?.description !== changes.identity.description)
        || (changes.identity?.emoji !== undefined && current.identity?.emoji !== changes.identity.emoji)
        || (changes.model !== undefined && !matchesModel(current.model, changes.model))
        || (changes.allowed_users && !sameUsers(current.allowed_users ?? [], changes.allowed_users))) throw new Error("Saved settings could not be confirmed");
      const confirmed: AgentDefinition = current;
      props.onConfirmed(confirmed);
      acceptDefinition(confirmed);
      acknowledged.set(null);
      const messages = [label("智能体设置已保存。", "Agent settings saved.")];
      if (changes.name !== undefined || changes.identity || changes.model !== undefined) {
        messages.push(label("重启 Gateway 以应用身份和模型变更。", "Restart the Gateway to apply identity and model changes."));
      }
      if (changes.allowed_users) messages.push(receipt.allowedUsersAppliedLive
        ? label("智能体访问权限已应用于新的运行。", "Agent access updated for new runs.")
        : label("重启 Gateway 以应用智能体访问权限变更。", "Restart the Gateway to apply Agent access changes."));
      status.set({ message: messages.join(props.chinese() ? "" : " ") });
    } catch {
      if (active()) status.set({ error: true, message: label("智能体设置已保存，但无法确认当前值。", "Agent settings saved. Could not confirm the current values.") });
    } finally {
      if (active()) saving.set(false);
      if (!admitted) props.endWrite();
    }
  }

  async function save() {
    const changes = patch();
    if (saving() || acknowledged() || !Object.keys(changes).length || !props.beginWrite()) return;
    try {
      await writeAndConfirm(changes);
    } finally { props.endWrite(); }
  }

  async function writeAndConfirm(changes: Patch) {
    saving.set(true);
    status.set(null);
    try {
      const result = await sdk.invoke("agents.update", { id: definition.id, patch: changes }) as { success: boolean; allowed_users_applied_live?: boolean };
      if (!active()) return;
      if (result.success !== true) throw new Error("Update unconfirmed");
      acknowledged.set({ patch: changes, allowedUsersAppliedLive: result.allowed_users_applied_live });
    } catch (error) {
      if (active()) status.set({ error: true, message: error instanceof RpcError && error.code === -32000
        ? label("需要管理员权限才能修改智能体设置。", "Agent settings require administrator permission.")
        : label("无法保存智能体设置。", "Could not save Agent settings.") });
    } finally { if (active()) saving.set(false); }
    if (active() && acknowledged()) await confirmReadBack(true);
  }

  const locked = () => saving() || acknowledged() !== null;
  void loadOptions();
  return { loadOptions, acceptDefinition, name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, saving, status, acknowledged, patch, save, confirmReadBack, locked };
}

export function AgentSettings(props: {
  state: ReturnType<typeof createAgentSettingsState>;
  pending: () => boolean;
  chinese: () => boolean;
}) {
  const { name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, status, acknowledged, patch, save, confirmReadBack, locked } = props.state;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const modelKey = (reference: ModelRef) => JSON.stringify([reference.provider, reference.model]);
  const defaultModel = label("继承系统默认模型", "Inherit system default");
  const currentModel = () => selectedModel() === undefined ? baseline().model : selectedModel();
  const modelValue = () => {
    const model = currentModel();
    return typeof model === "string" ? "legacy" : model ? modelKey(model) : "default";
  };
  const unavailableModel = () => {
    const model = currentModel();
    if (typeof model === "string") return model;
    if (model && modelOptions() && !modelOptions()?.some((option) => matchesModel(model, option.reference))) {
      return `${model.provider} / ${model.model}`;
    }
    return null;
  };
  const roster = () => {
    const known = principals() ?? [];
    const ids = new Set(known.map((user) => user.user_id));
    return [...known.map((user) => ({ ...user, unknown: false })),
      ...(baseline().allowed_users ?? []).filter((id) => !ids.has(id)).map((id) => ({
        user_id: id, display_name: id, status: "unknown", unknown: true,
      }))];
  };

  void props.state.loadOptions();
  return <View class="flex-1 min-h-0 gap-2">
    <Scroll class="flex-1 min-h-0" scrollbar>
      <View class="gap-3">
      <SettingsGroup title={label("身份信息", "Identity")}>
        <Text class="text-sm text-muted-foreground">{label("智能体 ID", "Agent ID")}</Text>
        <PanelInput accessibilityLabel={label("智能体 ID", "Agent ID")} value={baseline().id} readonly selectTextOnFocus class="font-mono" />
        <View class={horizontalSizeClass() === "compact" ? "gap-2" : "flex-row gap-3"}>
          <View class="min-w-0 flex-1 gap-1">
            <Text>{label("名称", "Agent name")}</Text>
            <PanelInput accessibilityLabel={label("智能体名称", "Agent name")} placeholder={label("智能体名称", "Agent name")}
              value={name()} onChange={({ value }) => name.set(value)} readonly={locked()} />
          </View>
          <View class="min-w-0 flex-1 gap-1">
            <Text>{label("表情", "Emoji")}</Text>
            <PanelInput accessibilityLabel={label("智能体表情", "Agent emoji")} placeholder="🤖"
              value={emoji()} onChange={({ value }) => emoji.set(value)} readonly={locked()} />
          </View>
        </View>
        <Text>{label("描述", "Description")}</Text>
        <PanelInput accessibilityLabel={label("智能体描述", "Agent description")}
          placeholder={label("用一句话说明此智能体的职责", "Describe this Agent in a few words")}
          value={description()} onChange={({ value }) => description.set(value)} readonly={locked()}
          class="min-h-16" multiline submitBehavior="newline" autoCorrect={false} autoCapitalize="none" />
      </SettingsGroup>
        <SettingsGroup title={label("模型配置", "Model Configuration")}>
          <Text>{label("主模型", "Primary model")}</Text>
          <SettingsSelect label={label("主模型", "Primary model")} value={modelValue()}
            placeholder={unavailableModel() && modelValue() !== "legacy" ? unavailableModel()! : defaultModel}
            items={[{ value: "default", title: defaultModel },
              ...(modelOptions() ?? []).map((option) => ({ value: modelKey(option.reference), title: option.label }))]}
            disabled={locked()} onChange={(value) => {
              if (value === "default") selectedModel.set(null);
              else {
                const choice = modelOptions()?.find((option) => modelKey(option.reference) === value);
                if (choice) selectedModel.set(choice.reference);
              }
            }} />
          <If when={unavailableModel()}>{(model) => <Text class="text-sm text-muted-foreground">
            {label(`不可用的模型：${model()}`, `Unavailable model: ${model()}`)}
          </Text>}</If>
          <If when={modelOptions() === null}>
            <Text class="text-sm text-muted-foreground">{loading() ? label("正在加载已配置模型…", "Loading configured models…")
              : label("无法获取已配置模型。", "Configured models are unavailable.")}</Text>
          </If>
        </SettingsGroup>
        <SettingsGroup title={label("谁可以用此智能体发起运行", "Who can start runs as this Agent")}>
          <Text class="text-sm text-muted-foreground">{users().length === 0
            ? label("所有已认证用户", "All authenticated users")
            : label("仅名单内的已认证用户可以发起运行。", "Only authenticated users on this list can start runs.")}</Text>
          <If when={principals() === null}>
            <Text class="text-sm text-muted-foreground">{loading() ? label("正在加载用户…", "Loading users…")
              : label("无法获取用户目录。", "User roster is unavailable.")}</Text>
          </If>
          <If when={principals()?.length === 0}><Text class="text-sm text-muted-foreground">
            {label("用户目录为空。使用 al users create <name> 创建用户。", "The user roster is empty. Use al users create <name> to create a user.")}
          </Text></If>
          <Each of={roster()} key={(user) => user.user_id}>
            {(user) => <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator}
              checked={users().includes(user().user_id)}
              disabled={locked() || (!user().unknown && user().status !== "active" && !users().includes(user().user_id))}
              accessibilityLabel={user().display_name} onChange={({ checked }) => {
                const id = user().user_id;
                users.update((current) => checked ? [...current.filter((value) => value !== id), id] : current.filter((value) => value !== id));
              }}><Text class={user().unknown ? "text-muted-foreground" : "text-foreground"}>{user().unknown
                ? label(`${user().user_id} · 用户目录中无此主体`, `${user().user_id} · Unknown principal`)
                : `${user().display_name} (${user().user_id})${user().status === "active" ? "" : ` · ${user().status}`}`}</Text></Checkbox>}
          </Each>
        </SettingsGroup>
      </View>
    </Scroll>
    <If when={status()}>{(feedback) => <Text class={feedback().error ? "text-destructive" : "text-primary"}>{feedback().message}</Text>}</If>
    <View class="flex-row flex-wrap justify-end gap-2 border-t border-border pt-3">
      <PanelAction tone="primary" busy={props.state.saving()} onPress={() => void save()}
        disabled={props.pending() || locked() || !Object.keys(patch()).length}>
        <Text class="text-primary-foreground">{label("保存智能体设置", "Save Agent settings")}</Text>
      </PanelAction>
      <If when={acknowledged()}>
        <PanelAction disabled={props.pending() || props.state.saving()} onPress={() => void confirmReadBack()}>
          <Text>{label("重试确认智能体设置", "Retry Agent settings confirmation")}</Text>
        </PanelAction>
      </If>
    </View>
  </View>;
}
