import { cleanup, effect, List, Scroll, signal, Text, untracked, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";
import { saveMemoryExport } from "./MemoryExport";
import type { NoteRow } from "./MemoryNebula";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
const MARKDOWN_EXPORT_MAX = 50;
type Fact = { id: string; agent_id?: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };
type RawRecord = { id: string; agent_id: string; content: string; timestamp?: number; session_id?: string };
type RawPage = { memories: RawRecord[]; total: number };
type NoteAddress = { agent_id: string; node_id: string };
type BatchRow = RawRecord & { key: string; revision?: string };
type BatchFailure = { row: BatchRow; message: string; retry: boolean };

function newBatch() {
  return {
    selecting: signal(false), selection: signal<BatchRow[]>([]), busy: signal(false),
    message: signal(""), failures: signal<BatchFailure[]>([]), deleted: signal<BatchRow[]>([]), refresh: signal(0),
    exportMessage: signal(""),
  };
}

export function createMemoryBatchScopes() {
  const scopes = new Map<string, ReturnType<typeof newBatch>>();
  return (agent: string | null, raw: boolean) => {
    const key = JSON.stringify([agent, raw]);
    let state = scopes.get(key);
    if (!state) {
      state = newBatch();
      scopes.set(key, state);
    }
    return state;
  };
}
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
  chinese: () => boolean;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  query: () => string;
  rawQuery: () => { term: string; generation: number } | null;
  raw: () => boolean;
  searchHits: () => NoteRow[] | null;
  onClearSearch: () => void;
  onChangeCollection: (raw: boolean) => void;
  onSelect: (address: NoteAddress, name: string) => void;
  canDeleteNote: () => boolean;
  canDeleteRaw: () => boolean;
  onDeleteSettled: (agent: string | null, deleted: NoteAddress[]) => void;
  batchScope: ReturnType<typeof createMemoryBatchScopes>;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const agentId = () => props.agentId();
  const page = signal<Page | RawPage | null>(null);
  const facet = signal<VaultFacet>("all");
  const stats = signal<MemoryStats | null>(null);
  const hitOffset = signal(0);
  const rawRecord = signal<RawRecord | null>(null);
  const offset = signal(0);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const confirming = signal(false);
  let batchScope = 0;
  let request = 0;
  let statsRequest = 0;
  cleanup(() => { request += 1; statsRequest += 1; batchScope += 1; });
  const current = (generation: number) => props.sdk.active() && request === generation;

  const raw = () => props.raw();
  const canDelete = () => raw() ? props.canDeleteRaw() : props.canDeleteNote();
  const connected = () => props.sdk.connection().state === "connected";
  const rowKey = (row: { id: string; agent_id?: string }) => JSON.stringify([row.agent_id ?? null, row.id]);
  const batchAddress = (row: BatchRow): NoteAddress => ({ agent_id: row.agent_id, node_id: row.id });

  const batchState = () => props.batchScope(agentId(), raw());
  const selection = () => batchState().selection();
  const selecting = () => batchState().selecting();
  const busy = () => batchState().busy();
  const failures = () => batchState().failures();
  const deletedRows = () => batchState().deleted();
  const batchMessage = () => batchState().message();

  function clearBatch() {
    const state = batchState();
    state.selecting.set(false);
    state.selection.set([]);
    state.failures.set([]);
    state.deleted.set([]);
    state.message.set("");
    state.exportMessage.set("");
    confirming.set(false);
  }

  effect(() => {
    agentId();
    raw();
    batchScope += 1;
    confirming.set(false);
  });

  function isSelected(row: Fact | RawRecord) {
    const key = rowKey(row);
    return selection().some((item) => rowKey(item) === key);
  }

  function toggleRow(row: Fact | RawRecord) {
    if (!row.agent_id || busy() || confirming()) return;
    const { id, agent_id, content } = row;
    const existing = selection().find((item) => item.id === id && item.agent_id === agent_id);
    const state = batchState();
    state.selection.set(existing ? selection().filter((item) => item !== existing) :
      [...selection(), { ...row, id, agent_id, content, key: newIdempotencyKey() }]);
    state.failures.set([]);
    state.deleted.set([]);
    state.message.set("");
    state.exportMessage.set("");
  }

  async function readSelectedNote(row: BatchRow) {
    const detail = await props.sdk.invoke("graph.node_detail", batchAddress(row)) as {
      node?: { id?: string; agent_id?: string; name?: string }; content?: string; revision?: string;
    };
    return detail?.node?.id === row.id && detail.node.agent_id === row.agent_id ? detail : null;
  }

  async function runBatch(action: "delete" | "export" | "markdown") {
    if (!connected() || busy() || (action === "delete" && (!confirming() || !canDelete()))) return;
    const state = batchState();
    const rows = state.selection();
    if (!rows.length || (action === "markdown" && rows.length > MARKDOWN_EXPORT_MAX)) return;
    const isRaw = raw();
    const agent = agentId();
    const scope = batchScope;
    const live = () => scope === batchScope && props.sdk.active();
    const deleted: NoteAddress[] = [];
    const exported: { id: string; agent_id: string; content: string }[] = [];
    const markdown: string[] = [];
    const failed = action === "delete" ? state.failures().filter((failure) => !failure.retry) : [];
    const completed = action === "delete" ? [...state.deleted()] : [];
    state.busy.set(true);
    confirming.set(false);
    const message = action === "delete" ? state.message : state.exportMessage;
    message.set("");
    try {
      for (const selectedRow of rows) {
        let row = selectedRow;
        let sent = false;
        try {
          if (!live() || !connected()) {
            if (action !== "delete") return;
            failed.push({ row, message: "Deletion paused. Request was not sent.", retry: true });
            continue;
          }
          if (action !== "delete") {
            const detail = isRaw ? null : await readSelectedNote(row);
            const content = isRaw ? row.content : detail?.content;
            if (typeof content !== "string" || (action === "export" && !isRaw && !detail?.revision)) {
              throw new Error("Exact note unavailable.");
            }
            if (action === "markdown") {
              const date = new Date((row.timestamp ?? NaN) * 1000);
              const heading = isRaw && Number.isFinite(date.getTime()) ? date.toISOString() : detail?.node?.name || row.id;
              const session = isRaw && row.session_id ? ` · session ${row.session_id}` : "";
              const address = isRaw ? `\`${row.id}\` · ${row.agent_id}${session}` : `\`${row.id}\``;
              markdown.push(`# ${heading}\n\n${address}\n\n${content.trimEnd()}`);
            } else {
              exported.push({ id: row.id, agent_id: row.agent_id, content });
            }
            continue;
          }
          if (!isRaw && !row.revision) {
            const revision = (await readSelectedNote(row))?.revision;
            if (!revision) {
              failed.push({ row, message: "Exact note revision unavailable.", retry: false });
              continue;
            }
            row = { ...row, revision };
          }
          if (!live() || !connected() || !canDelete()) {
            failed.push({ row, message: "Deletion paused. Request was not sent.", retry: true });
            continue;
          }
          sent = true;
          if (isRaw) {
            const result = await props.sdk.invokeOnConnection("memory.delete", { id: row.id, idempotency_key: row.key }) as { ok?: boolean };
            if (result?.ok !== true) throw new Error("Unconfirmed deletion.");
          } else {
            const address = batchAddress(row);
            const result = await props.sdk.invokeOnConnection("graph.mutate_note", {
              address, revision: row.revision, action: { type: "delete" }, idempotency_key: row.key,
            }) as { address?: NoteAddress; status?: string };
            if (result?.status !== "deleted" || result.address?.agent_id !== address.agent_id ||
                result.address.node_id !== address.node_id) throw new Error("Unconfirmed deletion.");
            deleted.push(address);
          }
          completed.push(row);
        } catch (cause) {
          if (action === "markdown") throw cause;
          const message = cause instanceof Error ? cause.message : String(cause);
          const rpc = cause instanceof RpcError ? cause : null;
          const data = rpc?.data as { reconciliation_required?: boolean; address?: NoteAddress } | undefined;
          const partial = action === "delete" && !isRaw && data?.reconciliation_required === true &&
            data.address?.agent_id === row.agent_id && data.address.node_id === row.id;
          if (partial) deleted.push(batchAddress(row));
          const terminal = partial || rpc && [-32031, -32009, -32008, -32000, -32601, -32602].includes(rpc.code);
          const unknown = action === "delete" && sent && (!rpc || rpc.code === -32090);
          failed.push({ row, message: unknown ? `Deletion outcome unknown. ${message}` : message,
            retry: action === "delete" && !terminal && !message.startsWith("No raw memory found") });
        }
      }
      if (action === "delete") {
        state.deleted.set(completed);
        state.failures.set(failed);
        state.selection.set(failed.filter((failure) => failure.retry).map((failure) => failure.row));
        state.message.set(`${completed.length} deleted · ${failed.length} failed`);
        state.refresh.update((revision) => revision + 1);
        if (deleted.length) props.onDeleteSettled(agent, deleted);
      } else if (live()) {
        if (action === "markdown") {
          const saved = await saveMemoryExport(`${markdown.join("\n\n").trimEnd()}\n`, "markdown");
          if (live()) message.set(saved
            ? label(`已导出 ${rows.length} 条。`, `Exported ${rows.length} entries.`)
            : label("已取消导出。", "Export canceled."));
        } else if (exported.length) {
          const content = JSON.stringify({ export_type: isRaw ? "raw_records" : "knowledge_notes", items: exported }, null, 2);
          if (await saveMemoryExport(content) && live()) message.set(`${exported.length} exported · ${failed.length} unavailable`);
        } else {
          message.set("Selected items are unavailable for export.");
        }
      }
    } catch {
      if (live()) message.set(label("无法导出所选条目。", "Unable to save the selected memory export."));
    } finally {
      state.busy.set(false);
    }
  }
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
    batchState().refresh();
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
    batchState().refresh();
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
      <Button disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => props.onChangeCollection(!raw())}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
      <Button disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => {
        if (selecting()) clearBatch();
        else batchState().selecting.set(true);
      }}><Text>{selecting() ? "Done selecting" : "Select items"}</Text></Button>
    </View>
    <If when={selecting()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text>{label(`已选择 ${selection().length} 条`, `${selection().length} selected`)}</Text>
        <Button disabled={loading() || busy() || confirming()} onPress={() => {
          const visible = (raw() ? records() : visibleNotes()).filter((row) => row.agent_id && !isSelected(row));
          for (const row of visible) toggleRow(row);
        }}><Text>{label("选择当前页条目", "Select visible entries")}</Text></Button>
        <Button disabled={!selection().length || !connected() || busy() || confirming() || selection().length > MARKDOWN_EXPORT_MAX}
          onPress={() => void runBatch("markdown")}><Text>{label("导出 Markdown", "Export Markdown")}</Text></Button>
        <Button disabled={!selection().length || !connected() || busy() || confirming()}
          onPress={() => void runBatch("export")}><Text>Export selected</Text></Button>
        <If when={canDelete()}>
          <Button disabled={!selection().length || !connected() || busy() || confirming()}
            onPress={() => confirming.set(true)}><Text>{failures().some((failure) => failure.retry)
              ? "Retry failed deletes" : "Delete selected"}</Text></Button>
        </If>
      </View>
      <If when={selection().length > MARKDOWN_EXPORT_MAX}>
        <Text class="text-muted-foreground">{label(`最多可导出 ${MARKDOWN_EXPORT_MAX} 条 Markdown 记录。`, `Select ${MARKDOWN_EXPORT_MAX} entries or fewer to export.`)}</Text>
      </If>
    </If>
    <If when={confirming()}>
      <View class="gap-1">
        <Text>{`Permanently delete ${selection().length} selected ${raw() ? "raw records" : "notes"}?`}</Text>
        <View class="flex-row gap-2">
          <Button onPress={() => confirming.set(false)}><Text>Cancel</Text></Button>
          <Button disabled={!canDelete() || !connected()} onPress={() => void runBatch("delete")}><Text>Confirm batch delete</Text></Button>
        </View>
      </View>
    </If>
    <If when={batchMessage()}><Text accessibilityLiveRegion="polite">{batchMessage()}</Text></If>
    <If when={batchState().exportMessage()}><Text accessibilityLiveRegion="polite">{batchState().exportMessage()}</Text></If>
    <If when={deletedRows().length > 0 || failures().length > 0}>
      <Scroll class="max-h-28">
        <Each of={deletedRows()} key={rowKey}>{(row) => <Text class="text-muted-foreground">
          {`${row().content.slice(0, 80)} · Deleted`}
        </Text>}</Each>
        <Each of={failures()} key={(failure) => rowKey(failure.row)}>{(failure) => <Text class="text-destructive">
          {`${failure().row.content.slice(0, 80)} · ${failure().message}`}
        </Text>}</Each>
      </Scroll>
    </If>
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
        <If when={raw()} else={<List each={visibleNotes()} keyExtractor={rowKey} class="flex-1"
          empty={<Text class="text-muted-foreground">{searchHits() ? "No matching notes" : error() ?? (loading() ? "Loading notes…" : "No notes")}</Text>}>
          {(note) => <If when={note().agent_id} else={<Text class="py-2 text-muted-foreground">{note().content}</Text>}>
            {(owner) => <Button class="items-start" disabled={props.editing() || busy() || confirming()}
              selected={selecting() && isSelected(note())}
              accessibilityLabel={selecting() ? `Select ${note().content}` : undefined} onPress={() => {
                if (selecting()) toggleRow(note());
                else props.onSelect({ agent_id: owner(), node_id: note().id }, note().content);
              }}>
              <Text class="text-foreground">{note().content}</Text>
              <Text class="text-muted-foreground">{owner()} · {note().category}</Text>
            </Button>}
          </If>}
        </List>}>
          <View class="flex-1 min-h-0 gap-2">
            <List each={records()} keyExtractor={(record) => record.id} class="flex-1"
              empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading records…" : "No records")}</Text>}>
              {(record) => <Button class="items-start" disabled={busy() || confirming()}
                selected={selecting() && isSelected(record())}
                accessibilityLabel={selecting() ? `Select ${record().content.slice(0, 120)}` : undefined}
                onPress={() => selecting() ? toggleRow(record()) : rawRecord.set(record())}>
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
