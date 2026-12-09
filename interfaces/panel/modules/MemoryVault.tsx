import { cleanup, effect, List, Scroll, signal, Text, untracked, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";
import { memoryExportStatus, saveMemoryExport } from "./MemoryExport";
import type { NoteRow } from "./MemoryNebula";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
const MARKDOWN_EXPORT_MAX = 50;
type Entry = {
  id: string;
  agent_id?: string;
  content: string;
  category?: string;
  updated_at?: number;
  tags?: string[];
  timestamp?: number;
  session_id?: string;
};
type Page = { key: string; rows: Entry[]; total: number };
type ListScope = { id: string; readingRaw: boolean; term: string; filter: VaultFacet; key: string };
type NoteAddress = { agent_id: string; node_id: string };
type BatchRow = Entry & { agent_id: string; key: string; revision?: string };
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

export function MemoryVault(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  appliedQuery: () => { term: string; generation: number } | null;
  raw: () => boolean;
  compact: () => boolean;
  onChangeCollection: (raw: boolean) => void;
  onSelect: (address: NoteAddress, name: string) => void;
  canDeleteNote: () => boolean;
  canDeleteRaw: () => boolean;
  onDeleteSettled: (agent: string | null, deleted: NoteAddress[]) => void;
  batchScope: ReturnType<typeof createMemoryBatchScopes>;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const agentId = () => props.agentId();
  const page = signal<Page | null>(null);
  const facet = signal<VaultFacet>("all");
  const stats = signal<(MemoryStats & { id: string }) | null>(null);
  const rawRecord = signal<Entry | null>(null);
  const offset = signal(0);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const confirming = signal(false);
  let batchScope = 0;
  let request = 0;
  let statsRequest = 0;
  cleanup(() => { request += 1; statsRequest += 1; batchScope += 1; });
  const current = (generation: number) => props.sdk.active() && connected() && request === generation;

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

  function isSelected(row: Entry) {
    const key = rowKey(row);
    return selection().some((item) => rowKey(item) === key);
  }

  function toggleRow(row: Entry) {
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
            if (typeof content !== "string" || (!isRaw && !detail?.revision)) {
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
        const isMarkdown = action === "markdown";
        const prepared = isMarkdown ? markdown.length : exported.length;
        if (prepared) {
          const content = isMarkdown ? `${markdown.join("\n\n").trimEnd()}\n` : JSON.stringify({
            export_type: isRaw ? "raw_records" : "knowledge_notes", items: exported,
          }, null, 2);
          const outcome = await saveMemoryExport(content, isMarkdown ? "markdown" : "json");
          if (live()) message.set(memoryExportStatus(outcome, props.chinese(),
            label(`已准备 ${prepared} 条 · ${failed.length} 条不可用`, `${prepared} prepared · ${failed.length} unavailable`)));
        } else {
          message.set(label(`所选条目无法导出 · ${failed.length} 条不可用`,
            `Selected items are unavailable for export · ${failed.length} unavailable`));
        }
      }
    } catch {
      if (live()) message.set(label("无法导出所选条目。", "Unable to save the selected memory export."));
    } finally {
      state.busy.set(false);
    }
  }
  let scope: ListScope | undefined;
  const matches = () => !raw() && !!props.appliedQuery()?.term;
  const pageLimit = () => raw() ? 20 : PAGE_SIZE;
  const rows = () => page()?.rows ?? [];
  const total = () => page()?.total ?? 0;
  const collection = () => matches() ? "matches" : raw() ? "records" : "notes";

  async function loadStats(id: string) {
    const generation = ++statsRequest;
    if (stats()?.id !== id) stats.set(null);
    try {
      const result = await props.sdk.invoke("memory.stats", { agent_id: id, skip_graph: true }) as MemoryStats;
      if (generation === statsRequest && connected() && props.sdk.active() &&
          Number.isSafeInteger(result?.totalFacts) && Number.isSafeInteger(result?.totalMemories)) {
        stats.set({ id, ...result });
      }
    } catch {
      // Scoped statistics are independent of the list.
    }
  }

  effect(() => {
    const id = agentId();
    const online = connected();
    props.refreshGeneration();
    batchState().refresh();
    if (id && online) untracked(() => void loadStats(id));
    else { statsRequest += 1; stats.set(null); }
  });

  async function loadPage(start: number) {
    if (!scope || !connected()) return;
    const { id, readingRaw, term, filter, key } = scope;
    const generation = ++request;
    const showingMatches = !readingRaw && !!term;
    const limit = readingRaw ? 20 : PAGE_SIZE;
    const previous = page();
    if (previous?.key !== key || (!showingMatches && offset() !== start)) page.set(null);
    loading.set(true);
    error.set(null);
    offset.set(start);
    try {
      const filtered = filter === "all" ? {} : { facet: filter };
      const params = { agent_id: id, offset: start, limit };
      const data = readingRaw
        ? await props.sdk.invoke("memory.search", { ...params, query: term }) as { memories: Entry[]; total: number }
        : showingMatches
          ? await props.sdk.invoke("graph.search", { query: term, agent_id: id, ...filtered }) as { results: NoteRow[] }
          : await props.sdk.invoke("memory.listFacts", { ...params, ...filtered }) as { facts: Entry[]; total: number };
      if (!current(generation) || scope?.key !== key) return;
      const entries = data && ("memories" in data ? data.memories : "facts" in data ? data.facts
        : data.results?.map((note) => ({ ...note, content: note.name })));
      const count = data && ("total" in data ? data.total : entries?.length);
      if (!Array.isArray(entries) || count === undefined || !Number.isSafeInteger(count) || count < 0) {
        throw new Error("Invalid memory list response.");
      }
      if (showingMatches) offset.set(Math.min(start, Math.max(0, Math.floor((count - 1) / limit) * limit)));
      else if (start > 0 && start >= count) {
        await loadPage(Math.max(0, Math.floor((count - 1) / limit) * limit));
        return;
      }
      if (readingRaw && rawRecord()) {
        const selected = rawRecord();
        rawRecord.set(entries.find((entry) => selected && rowKey(entry) === rowKey(selected)) ?? null);
      }
      page.set({ key, rows: entries, total: count });
    } catch {
      if (current(generation)) error.set(showingMatches ? "Unable to search notes."
        : readingRaw ? "Unable to read raw records." : "Unable to read notes.");
    } finally {
      if (current(generation)) loading.set(false);
    }
  }

  effect(() => {
    const id = agentId();
    const online = connected();
    const readingRaw = raw();
    const filter = readingRaw ? "all" : facet();
    const term = props.appliedQuery()?.term ?? "";
    props.refreshGeneration();
    batchState().refresh();
    const key = JSON.stringify([id, readingRaw, filter, term]);
    const samePage = scope?.key === key;
    if (!samePage || !online) rawRecord.set(null);
    if (!id || !online) {
      scope = undefined;
      request += 1;
      page.set(null);
      error.set(null);
      loading.set(false);
      return;
    }
    scope = { id, readingRaw, filter, term, key };
    untracked(() => void loadPage(samePage ? offset() : 0));
  });

  const visibleRows = () => matches() ? rows().slice(offset(), offset() + PAGE_SIZE) : rows();
  function movePage(amount: number) {
    const start = offset() + amount * pageLimit();
    if (matches()) offset.set(start);
    else void loadPage(start);
  }

  return <View class="flex-1 min-h-0 gap-2">
    <If when={stats()}>{(totals) => <Text class="text-muted-foreground">
      {`${totals().totalFacts} notes · ${totals().totalMemories} raw records`}
    </Text>}</If>
    <View class="flex-row flex-wrap gap-2">
      <Button disabled={!agentId() || loading() || props.editing()} onPress={() => {
        const id = agentId();
        if (id) {
          void loadPage(offset());
          void loadStats(id);
        }
      }}><Text>{raw() ? "Refresh records" : "Refresh notes"}</Text></Button>
      <Button disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => props.onChangeCollection(!raw())}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
      <Button disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => {
        if (selecting()) {
          clearBatch();
        } else {
          if (props.compact()) rawRecord.set(null);
          batchState().selecting.set(true);
        }
      }}><Text>{selecting() ? "Done selecting" : "Select items"}</Text></Button>
    </View>
    <If when={selecting()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text>{label(`已选择 ${selection().length} 条`, `${selection().length} selected`)}</Text>
        <Button disabled={loading() || busy() || confirming()} onPress={() => {
          const visible = visibleRows().filter((row) => row.agent_id && !isSelected(row));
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
          class="px-2 py-1" selected={facet() === item().id} disabled={props.editing()}
          onPress={() => facet.set(item().id)}><Text>{item().label}</Text></Button>}</Each>
      </View>
    </If>
    <If when={error()}>{(message) => <View class="flex-row items-center gap-2">
      <Text class="flex-1 text-destructive" accessibilityLiveRegion="polite">{message()}</Text>
      <Button disabled={!connected() || loading()} onPress={() => void loadPage(offset())}>
        <Text>{matches() ? "Retry search" : `Retry ${collection()}`}</Text>
      </Button>
    </View>}</If>
    <If when={loading()}><Text class="text-muted-foreground" accessibilityLiveRegion="polite">
      {page() ? `Refreshing ${collection()}…` : matches() ? "Searching…" : raw() ? "Loading records…" : "Loading notes…"}
    </Text></If>
    <If when={!rawRecord() || !props.compact()}>
      <List testID="memory-vault-list" each={visibleRows()} keyExtractor={rowKey} class="flex-1 min-h-0"
        empty={<If when={page() && !loading() && !error()}><Text class="text-muted-foreground">
          {matches() ? "No matching notes" : raw() ? "No records" : "No notes"}
        </Text></If>}>
        {(row) => {
          const title = () => raw() ? row().content.slice(0, 120) : row().content;
          const metadata = () => {
            const { agent_id, category, updated_at, tags } = row();
            if (raw()) return agent_id;
            const updated = new Date((updated_at ?? NaN) * 1000);
            const date = Number.isFinite(updated.getTime()) ? updated.toISOString().slice(0, 10) : "";
            return [agent_id, category, date, tags?.join(", ")].filter(Boolean).join(" · ");
          };
          return <If when={row().agent_id} else={<Text class="py-2 text-muted-foreground">{title()}</Text>}>
            {(owner) => <Button class="items-start px-2 py-1" disabled={props.editing() || busy() || confirming()}
              selected={selecting() && isSelected(row())}
              accessibilityLabel={selecting() ? `Select ${title()}` : undefined} onPress={() => {
                if (selecting()) toggleRow(row());
                else if (raw()) rawRecord.set(row());
                else props.onSelect({ agent_id: owner(), node_id: row().id }, title());
              }}>
              <Text class="text-foreground">{title()}</Text>
              <Text class="text-xs text-muted-foreground">{metadata()}</Text>
            </Button>}
          </If>;
        }}
      </List>
      <If when={page()}><View class="flex-row flex-wrap items-center gap-2">
        <If when={!matches() || total() > PAGE_SIZE}>
          <Button disabled={!offset() || loading() || props.editing()} onPress={() => movePage(-1)}>
            <Text>Previous {collection()}</Text>
          </Button>
        </If>
        <Text class="text-muted-foreground">{total()
          ? `${offset() + 1}–${offset() + visibleRows().length} of ${total()}${matches() ? " returned matches" : ""}`
          : `0 ${collection()}`}</Text>
        <If when={!matches() || total() > PAGE_SIZE}>
          <Button disabled={offset() + pageLimit() >= total() || loading() || props.editing()} onPress={() => movePage(1)}>
            <Text>Next {collection()}</Text>
          </Button>
        </If>
      </View></If>
    </If>
    <If when={rawRecord()}>{(record) => <View class="flex-1 min-h-0 gap-2">
      <Button class="self-start" onPress={() => rawRecord.set(null)}><Text>Back to records</Text></Button>
      <Scroll scrollbar class="flex-1 min-h-0">
        <Text class="text-foreground">{record().content}</Text>
        <Each of={record().agent_id ? [record()] : []} key={rowKey}>
          {(row) => <MemoryProvenance sdk={props.sdk} kind="raw" agentId={row().agent_id!} target={row().id} />}
        </Each>
      </Scroll>
    </View>}</If>
  </View>;
}
