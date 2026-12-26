import type { Translator, MessageRef } from "../i18n";
import { horizontalSizeClass, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelInput, PanelSection, PanelSelect, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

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

const recoveryKinds = [
  ["chat", "普通对话", "Chat"], ["child", "子代理", "Subagent"], ["task", "协调任务", "Task"], ["team", "团队", "Team"],
  ["swarm", "群体协作", "Swarm"], ["workflow", "工作流", "Workflow"], ["wakeup", "计划唤醒", "Wakeup"], ["tool", "独立工具", "Tool"],
] as const;
type RecoveryKind = typeof recoveryKinds[number][0];
type Modes = Partial<Record<RecoveryKind, string>>;

export function recoverySettings(sdk: Pick<PanelSdk, "active" | "invoke">) {
  const modes = signal<Modes | null>(null);
  const changes = signal<Modes>({});
  const status = signal<"idle" | "loading" | "saving" | "saved" | "failed">("idle");
  const enabled = signal(false);
  const busy = () => status() === "loading" || status() === "saving";
  const dirty = () => Object.keys(changes()).length > 0;
  const mode = (kind: RecoveryKind) => changes()[kind] ?? modes()?.[kind] ?? "B";
  function change(kind: RecoveryKind, value: string) {
    if (busy() || !modes() || !["A", "B", "C"].includes(value)) return;
    const next = { ...changes(), [kind]: value };
    if (value === (modes()?.[kind] ?? "B")) delete next[kind];
    changes.set(next);
    status.set("idle");
  }
  async function update(save: boolean) {
    if (!sdk.active() || busy() || (save && (!modes() || !dirty()))) return;
    status.set(save ? "saving" : "loading");
    try {
      if (save) {
        const reply = await sdk.invoke("config.patch", {
          path: "resume", patch: { by_kind: changes() }, idempotency_key: newIdempotencyKey(),
        }) as { success: boolean };
        if (!sdk.active()) return;
        if (!reply?.success) throw new Error();
      }
      const config = await sdk.invoke("config.get", { section: "resume" }) as { enabled: boolean; by_kind: Modes };
      if (!sdk.active()) return;
      if (typeof config?.enabled !== "boolean" || !config.by_kind || typeof config.by_kind !== "object" ||
          recoveryKinds.some(([kind]) => !["A", "B", "C"].includes(config.by_kind[kind] ?? "B") ||
            (save && changes()[kind] && changes()[kind] !== (config.by_kind[kind] ?? "B")))) throw new Error();
      enabled.set(config.enabled);
      modes.set(config.by_kind);
      changes.set({});
      status.set(save ? "saved" : "idle");
    } catch {
      if (sdk.active()) { modes.set(null); status.set("failed"); }
    }
  }
  return { modes, mode, change, dirty, enabled, status, busy, load: () => update(false), save: () => update(true) };
}

export function createAgentSettingsState(props: {
  active: () => boolean;
  sdk: Pick<PanelSdk, "active" | "invoke">;
  definition: AgentDefinition;
  options: ReturnType<typeof createAgentOptions>;
  t: Translator;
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
  const status = signal<{ messages: MessageRef[]; error?: boolean } | null>(null);
  const acknowledged = signal<{ patch: Patch; allowedUsersAppliedLive?: boolean } | null>(null);
  const active = () => props.active() && sdk.active();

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
      const messages: MessageRef[] = [{ key: "agents.panel.settings_agent_settings_saved", args: undefined }];
      if (changes.name !== undefined || changes.identity || changes.model !== undefined) {
        messages.push({ key: "agents.panel.settings_restart_the_gateway_to_apply_identity", args: undefined });
      }
      if (changes.allowed_users) messages.push(receipt.allowedUsersAppliedLive
        ? { key: "agents.panel.settings_agent_access_updated_for_new_runs", args: undefined }
        : { key: "agents.panel.settings_restart_the_gateway_to_apply_agent", args: undefined });
      status.set({ messages });
    } catch {
      if (active()) status.set({ error: true, messages: [{ key: "agents.panel.settings_agent_settings_saved_could_not_confirm", args: undefined }] });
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
      if (active()) status.set({ error: true, messages: [error instanceof RpcError && error.code === -32000
        ? { key: "agents.panel.settings_agent_settings_require_administrator_permission", args: undefined }
        : { key: "agents.panel.settings_could_not_save_agent_settings", args: undefined }] });
    } finally { if (active()) saving.set(false); }
    if (active() && acknowledged()) await confirmReadBack(true);
  }

  const locked = () => saving() || acknowledged() !== null;
  void loadOptions();
  return { recovery: recoverySettings({ active, invoke: (method, params) => sdk.invoke(method, params) }), loadOptions, acceptDefinition, name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, saving, status, acknowledged, patch, save, confirmReadBack, locked };
}

