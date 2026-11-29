import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Checkbox, Input, Radio, RadioGroup } from "nsh/base";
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
type Patch = { identity?: { description?: string; emoji?: string }; model?: ModelRef | null; allowed_users?: string[] };

function matchesModel(current: AgentDefinition["model"], requested: ModelRef | null) {
  if (requested === null) return current == null;
  return typeof current === "object" && current !== null
    && current.provider === requested.provider && current.model === requested.model;
}

function sameUsers(left: string[], right: string[]) {
  return left.length === right.length && left.every((user) => right.includes(user));
}

export function AgentSettings(props: { sdk: PanelSdk; definition: AgentDefinition; onClose: () => void }) {
  const { sdk, definition } = props;
  const description = signal(definition.identity?.description ?? "");
  const emoji = signal(definition.identity?.emoji ?? "");
  const selectedModel = signal<ModelRef | null | undefined>(undefined);
  const users = signal(definition.allowed_users ?? []);
  const modelOptions = signal<ModelOption[] | null>(null);
  const principals = signal<Principal[] | null>(null);
  const loading = signal(true);
  const saving = signal(false);
  const stored = signal(false);
  const status = signal<string | null>(null);
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && sdk.active();
  const modelChecked = (model: ModelRef | null) => {
    const current = selectedModel();
    return matchesModel(current === undefined ? definition.model : current ?? undefined, model);
  };

  async function loadOptions() {
    loading.set(true);
    const [catalog, roster] = await Promise.allSettled([
      sdk.invoke("providers.catalog", { view: "configured" }),
      sdk.invoke("users.list"),
    ]);
    if (!active()) return;
    const entries = catalog.status === "fulfilled" ? (catalog.value as { items?: CatalogEntry[] } | null)?.items : undefined;
    modelOptions.set(Array.isArray(entries) ? entries.flatMap((entry) => (entry.roster ?? []).map(({ id }) => ({
      reference: { provider: entry.id, model: id },
      label: `${entry.display_name} / ${id}`,
    }))) : null);
    const available = roster.status === "fulfilled" ? (roster.value as { users?: Principal[] } | null)?.users : undefined;
    principals.set(Array.isArray(available) ? [...available, ...(definition.allowed_users ?? [])
      .filter((id) => !available.some((user) => user.user_id === id))
      .map((id) => ({ user_id: id, display_name: id, status: "unknown" }))] : null);
    loading.set(false);
  }

  function patch(): Patch {
    const changes: Patch = {};
    const identity: NonNullable<Patch["identity"]> = {};
    if (description() !== (definition.identity?.description ?? "")) identity.description = description();
    if (emoji() !== (definition.identity?.emoji ?? "")) identity.emoji = emoji();
    if (Object.keys(identity).length) changes.identity = identity;
    const model = selectedModel();
    if (model !== undefined && !matchesModel(definition.model, model)) changes.model = model;
    if (!sameUsers(users(), definition.allowed_users ?? [])) changes.allowed_users = users();
    return changes;
  }

  async function save() {
    const changes = patch();
    if (saving() || stored() || !Object.keys(changes).length) return;
    saving.set(true);
    status.set(null);
    try {
      const result = await sdk.invoke("agents.update", { id: definition.id, patch: changes }) as {
        success: boolean; allowed_users_applied_live?: boolean;
      };
      if (!active()) return;
      if (result.success !== true) throw new Error("Update unconfirmed");
      stored.set(true);
      const response = await sdk.invoke("agents.get", { id: definition.id }) as { definition?: AgentDefinition };
      if (!active()) return;
      const current = response.definition;
      if (current?.id !== definition.id
        || (changes.identity?.description !== undefined && current.identity?.description !== changes.identity.description)
        || (changes.identity?.emoji !== undefined && current.identity?.emoji !== changes.identity.emoji)
        || (changes.model !== undefined && !matchesModel(current.model, changes.model))
        || (changes.allowed_users && !sameUsers(current.allowed_users ?? [], changes.allowed_users))) {
        throw new Error("Saved settings could not be confirmed");
      }
      const messages = ["Agent settings saved."];
      if (changes.identity || changes.model !== undefined) messages.push("Restart the Gateway to apply identity and model changes.");
      if (changes.allowed_users) messages.push(result.allowed_users_applied_live === true
        ? "Agent access updated for new runs." : "Restart the Gateway to apply Agent access changes.");
      status.set(messages.join(" "));
    } catch (error) {
      if (!active()) return;
      status.set(stored() ? "Agent settings saved. Could not confirm the current values."
        : error instanceof RpcError && error.code === -32000 ? "Agent settings require administrator permission."
        : "Could not save Agent settings.");
    } finally {
      if (active()) saving.set(false);
    }
  }

  const locked = () => saving() || stored();
  void loadOptions();
  return <Scroll class="flex-1" scrollbar>
    <View class="gap-3">
      <Text class="font-semibold text-foreground">Agent settings</Text>
      <Text class="text-foreground">Emoji</Text>
      <Input accessibilityLabel="Agent emoji" value={emoji()} onChange={({ value }) => emoji.set(value)} disabled={locked()} />
      <Text class="text-foreground">Description</Text>
      <Input accessibilityLabel="Agent description" value={description()} onChange={({ value }) => description.set(value)} disabled={locked()} />
      <Text class="font-semibold text-foreground">Primary model</Text>
      <If when={modelOptions()} else={<Text class="text-muted-foreground">{loading() ? "Loading configured models…" : "Configured models are unavailable."}</Text>}>
        {(options) => <RadioGroup accessibilityLabel="Primary model" class="gap-2">
          <Radio checked={modelChecked(null)} accessibilityLabel="System default model" onChange={({ checked }) => { if (checked) selectedModel.set(null); }} disabled={locked()}>
            <Text>System default</Text>
          </Radio>
          <Each of={options()} key={(option) => JSON.stringify(option.reference)}>
            {(option) => <Radio checked={modelChecked(option().reference)} accessibilityLabel={option().label} onChange={({ checked }) => {
              if (checked) selectedModel.set(option().reference);
            }} disabled={locked()}><Text>{option().label}</Text></Radio>}
          </Each>
        </RadioGroup>}
      </If>
      <Text class="font-semibold text-foreground">Who can start runs as this Agent</Text>
      <If when={principals()} else={<Text class="text-muted-foreground">{loading() ? "Loading users…" : "User roster is unavailable."}</Text>}>
        {(roster) => <View class="gap-2">
          <If when={users().length === 0}><Text class="text-muted-foreground">All authenticated users</Text></If>
          <Each of={roster()} key={(user) => user.user_id}>
            {(user) => <Checkbox checked={users().includes(user().user_id)} disabled={locked() ||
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
        <Button onPress={() => void save()} disabled={locked() || !Object.keys(patch()).length}><Text>Save Agent settings</Text></Button>
        <Button onPress={props.onClose} disabled={saving()}><Text>{stored() ? "Done" : "Cancel"}</Text></Button>
      </View>
    </View>
  </Scroll>;
}
