import { cleanup, effect, List, Scroll, signal, Text, untracked, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import type { NoteRow } from "./MemoryNebula";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
type Fact = { id: string; agent_id?: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };
type RawRecord = { id: string; agent_id: string; content: string };
type RawPage = { memories: RawRecord[]; total: number };
type MemoryStats = { totalFacts: number; totalMemories: number };
type VaultFacet = "all" | "facts" | "feedback" | "lessons";
const FACETS: { id: VaultFacet; label: string }[] = [
  { id: "all", label: "All notes" },
  { id: "facts", label: "Facts" },
  { id: "feedback", label: "Feedback" },
  { id: "lessons", label: "Lessons" },
];

function noteFacet(note: Fact): VaultFacet {
  if (note.category === "feedback") return "feedback";
  if (note.category === "goal-lessons") return "lessons";
  return "facts";
}

export function MemoryVault(props: {
  sdk: PanelSdk;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  query: () => string;
  rawQuery: () => { term: string; generation: number } | null;
  raw: () => boolean;
  searchHits: () => NoteRow[] | null;
  onClearSearch: () => void;
  onChangeCollection: (raw: boolean) => void;
  onSelect: (address: { agent_id: string; node_id: string }, name: string) => void;
}) {
  const agentId = () => props.agentId();
  const page = signal<Page | RawPage | null>(null);
  const facet = signal<VaultFacet>("all");
  const stats = signal<MemoryStats | null>(null);
  const hitOffset = signal(0);
  const rawRecord = signal<RawRecord | null>(null);
  const offset = signal(0);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let request = 0;
  let statsRequest = 0;
  cleanup(() => { request += 1; statsRequest += 1; });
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

  const searchHits = () => !raw() ? props.searchHits() : null;
  effect(() => { searchHits(); hitOffset.set(0); });
  const visibleNotes = (): Fact[] => {
    const hits = searchHits();
    if (hits) return hits.slice(hitOffset(), hitOffset() + PAGE_SIZE)
      .map((note) => ({ ...note, content: note.name }));
    const term = props.query().trim().toLowerCase();
    const filter = facet();
    return notes().filter((note) => (filter === "all" || noteFacet(note) === filter) &&
      (!term || note.content.toLowerCase().includes(term)));
  };

  async function loadStats(id: string) {
    const generation = ++statsRequest;
    stats.set(null);
    try {
      const result = await props.sdk.invoke("memory.stats", { agent_id: id }) as MemoryStats;
      if (generation !== statsRequest || !props.sdk.active()) return;
      if (Number.isSafeInteger(result.totalFacts) && Number.isSafeInteger(result.totalMemories)) {
        stats.set(result);
      }
    } catch {
      // The server pager remains available when scoped statistics cannot be read.
    }
  }

  effect(() => {
    const id = agentId();
    props.refreshGeneration();
    if (id) untracked(() => void loadStats(id));
  });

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
    <If when={stats()}>{(totals) => <Text class="text-muted-foreground">
      {`${totals().totalFacts} notes · ${totals().totalMemories} raw records`}
    </Text>}</If>
    <View class="flex-row flex-wrap gap-2">
      <Button disabled={!agentId() || loading() || props.editing()} onPress={() => {
        const id = agentId();
        if (id) {
          void loadPage(id, offset());
          void loadStats(id);
        }
      }}><Text>{raw() ? "Refresh records" : "Refresh notes"}</Text></Button>
      <Button disabled={!agentId() || props.editing()} onPress={() => props.onChangeCollection(!raw())}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
    </View>
    <If when={!raw()}>
      <View class="flex-row flex-wrap gap-1">
        <Each of={FACETS} key={(item) => item.id}>{(item) => <Button accessibilityLabel={item().label}
          selected={!searchHits() && facet() === item().id} disabled={props.editing()} onPress={() => {
            facet.set(item().id);
            props.onClearSearch();
          }}><Text>{item().label}</Text></Button>}</Each>
      </View>
    </If>
      <View class="flex-1 min-h-0 gap-2">
        <If when={raw()} else={<List each={visibleNotes()} keyExtractor={(note) => JSON.stringify([note.agent_id ?? null, note.id])} class="flex-1"
          empty={<Text class="text-muted-foreground">{searchHits() ? "No matching notes" : error() ?? (loading() ? "Loading notes…" : "No notes")}</Text>}>
          {(note) => <If when={note().agent_id} else={<Text class="py-2 text-muted-foreground">{note().content}</Text>}>
            {(owner) => <Button class="items-start" disabled={props.editing()} onPress={() => {
              props.onSelect({ agent_id: owner(), node_id: note().id }, note().content);
            }}>
              <Text class="text-foreground">{note().content}</Text>
              <Text class="text-muted-foreground">{owner()} · {note().category}</Text>
            </Button>}
          </If>}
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
        <If when={searchHits()} else={<If when={page()}>{(data) => <View class="flex-row flex-wrap items-center gap-2">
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
        </View>}</If>}>
          {(results) => <View class="flex-row flex-wrap items-center gap-2">
            <If when={results().length > PAGE_SIZE}>
              <Button disabled={hitOffset() === 0 || props.editing()} onPress={() => hitOffset.update((start) => start - PAGE_SIZE)}>
                <Text>Previous matches</Text>
              </Button>
            </If>
            <Text class="text-muted-foreground">{results().length > PAGE_SIZE
              ? `${hitOffset() + 1}–${Math.min(hitOffset() + PAGE_SIZE, results().length)} of ${results().length} matches`
              : `${results().length} matches`}</Text>
            <If when={results().length > PAGE_SIZE}>
              <Button disabled={hitOffset() + PAGE_SIZE >= results().length || props.editing()}
                onPress={() => hitOffset.update((start) => start + PAGE_SIZE)}><Text>Next matches</Text></Button>
            </If>
          </View>}
        </If>
      </View>
  </View>;
}
