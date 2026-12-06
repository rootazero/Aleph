import { Scroll, signal, Text, View } from "nsh";
import { Button, Checkbox, Input, Radio, RadioGroup } from "nsh/base";
import { PANEL_CONTROL, PANEL_FIELD } from "../shell/panelLook";
import { modelSettingsCheck, modelSettingsIndicator, modelSettingsSave } from "../shell/ModelSettingsLayout";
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
  const status = signal<string | null>(null);
  const acknowledged = signal<{ patch: Patch; allowedUsersAppliedLive?: boolean } | null>(null);
  const active = () => props.active() && sdk.active();
  const modelChecked = (model: ModelRef | null) => {
    const current = selectedModel();
    return matchesModel(current === undefined ? baseline().model : current ?? undefined, model);
  };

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
      const messages = ["Agent settings saved."];
      if (changes.identity || changes.model !== undefined) messages.push("Restart the Gateway to apply identity and model changes.");
      if (changes.allowed_users) messages.push(receipt.allowedUsersAppliedLive ? "Agent access updated for new runs." : "Restart the Gateway to apply Agent access changes.");
      status.set(messages.join(" "));
    } catch {
      if (active()) status.set("Agent settings saved. Could not confirm the current values.");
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
      if (active()) status.set(error instanceof RpcError && error.code === -32000 ? "Agent settings require administrator permission." : "Could not save Agent settings.");
    } finally { if (active()) saving.set(false); }
    if (active() && acknowledged()) await confirmReadBack(true);
  }

  const locked = () => saving() || acknowledged() !== null;
  void loadOptions();
  return { loadOptions, acceptDefinition, name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, saving, status, acknowledged, modelChecked, patch, save, confirmReadBack, locked };
}

export function AgentSettings(props: { state: ReturnType<typeof createAgentSettingsState>; pending: () => boolean }) {
  const { name, description, emoji, baseline, users, selectedModel, modelOptions, principals, loading, status, acknowledged, modelChecked, patch, save, confirmReadBack, locked } = props.state;
  void props.state.loadOptions();
  return <Scroll class="flex-1" scrollbar>
    <View class="gap-3">
      <Text class="font-semibold text-foreground">Agent settings</Text>
      <Text class="text-foreground">Agent name</Text>
      <Input class={PANEL_FIELD} accessibilityLabel="Agent name" value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
      <Text class="text-foreground">Emoji</Text>
      <Input class={PANEL_FIELD} accessibilityLabel="Agent emoji" value={emoji()} onChange={({ value }) => emoji.set(value)} disabled={locked()} />
      <Text class="text-foreground">Description</Text>
      <Input class={PANEL_FIELD} accessibilityLabel="Agent description" value={description()} onChange={({ value }) => description.set(value)} disabled={locked()} />
      <Text class="font-semibold text-foreground">Primary model</Text>
      <If when={baseline().model && !modelOptions()?.some((option) => matchesModel(baseline().model, option.reference))}>
        <Text class="text-muted-foreground">Unavailable model: {typeof baseline().model === "string" ? baseline().model as string : `${(baseline().model as ModelRef)?.provider} / ${(baseline().model as ModelRef)?.model}`}</Text>
      </If>
      <If when={modelOptions()} else={<Text class="text-muted-foreground">{loading() ? "Loading configured models…" : "Configured models are unavailable."}</Text>}>
        {(options) => <RadioGroup accessibilityLabel="Primary model" class="gap-2">
          <Radio class={`${PANEL_CONTROL} flex-row items-center gap-2 checked:border-primary checked:bg-accent`} checked={modelChecked(null)} accessibilityLabel="System default model" onChange={({ checked }) => { if (checked) selectedModel.set(null); }} disabled={locked()}>
            <Text>System default</Text>
          </Radio>
          <Each of={options()} key={(option) => JSON.stringify(option.reference)}>
            {(option) => <Radio class={`${PANEL_CONTROL} flex-row items-center gap-2 checked:border-primary checked:bg-accent`} checked={modelChecked(option().reference)} accessibilityLabel={option().label} onChange={({ checked }) => {
              if (checked) selectedModel.set(option().reference);
            }} disabled={locked()}><Text>{option().label}</Text></Radio>}
          </Each>
        </RadioGroup>}
      </If>
      <Text class="font-semibold text-foreground">Who can start runs as this Agent</Text>
      <If when={principals()} else={<Text class="text-muted-foreground">{loading() ? "Loading users…" : "User roster is unavailable."}</Text>}>
        {(roster) => <View class="gap-2">
          <If when={users().length === 0}><Text class="text-muted-foreground">All authenticated users</Text></If>
          <Each of={[...roster(), ...[...new Set([...(baseline().allowed_users ?? []), ...users()])]
            .filter((id) => !roster().some((user) => user.user_id === id))
            .map((id) => ({ user_id: id, display_name: id, status: "unknown" }))]} key={(user) => user.user_id}>
            {(user) => <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={users().includes(user().user_id)} disabled={locked() ||
              (user().status !== "active" && !users().includes(user().user_id))}
              accessibilityLabel={user().display_name} onChange={({ checked }) => {
                const id = user().user_id;
                users.update((current) => checked ? [...current.filter((value) => value !== id), id] : current.filter((value) => value !== id));
              }}><Text>{user().display_name}{user().status === "active" ? "" : ` (${user().status})`}</Text></Checkbox>}
          </Each>
        </View>}
      </If>
      <If when={status()}><Text class="text-foreground">{status()}</Text></If>
      <View class="flex-row gap-2">
        <Button class={modelSettingsSave} onPress={() => void save()} disabled={props.pending() || locked() || !Object.keys(patch()).length}><Text class="text-primary-foreground">Save Agent settings</Text></Button>
        <If when={acknowledged()}><Button class={PANEL_CONTROL} accessibilityLabel="Retry Agent settings confirmation" disabled={props.pending() || props.state.saving()} onPress={() => void confirmReadBack()}><Text>Retry Agent settings confirmation</Text></Button></If>
      </View>
    </View>
  </Scroll>;
}
