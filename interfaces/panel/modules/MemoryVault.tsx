import { cleanup, effect, List, Scroll, signal, Text, untracked, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
type Fact = { id: string; agent_id: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };
type RawRecord = { id: string; agent_id: string; content: string };
type RawPage = { memories: RawRecord[]; total: number };

export function MemoryVault(props: {
  sdk: PanelSdk;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  query: () => string;
  rawQuery: () => { term: string; generation: number } | null;
  raw: () => boolean;
  onChangeCollection: (raw: boolean) => void;
  onSelect: (address: { agent_id: string; node_id: string }, name: string) => void;
}) {
  const agentId = () => props.agentId();
  const page = signal<Page | RawPage | null>(null);
  const rawRecord = signal<RawRecord | null>(null);
  const offset = signal(0);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let request = 0;
  cleanup(() => { request += 1; });
  const current = (generation: number) => props.sdk.active() && request === generation;

  const raw = () => props.raw();
  const pageLimit = () => raw() ? 20 : PAGE_SIZE;
  const records = () => {
    const result = page();
    return result && "memories" in result ? result.memories : [];
  };
  const notes = () => {
    const result = page();
    return result && "facts" in result ? result.facts : [];
  };

  const visibleNotes = () => {
    const term = props.query().trim().toLowerCase();
    return term ? notes().filter((note) => note.content.toLowerCase().includes(term)) : notes();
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
        ? await props.sdk.invoke("memory.search", { ...params, query: props.rawQuery()?.term ?? "" })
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

  let previous: { id: string; raw: boolean; submission: number | undefined } | undefined;
  effect(() => {
    const id = agentId();
    const readingRaw = raw();
    const submission = readingRaw ? props.rawQuery()?.generation : undefined;
    props.refreshGeneration();
    if (!id) return;
    const samePage = previous?.id === id && previous.raw === readingRaw && previous.submission === submission;
    previous = { id, raw: readingRaw, submission };
    untracked(() => void loadPage(id, samePage ? offset() : 0));
  });

  return <View class="flex-1 min-h-0 gap-2">
    <View class="flex-row flex-wrap gap-2">
      <Button disabled={!agentId() || loading() || props.editing()} onPress={() => {
        const id = agentId();
        if (id) void loadPage(id, offset());
      }}><Text>{raw() ? "Refresh records" : "Refresh notes"}</Text></Button>
      <Button disabled={!agentId() || props.editing()} onPress={() => props.onChangeCollection(!raw())}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
    </View>
      <View class="flex-1 min-h-0 gap-2">
        <If when={raw()} else={<List each={visibleNotes()} keyExtractor={(note) => JSON.stringify([note.agent_id, note.id])} class="flex-1"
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
  </View>;
}