export function AgentSettings(props: {
  state: ReturnType<typeof createAgentSettingsState>;
  pending: () => boolean;
  t: Translator;
}) {
  const { name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, status, acknowledged, patch, save, confirmReadBack, locked } = props.state;
  const modelKey = (reference: ModelRef) => JSON.stringify([reference.provider, reference.model]);
  const defaultModel = () => props.t("agents.panel.settings_inherit_system_default");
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

  const recovery = props.state.recovery;
  const label = (zh: string, en: string) => props.t.locale() === "zh-Hans" ? zh : en;
  void props.state.loadOptions();
  return <View class="flex-1 min-h-0 gap-2">
    <Scroll class="flex-1 min-h-0" scrollbar>
      <View class="gap-3">
      <PanelSection title={props.t("agents.panel.settings_identity")}>
        <Text class="text-sm text-muted-foreground">{props.t("agents.panel.settings_agent_id")}</Text>
        <PanelInput accessibilityLabel={props.t("agents.panel.settings_agent_id")} value={baseline().id} readonly selectTextOnFocus class="font-mono" />
        <View class={horizontalSizeClass() === "compact" ? "gap-2" : "flex-row gap-3"}>
          <View class="min-w-0 flex-1 gap-1">
            <Text class="text-sm text-foreground">{props.t("agents.panel.short_agent_name")}</Text>
            <PanelInput accessibilityLabel={props.t("agents.panel.settings_agent_name")} placeholder={props.t("agents.panel.settings_agent_name")}
              value={name()} onChange={({ value }) => name.set(value)} readonly={locked()} />
          </View>
          <View class="min-w-0 flex-1 gap-1">
            <Text class="text-sm text-foreground">{props.t("agents.panel.settings_emoji")}</Text>
            <PanelInput accessibilityLabel={props.t("agents.panel.settings_agent_emoji")} placeholder="🤖"
              value={emoji()} onChange={({ value }) => emoji.set(value)} readonly={locked()} />
          </View>
        </View>
        <Text class="text-sm text-foreground">{props.t("agents.panel.settings_description")}</Text>
        <PanelInput accessibilityLabel={props.t("agents.panel.settings_agent_description")}
          placeholder={props.t("agents.panel.settings_describe_this_agent_in_a_few")}
          value={description()} onChange={({ value }) => description.set(value)} readonly={locked()}
          class="min-h-16" multiline submitBehavior="newline" autoCorrect={false} autoCapitalize="none" />
      </PanelSection>
        <PanelSection title={props.t("agents.panel.settings_model_configuration")}>
          <Text class="text-sm text-foreground">{props.t("agents.panel.settings_primary_model")}</Text>
          <PanelSelect label={props.t("agents.panel.settings_primary_model")} value={modelValue()}
            placeholder={unavailableModel() && modelValue() !== "legacy" ? unavailableModel()! : defaultModel()}
            items={[{ value: "default", title: defaultModel() },
              ...(modelOptions() ?? []).map((option) => ({ value: modelKey(option.reference), title: option.label }))]}
            disabled={locked()} onChange={(value) => {
              if (value === "default") selectedModel.set(null);
              else {
                const choice = modelOptions()?.find((option) => modelKey(option.reference) === value);
                if (choice) selectedModel.set(choice.reference);
              }
            }} />
          <If when={unavailableModel()}>{(model) => <Text class="text-sm text-muted-foreground">
            {props.t("agents.panel.settings_unavailable_model_model", { model: String(model()) })}
          </Text>}</If>
          <If when={modelOptions() === null}>
            <Text class="text-sm text-muted-foreground">{loading() ? props.t("agents.panel.settings_loading_configured_models")
              : props.t("agents.panel.settings_configured_models_are_unavailable")}</Text>
          </If>
        </PanelSection>
        <PanelSection title={props.t("agents.panel.settings_who_can_start_runs_as_this")}>
          <Text class="text-sm text-muted-foreground">{users().length === 0
            ? props.t("agents.panel.settings_all_authenticated_users")
            : props.t("agents.panel.settings_only_authenticated_users_on_this_list")}</Text>
          <If when={principals() === null}>
            <Text class="text-sm text-muted-foreground">{loading() ? props.t("agents.panel.settings_loading_users")
              : props.t("agents.panel.settings_user_roster_is_unavailable")}</Text>
          </If>
          <If when={principals()?.length === 0}><Text class="text-sm text-muted-foreground">
            {props.t("agents.panel.settings_the_user_roster_is_empty_use")}
          </Text></If>
          <Each of={roster()} key={(user) => user.user_id}>
            {(user) => <View class="flex-row items-center gap-2">
              <PanelCheck label={user().display_name} checked={users().includes(user().user_id)}
                disabled={locked() || (!user().unknown && user().status !== "active" && !users().includes(user().user_id))}
                change={(checked) => {
                  const id = user().user_id;
                  users.update((current) => checked ? [...current.filter((value) => value !== id), id] : current.filter((value) => value !== id));
                }} />
              <Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">{user().unknown
                ? props.t("agents.panel.settings_unknown_principal")
                : `(${user().user_id})${user().status === "active" ? "" : ` · ${user().status}`}`}</Text>
            </View>}
          </Each>
        </PanelSection>
        <PanelSection title={label("全局恢复策略", "Global recovery policy")}>
          <If when={recovery.modes()} else={<PanelAction disabled={recovery.busy()} label={label("读取恢复策略", "Read recovery policy")} onPress={() => void recovery.load()} />}>
            <Text class="text-sm text-muted-foreground">{recovery.enabled() ? label("自动接续已启用", "Automatic continuation is enabled") : label("自动接续已关闭，仍可手动继续", "Automatic continuation is off. Manual continuation remains available.")}</Text>
            <Each of={recoveryKinds}>{kind => <View class="gap-1">
              <Text class="text-sm">{label(kind()[1], kind()[2])}</Text>
              <PanelSelect label={label(kind()[1], kind()[2])} value={recovery.mode(kind()[0])}
                items={[{ value: "A", title: label("A 等待用户", "A Wait for user") }, { value: "B", title: label("B 安全续跑", "B Continue safe steps") },
                  { value: "C", title: label("C 尽量自动，仍需核验", "C Automate with verification") }]}
                disabled={recovery.busy()} onChange={value => { if (value) recovery.change(kind()[0], value); }} />
            </View>}</Each>
            <PanelAction disabled={!recovery.dirty() || recovery.busy() || props.pending()} onPress={() => void recovery.save()} label={label("保存恢复策略", "Save recovery policy")} />
          </If>
          <If when={recovery.status() === "saved"}><PanelStatus message={label("已保存，将在 Core 重启后生效。", "Saved. Takes effect when Core restarts.")} /></If>
          <If when={recovery.status() === "failed"}><PanelStatus error message={label("无法核实策略，请重新读取。", "Unable to verify the policy. Read it again.")} /></If>
        </PanelSection>
      </View>
    </Scroll>
    <If when={status()}>{(feedback) => <PanelStatus error={feedback().error} message={feedback().messages.map(message => props.t(message)).join(" ")} />}</If>
    <View class="flex-row flex-wrap justify-end gap-2 border-t border-border pt-3">
      <PanelAction tone="primary" busy={props.state.saving()} onPress={() => void save()}
        disabled={props.pending() || locked() || !Object.keys(patch()).length}
        label={props.t("agents.panel.settings_save_agent_settings")} />
      <If when={acknowledged()}>
        <PanelAction disabled={props.pending() || props.state.saving()} onPress={() => void confirmReadBack()}
          label={props.t("agents.panel.settings_retry_agent_settings_confirmation")} />
      </If>
    </View>
  </View>;
}
