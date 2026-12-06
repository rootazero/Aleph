import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";

const archetypes = ["assistant", "expert", "companion", "maker"] as const;
type Archetype = (typeof archetypes)[number];
type Agent = { id: string; name: string | null; description: string | null; model: string | null; is_default: boolean };
type Action = "create" | "rename" | "delete";
export type AgentMutation = { action: Action | "default"; id: string; name?: string; archetype?: Archetype };
type ManageAction = "create" | "delete";

export function AgentManage(props: { agent?: Agent; action?: ManageAction; pending: () => boolean; mutate: (request: AgentMutation) => Promise<boolean> }) {
  const action = signal<Action | null>(null);
  const id = signal("");
  const name = signal(props.agent?.name ?? "");
  const archetype = signal<Archetype>("assistant");
  const busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  function open(next: Action) {
    if (busy() || props.pending()) return;
    id.set("");
    name.set(props.agent?.name ?? "");
    archetype.set("assistant");
    action.set(next);
  }

  async function submit() {
    const current = action();
    if (busy() || props.pending() || current === null) return;
    const agentId = props.agent?.id ?? id().trim();
    if (!agentId || (current === "rename" && !name().trim())) return;
    busy.set(true);
    try {
      const confirmed = await props.mutate({ action: current, id: agentId, name: name().trim(), archetype: archetype() });
      if (mounted && confirmed) action.set(null);
    } finally {
      if (mounted) busy.set(false);
    }
  }

  const createTrigger = props.action === "create";
  const deleteTrigger = props.action === "delete";
  const inlineRename = !props.action && props.agent !== undefined;
  return <View class="gap-2">
    <If when={createTrigger}><Button disabled={props.pending()} onPress={() => open("create")}><Text>New Agent</Text></Button></If>
    <If when={deleteTrigger}><Button disabled={props.pending()} onPress={() => open("delete")}><Text>Delete Agent</Text></Button></If>
    <If when={inlineRename}><Button disabled={props.pending()} onPress={() => open("rename")}><Text>Rename Agent</Text></Button></If>
    <If when={action() !== null}><View class="gap-2 rounded-(--radius) border border-border p-3">
      <If when={action() === "create"}>
        <Input value={id()} onChange={({ value }) => id.set(value)} readonly={props.pending() || busy()} accessibilityLabel="New Agent ID" placeholder="Agent ID" />
        <View class="flex-row flex-wrap gap-2">{archetypes.map((kind) => <Button disabled={props.pending() || busy() || archetype() === kind} onPress={() => archetype.set(kind)}><Text>{kind}</Text></Button>)}</View>
        <Input value={name()} onChange={({ value }) => name.set(value)} readonly={props.pending() || busy()} accessibilityLabel="Agent name" placeholder="Agent name" />
        <View class="flex-row gap-2">
          <Button disabled={props.pending() || busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={props.pending() || busy() || !id().trim()} onPress={() => void submit()}><Text>{busy() ? "Creating…" : "Create Agent"}</Text></Button>
        </View>
      </If>
      <If when={action() === "rename"}>
        <Input value={name()} onChange={({ value }) => name.set(value)} readonly={props.pending() || busy()} accessibilityLabel="Agent name" placeholder="Agent name" />
        <View class="flex-row gap-2">
          <Button disabled={props.pending() || busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={props.pending() || busy() || !name().trim()} onPress={() => void submit()}><Text>{busy() ? "Saving…" : "Save Agent"}</Text></Button>
        </View>
      </If>
      <If when={action() === "delete"}>
        <Text>Delete {props.agent?.name || props.agent?.id} and move its workspace to trash?</Text>
        <View class="flex-row gap-2">
          <Button disabled={props.pending() || busy()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={props.pending() || busy()} onPress={() => void submit()}><Text>{busy() ? "Deleting…" : "Confirm deletion"}</Text></Button>
        </View>
      </If>
    </View></If>
  </View>;
}
