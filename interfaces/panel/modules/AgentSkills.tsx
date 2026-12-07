import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelInput } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Skill = { id: string; name: string; description: string };
type Catalogue = { skills: Skill[]; catalog?: "ready" | "dormant" | "disabled" | "unavailable" };

const catalogueStatus = {
  dormant: "The Skills provider is dormant. Refresh to start it.",
  disabled: "The Skills provider is disabled.",
  unavailable: "The Skills provider is unavailable.",
};

export function AgentSkills(props: { sdk: PanelSdk; agentId: string }) {
  const { sdk, agentId } = props;
  const skills = signal<Skill[] | null>(null);
  const baseline = signal<string[]>([]);
  const disabled = signal<string[]>([]);
  const filter = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const saved = signal(false);
  let operation = 0;
  cleanup(() => { operation++; });

  async function readBlacklist() {
    const detail = (await sdk.invoke("agents.get", { id: agentId })) as {
      definition: { id: string; skills_blacklist?: string[] };
    };
    if (detail.definition.id !== agentId) throw new Error("Agent mismatch");
    const value = detail.definition.skills_blacklist ?? [];
    if (!Array.isArray(value) || value.some((id) => typeof id !== "string")) throw new Error("Invalid skills blacklist");
    return value;
  }

  function showError(cause: unknown, fallback: string) {
    error.set(cause instanceof RpcError && cause.code === -32000
      ? "Agent skill configuration requires administrator permission."
      : fallback);
  }

  async function load(refresh = false) {
    const current = ++operation;
    skills.set(null);
    busy.set(true);
    error.set(null);
    saved.set(false);
    try {
      const query = refresh ? sdk.invoke("skills.refresh", { idempotency_key: newIdempotencyKey() }) : sdk.invoke("skills.status");
      const [catalog, blacklist] = await Promise.all([query as Promise<Catalogue>, readBlacklist()]);
      if (current !== operation || !sdk.active()) return;
      if (catalog.catalog && catalog.catalog !== "ready") {
        error.set(catalogueStatus[catalog.catalog]);
        return;
      }
      if (!Array.isArray(catalog.skills)) throw new Error("Invalid skills catalogue");
      baseline.set(blacklist);
      disabled.set(blacklist);
      skills.set(catalog.skills);
    } catch (cause) {
      if (current === operation && sdk.active()) showError(cause, "Could not load Agent skills.");
    } finally {
      if (current === operation && sdk.active()) busy.set(false);
    }
  }

  function changed() {
    return disabled().length !== baseline().length || disabled().some((id) => !baseline().includes(id));
  }

  function toggle(id: string) {
    if (busy()) return;
    disabled.set(disabled().includes(id) ? disabled().filter((other) => other !== id) : [...disabled(), id]);
    saved.set(false);
  }

  async function save() {
    if (busy() || !changed()) return;
    const current = ++operation;
    const draft = disabled();
    busy.set(true);
    error.set(null);
    saved.set(false);
    try {
      const result = (await sdk.invoke("agents.update", { id: agentId, patch: { skills_blacklist: draft } })) as { success: boolean };
      if (result.success !== true) throw new Error("Save unconfirmed");
      if (current !== operation || !sdk.active()) return;
      const stored = await readBlacklist();
      if (current !== operation || !sdk.active()) return;
      baseline.set(stored);
      disabled.set(stored);
      saved.set(stored.length === draft.length && draft.every((id) => stored.includes(id)));
      if (!saved()) error.set("Reloaded the current Agent configuration.");
    } catch (cause) {
      if (current === operation && sdk.active()) showError(cause, "Could not confirm the saved skill configuration.");
    } finally {
      if (current === operation && sdk.active()) busy.set(false);
    }
  }

  function visibleSkills() {
    const term = filter().trim().toLowerCase();
    return (skills() ?? []).filter((skill) => !term || `${skill.name} ${skill.id}`.toLowerCase().includes(term));
  }

  void load();
  return <View class="flex-1 gap-2">
    <If when={error()}><Text class="text-destructive">{error()}</Text></If>
    <If when={skills() !== null} else={<If when={busy()} else={
      <Button onPress={() => void load(true)}><Text>Refresh skills</Text></Button>
    }><Text class="text-muted-foreground">Loading Agent skills…</Text></If>}>
      <PanelInput value={filter()} onChange={({ value }) => filter.set(value)} placeholder="Find skills" accessibilityLabel="Find Agent skills" />
      <List each={visibleSkills()} class="flex-1" keyExtractor={(skill) => skill.id}
        empty={<Text class="text-muted-foreground">No matching skills</Text>}>
        {(skill) => <View class="flex-row items-center gap-2 border-b border-border px-2 py-3">
          <View class="flex-1 gap-1">
            <Text class="text-foreground">{skill().name || skill().id}</Text>
            <Text class="text-muted-foreground">{skill().description}</Text>
          </View>
          <Button disabled={busy()} onPress={() => toggle(skill().id)}
            accessibilityLabel={`${disabled().includes(skill().id) ? "Allow" : "Disable"} ${skill().name || skill().id}`}>
            <Text>{disabled().includes(skill().id) ? "Disabled" : "Allowed"}</Text>
          </Button>
        </View>}
      </List>
      <View class="flex-row items-center gap-2">
        <Button disabled={busy() || !changed()} onPress={() => void save()}><Text>{busy() ? "Saving…" : "Save skills"}</Text></Button>
        <If when={saved()}><Text class="text-muted-foreground">Agent skill configuration saved.</Text></If>
      </View>
    </If>
  </View>;
}
