import { cleanup, effect, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

const PAGE_SIZE = 30;
type Agent = { id: string; name: string | null; is_default: boolean };
type Fact = { id: string; agent_id: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };

export function MemoryVault(props: {
  sdk: PanelSdk;
  refreshGeneration: () => number;
  editing: () => boolean;
  onSelect: (address: { agent_id: string; node_id: string }, name: string) => void;
  onChangePartition: () => void;
}) {
  const agents = signal<Agent[] | null>(null);
  const agentId = signal<string | null>(null);
  const page = signal<Page | null>(null);
  const offset = signal(0);
  const choosing = signal(false);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let request = 0;
  cleanup(() => { request += 1; });
  const current = (generation: number) => props.sdk.active() && request === generation;

  async function loadPage(id: string, start: number) {
    const generation = ++request;
    loading.set(true);
    error.set(null);
    page.set(null);
    offset.set(start);
    try {
      const reply = await props.sdk.invoke("memory.listFacts", { agent_id: id, offset: start, limit: PAGE_SIZE }) as Page;
      if (!current(generation)) return;
      if (!Array.isArray(reply?.facts) || !Number.isSafeInteger(reply.total) || reply.total < 0) {
        throw new Error("Invalid memory list response.");
      }
      if (start > 0 && start >= reply.total) {
        await loadPage(id, Math.max(0, Math.floor((reply.total - 1) / PAGE_SIZE) * PAGE_SIZE));
        return;
      }
      page.set(reply);
    } catch {
      if (current(generation)) error.set("Unable to read notes.");
    } finally {
      if (current(generation)) loading.set(false);
    }
  }

  function choose(id: string) {
    choosing.set(false);
    if (agentId() === id && page()) return;
    if (agentId() !== id) props.onChangePartition();
    agentId.set(id);
    void loadPage(id, 0);
  }

  async function discover() {
    const generation = ++request;
    loading.set(true);
    error.set(null);
    try {
      const reply = await props.sdk.invoke("agents.list") as { agents?: Agent[] };
      if (!current(generation)) return;
      if (!Array.isArray(reply?.agents)) throw new Error("Invalid Agent list response.");
      agents.set(reply.agents);
      const initial = reply.agents.find((agent) => agent.is_default) ?? reply.agents[0];
      if (initial) choose(initial.id);
    } catch {
      if (current(generation)) error.set("Unable to read Agents.");
    } finally {
      if (current(generation)) loading.set(false);
    }
  }

  let refreshedAt = props.refreshGeneration();
  effect(() => {
    const generation = props.refreshGeneration();
    if (generation === refreshedAt) return;
    refreshedAt = generation;
    const id = agentId();
    if (id) void loadPage(id, offset());
  });
  void discover();

  return <View class="flex-1 min-h-0 gap-2">
    <View class="flex-row flex-wrap gap-2">
      <Button disabled={props.editing() || !agents()?.length} onPress={() => choosing.set(!choosing())}>
        <Text>{agents()?.find((agent) => agent.id === agentId())?.name || agentId() || "Choose Agent"}</Text>
      </Button>
      <Button disabled={loading() || props.editing()} onPress={() => {
        const id = agentId();
        if (id) void loadPage(id, offset());
        else void discover();
      }}><Text>Refresh notes</Text></Button>
    </View>
    <If when={choosing()} else={
      <View class="flex-1 min-h-0 gap-2">
        <List each={page()?.facts ?? []} keyExtractor={(note) => JSON.stringify([note.agent_id, note.id])} class="flex-1"
          empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading notes…" : "No notes")}</Text>}>
          {(note) => <Button class="items-start" disabled={props.editing()} onPress={() => {
            props.onSelect({ agent_id: note().agent_id, node_id: note().id }, note().content);
          }}>
            <Text class="text-foreground">{note().content}</Text>
            <Text class="text-muted-foreground">{note().agent_id} · {note().category}</Text>
          </Button>}
        </List>
        <If when={page()}>{(data) => <View class="flex-row flex-wrap items-center gap-2">
          <Button disabled={offset() === 0 || props.editing()} onPress={() => void loadPage(agentId()!, offset() - PAGE_SIZE)}>
            <Text>Previous notes</Text>
          </Button>
          <Text class="text-muted-foreground">{data().total ? `${offset() + 1}–${offset() + data().facts.length} of ${data().total}` : "0 notes"}</Text>
          <Button disabled={offset() + PAGE_SIZE >= data().total || props.editing()} onPress={() => void loadPage(agentId()!, offset() + PAGE_SIZE)}>
            <Text>Next notes</Text>
          </Button>
        </View>}</If>
      </View>
    }>
      <List each={agents() ?? []} keyExtractor={(agent) => agent.id} class="flex-1">
        {(agent) => <Button onPress={() => choose(agent().id)}><Text>{agent().name || agent().id}</Text></Button>}
      </List>
    </If>
  </View>;
}
