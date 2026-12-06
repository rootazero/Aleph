import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

const archetypes = ["assistant", "expert", "companion", "maker"] as const;
type Archetype = (typeof archetypes)[number];
type Agent = { id: string; name: string | null; description: string | null; model: string | null; is_default: boolean };
type Action = "create" | "rename" | "delete";
type ManageAction = "create" | "delete";

export function AgentManage(props: { sdk: PanelSdk; agent?: Agent; action?: ManageAction; onChanged: (roster: Agent[], selectedId?: string) => void }) {
  const { sdk, onChanged } = props;
  const action = signal<Action | null>(null);
  const id = signal("");
  const name = signal(props.agent?.name ?? "");
  const archetype = signal<Archetype>("assistant");
  const busy = signal(false);
  const error = signal<string | null>(null);
  let mounted = true;
  cleanup(() => { mounted = false; });

  function open(next: Action) {
    if (busy()) return;
    id.set("");
    name.set(props.agent?.name ?? "");
    archetype.set("assistant");
    error.set(null);
    action.set(next);
  }

  async function submit() {
    const current = action();
    if (busy() || current === null) return;
    const agentId = props.agent?.id ?? id().trim();
    if (!agentId || (current === "rename" && !name().trim())) return;
    const request = {
      create: { method: "agents.create", params: { id: agentId, name: name().trim() || null, archetype: archetype() } },
      rename: { method: "agents.update", params: { id: agentId, patch: { name: name().trim() } } },
      delete: { method: "agents.delete", params: { id: agentId } },
    }[current];
    busy.set(true);
    error.set(null);
    try {
      const result = (await sdk.invoke(request.method, request.params)) as { success?: boolean; id?: string };
      if (result.success !== true || (current === "create" && result.id !== agentId)) throw new Error("Agent change unconfirmed");
      const roster = await sdk.invoke("agents.list") as { agents?: Agent[] };
      if (!sdk.active() || !mounted) return;
      const verified = Array.isArray(roster.agents) ? roster.agents.find((item) => item.id === agentId) : undefined;
      if (!Array.isArray(roster.agents) || (current === "delete" ? Boolean(verified) : !verified)) throw new Error("Agent change not in verified roster");
      if (current === "rename" && verified?.name !== name().trim()) throw new Error("Agent rename unconfirmed");
      if (mounted) action.set(null);
      onChanged(roster.agents!, current === "delete" ? undefined : agentId);
    } catch (cause) {
      if (mounted && sdk.active()) {
        error.set(cause instanceof RpcError && cause.code === -32000
          ? "Agent management requires administrator permission."
          : "Could not confirm the Agent change. Refresh the directory before retrying.");
      }
    } finally {
      if (mounted && sdk.active()) busy.set(false);
    }
  }

  const createTrigger = props.action === "create";
  const deleteTrigger = props.action === "delete";
  const inlineRename = !props.action && props.agent !== undefined;
  return <View class="gap-2">
    <If when={createTrigger}><Button onPress={() => open("create")}><Text>New Agent</Text></Button></If>
    <If when={deleteTrigger}><Button onPress={() => open("delete")}><Text>Delete Agent</Text></Button></If>
    <If when={inlineRename}><Button onPress={() => open("rename")}><Text>Rename Agent</Text></Button></If>
    <If when={action() !== null}><View class="gap-2 rounded-(--radius) border border-border p-3">
      <If when={action() === "create"}>
        <Input value={id()} onChange={({ value }) => id.set(value)} readonly={busy()} accessibilityLabel="New Agent ID" placeholder="Agent ID" />
        <View class="flex-row flex-wrap gap-2">{archetypes.map((kind) => <Button disabled={busy() || archetype() === kind} onPress={() => archetype.set(kind)}><Text>{kind}</Text></Button>)}</View>
        <Input value={name()} onChange={({ value }) => name.set(value)} readonly={busy()} accessibilityLabel="Agent name" placeholder="Agent name" />
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <View class="flex-row gap-2">
          <Button disabled={busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={busy() || !id().trim()} onPress={() => void submit()}><Text>{busy() ? "Creating…" : "Create Agent"}</Text></Button>
        </View>
      </If>
      <If when={action() === "rename"}>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <Input value={name()} onChange={({ value }) => name.set(value)} readonly={busy()} accessibilityLabel="Agent name" placeholder="Agent name" />
        <View class="flex-row gap-2">
          <Button disabled={busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={busy() || !name().trim()} onPress={() => void submit()}><Text>{busy() ? "Saving…" : "Save Agent"}</Text></Button>
        </View>
      </If>
      <If when={action() === "delete"}>
        <Text>Delete {props.agent?.name || props.agent?.id} and move its workspace to trash?</Text>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <View class="flex-row gap-2">
          <Button disabled={busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={busy()} onPress={() => void submit()}><Text>{busy() ? "Deleting…" : "Confirm deletion"}</Text></Button>
        </View>
      </If>
    </View></If>
  </View>;
}
