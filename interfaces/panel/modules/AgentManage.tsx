import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

const archetypes = ["assistant", "expert", "companion", "maker"] as const;
type Archetype = (typeof archetypes)[number];
type Agent = { id: string; name?: string | null; is_default: boolean };
type Action = "create" | "rename" | "default" | "delete";

export function AgentManage(props: { sdk: PanelSdk; agent?: Agent; onChanged: () => void }) {
  const { sdk, agent, onChanged } = props;
  const action = signal<Action | null>(null);
  const id = signal("");
  const name = signal(agent?.name ?? "");
  const archetype = signal<Archetype>("assistant");
  const busy = signal(false);
  const error = signal<string | null>(null);
  let mounted = true;
  cleanup(() => { mounted = false; });

  function open(next: Action) {
    if (busy()) return;
    id.set("");
    name.set(agent?.name ?? "");
    archetype.set("assistant");
    error.set(null);
    action.set(next);
  }

  async function submit() {
    const current = action();
    if (busy() || current === null) return;
    const agentId = agent?.id ?? id().trim();
    if (!agentId || (current === "rename" && !name().trim())) return;
    const request = {
      create: { method: "agents.create", params: { id: agentId, name: name().trim() || null, archetype: archetype() } },
      rename: { method: "agents.update", params: { id: agentId, patch: { name: name().trim() } } },
      default: { method: "agents.set_default", params: { id: agentId } },
      delete: { method: "agents.delete", params: { id: agentId } },
    }[current];
    busy.set(true);
    error.set(null);
    try {
      const result = (await sdk.invoke(request.method, request.params)) as { success?: boolean; id?: string };
      if (result.success !== true || (current === "create" && result.id !== agentId)) throw new Error("Agent change unconfirmed");
      if (!sdk.active()) return;
      if (mounted) action.set(null);
      onChanged();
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

  return <View class="gap-2">
    <If when={action() === null} else={<View class="gap-2 rounded-(--radius) border border-border p-3">
      <If when={action() === "create"}>
        <Input value={id()} onChange={({ value }) => id.set(value)} readonly={busy()}
          accessibilityLabel="New Agent ID" placeholder="Agent ID" />
        <View class="flex-row flex-wrap gap-2">
          {archetypes.map((kind) => <Button disabled={busy() || archetype() === kind} onPress={() => archetype.set(kind)}>
            <Text>{kind}</Text>
          </Button>)}
        </View>
      </If>
      <If when={action() === "create" || action() === "rename"}>
        <Input value={name()} onChange={({ value }) => name.set(value)} readonly={busy()}
          accessibilityLabel="Agent name" placeholder="Agent name" />
      </If>
      <If when={action() === "default"}><Text>Set {agent?.name || agent?.id} as the default Agent?</Text></If>
      <If when={action() === "delete"}><Text>Delete {agent?.name || agent?.id} and move its workspace to trash?</Text></If>
      <If when={error()}><Text class="text-destructive">{error()}</Text></If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
        <Button disabled={busy() || (action() === "create" && !id().trim()) || (action() === "rename" && !name().trim())}
          onPress={() => void submit()}>
          <Text>{busy() ? "Saving…" : action() === "delete" ? "Confirm deletion" : action() === "create" ? "Create Agent" : "Save Agent"}</Text>
        </Button>
      </View>
    </View>}>
      <If when={agent !== undefined} else={<Button onPress={() => open("create")}><Text>New Agent</Text></Button>}>
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={() => open("rename")}><Text>Rename Agent</Text></Button>
          <If when={!agent?.is_default}>
            <Button onPress={() => open("default")}><Text>Set default</Text></Button>
            <Button onPress={() => open("delete")}><Text>Delete Agent</Text></Button>
          </If>
        </View>
      </If>
    </If>
  </View>;
}
