import { cleanup, effect, List, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
type Agent = { id: string; name: string | null; is_default: boolean };
type Fact = { id: string; agent_id: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };
type RawRecord = { id: string; agent_id: string; content: string };
type RawPage = { memories: RawRecord[]; total: number };
type Collection = "notes" | "raw";

export function MemoryVault(props: {
  sdk: PanelSdk;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  onChangeAgent: (id: string) => void;
  onSelect: (address: { agent_id: string; node_id: string }, name: string) => void;
  onChangePartition: () => void;
}) {
  const agents = signal<Agent[] | null>(null);
  const agentId = () => {
    const id = props.agentId();
    return agents()?.some((agent) => agent.id === id) ? id : null;
  };
  const page = signal<Page | RawPage | null>(null);
  const collection = signal<Collection>("notes");
  const rawRecord = signal<RawRecord | null>(null);
  const draftQuery = signal("");
  const appliedQuery = signal("");
  const offset = signal(0);
  const choosing = signal(false);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let request = 0;
  cleanup(() => { request += 1; });
  const current = (generation: number) => props.sdk.active() && request === generation;

  const raw = () => collection() === "raw";
  const pageLimit = () => raw() ? 20 : PAGE_SIZE;
  const records = () => {
    const result = page();
    return result && "memories" in result ? result.memories : [];
  };
  const notes = () => {
    const result = page();
    return result && "facts" in result ? result.facts : [];
  };

  async function loadPage(id: string, start: number) {
    const generation = ++request;
    const readingRaw = raw();
    const limit = pageLimit();
    loading.set(true);
    error.set(null);
    page.set(null);
    rawRecord.set(null);
    offset.set(start);
    try {
      const params = { agent_id: id, offset: start, limit };
      const reply = (readingRaw
        ? await props.sdk.invoke("memory.search", { ...params, query: appliedQuery() })
        : await props.sdk.invoke("memory.listFacts", params)) as Page | RawPage;
      if (!current(generation)) return;
      const rows = readingRaw ? (reply as RawPage)?.memories : (reply as Page)?.facts;
      if (!Array.isArray(rows) || !Number.isSafeInteger(reply.total) || reply.total < 0) {
        throw new Error("Invalid memory list response.");
      }
      if (start > 0 && start >= reply.total) {
        await loadPage(id, Math.max(0, Math.floor((reply.total - 1) / limit) * limit));
        return;
      }
      page.set(reply);
    } catch {
      if (current(generation)) error.set(readingRaw ? "Unable to read raw records." : "Unable to read notes.");
    } finally {
      if (current(generation)) loading.set(false);
    }
  }

  function choose(id: string) {
    choosing.set(false);
    if (agentId() === id && page()) return;
    if (props.agentId() !== id) props.onChangeAgent(id);
    void loadPage(id, 0);
  }

  function changeCollection(next: Collection) {
    const id = agentId();
    if (!id || collection() === next) return;
    props.onChangePartition();
    choosing.set(false);
    collection.set(next);
    void loadPage(id, 0);
  }

  function searchRecords() {
    const id = agentId();
    if (!id || loading()) return;
    appliedQuery.set(draftQuery().trim());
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
      const initial = reply.agents.find((agent) => agent.id === props.agentId())
        ?? reply.agents.find((agent) => agent.is_default) ?? reply.agents[0];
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
      }}><Text>{raw() ? "Refresh records" : "Refresh notes"}</Text></Button>
      <Button disabled={!agentId() || props.editing()} onPress={() => changeCollection(raw() ? "notes" : "raw")}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
    </View>
    <If when={raw() && !choosing()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Input class="flex-1 rounded-(--radius) border border-input px-3 py-2 text-foreground"
          placeholder="Search raw records" value={draftQuery()} onChange={({ value }) => draftQuery.set(value)}
          onSubmit={searchRecords} />
        <Button disabled={loading()} onPress={searchRecords}><Text>Search records</Text></Button>
      </View>
    </If>
    <If when={choosing()} else={
      <View class="flex-1 min-h-0 gap-2">
        <If when={raw()} else={<List each={notes()} keyExtractor={(note) => JSON.stringify([note.agent_id, note.id])} class="flex-1"
          empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading notes…" : "No notes")}</Text>}>
          {(note) => <Button class="items-start" disabled={props.editing()} onPress={() => {
            props.onSelect({ agent_id: note().agent_id, node_id: note().id }, note().content);
          }}>
            <Text class="text-foreground">{note().content}</Text>
            <Text class="text-muted-foreground">{note().agent_id} · {note().category}</Text>
          </Button>}
        </List>}>
          <View class="flex-1 min-h-0 gap-2">
            <List each={records()} keyExtractor={(record) => record.id} class="flex-1"
              empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading records…" : "No records")}</Text>}>
              {(record) => <Button class="items-start" onPress={() => rawRecord.set(record())}>
                <Text class="text-foreground">{record().content.slice(0, 120)}</Text>
                <Text class="text-muted-foreground">{record().agent_id}</Text>
              </Button>}
            </List>
            <If when={rawRecord()}>{(record) => <Scroll class="flex-1">
              <Text class="text-foreground">{record().content}</Text>
              <Each of={[record()]} key={(row) => JSON.stringify([row.agent_id, row.id])}>
                {(row) => <MemoryProvenance sdk={props.sdk} kind="raw" agentId={row().agent_id} target={row().id} />}
              </Each>
            </Scroll>}</If>
          </View>
        </If>
        <If when={page()}>{(data) => <View class="flex-row flex-wrap items-center gap-2">
          <Button disabled={offset() === 0 || props.editing()} onPress={() => void loadPage(agentId()!, offset() - pageLimit())}>
            <Text>{raw() ? "Previous records" : "Previous notes"}</Text>
          </Button>
          <Text class="text-muted-foreground">{data().total
            ? `${offset() + 1}–${offset() + (raw() ? records().length : notes().length)} of ${data().total}`
            : raw() ? "0 records" : "0 notes"}</Text>
          <Button disabled={offset() + pageLimit() >= data().total || props.editing()}
            onPress={() => void loadPage(agentId()!, offset() + pageLimit())}>
            <Text>{raw() ? "Next records" : "Next notes"}</Text>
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
