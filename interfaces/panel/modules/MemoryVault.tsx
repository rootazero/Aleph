import { messageSignal, type Translator } from "../i18n";
import { cleanup, effect, List, Scroll, signal, Text, untracked, View, type JSX, type ListRef, type ViewRef } from "nsh";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { NavigationRow, PanelAction, PanelDialog, PanelEmpty, PanelStatus, touchLayout } from "../ui";
import { newIdempotencyKey } from "./chatIdempotency";
import { type ExportNotice, MemoryExport, memoryExportStatus, saveMemoryExport } from "./MemoryExport";
import type { NoteRow } from "./MemoryNebula";
import { isMemoryReadRefused, MemoryProvenance } from "./MemoryProvenance";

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
    message: signal<ExportNotice>(""), failures: signal<BatchFailure[]>([]), deleted: signal<BatchRow[]>([]), refresh: signal(0),
    exportMessage: signal<ExportNotice>(""),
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
export type VaultReturnContext = { agentId: string; term: string; facet: VaultFacet; offset: number; address: NoteAddress };
const FACETS: { id: VaultFacet; label: (t: Translator) => string }[] = [
  { id: "all", label: (t: Translator) => t("memory.panel.all_notes") },
  { id: "facts", label: (t: Translator) => t("memory.panel.facts") },
  { id: "feedback", label: (t: Translator) => t("memory.panel.feedback") },
  { id: "lessons", label: (t: Translator) => t("memory.panel.lessons") },
];

/** Keep touch targets on one scrollable line so the list retains its height. */
export function MemoryToolbar(props: { children: JSX.Element; desktopClass?: string }) {
  return <If when={touchLayout()} else={<View class={props.desktopClass ?? "flex-row flex-wrap items-center gap-2"}>{props.children}</View>}>
    <Scroll horizontal style={{ flexGrow: 0 }}>
      <View class="flex-row items-center gap-1.5">{props.children}</View>
    </Scroll>
  </If>;
}

export function MemoryVault(props: {
  sdk: PanelSdk;
  t: Translator;
  refreshGeneration: () => number;
  editing: () => boolean;
  agentId: () => string | null;
  appliedQuery: () => { term: string; generation: number } | null;
  raw: () => boolean;
  compact: () => boolean;
  onChangeCollection: (raw: boolean) => void;
  onSelect: (origin: VaultReturnContext, name: string) => void;
  returnContext?: VaultReturnContext;
  onReadRefused: () => void;
  canDeleteNote: () => boolean;
  canDeleteRaw: () => boolean;
  onDeleteSettled: (agent: string | null, deleted: NoteAddress[]) => void;
  batchScope: ReturnType<typeof createMemoryBatchScopes>;
}) {
  const agentId = () => props.agentId();
  let restoration = props.returnContext;
  const original = restoration?.address;
  const page = signal<Page | null>(null);
  const facet = signal<VaultFacet>(restoration?.facet ?? "all");
  const stats = signal<(MemoryStats & { id: string }) | null>(null);
  const rawRecord = signal<Entry | null>(null);
  const offset = signal(0);
  const loading = signal(false);
  const error = messageSignal(props.t);
  const confirming = signal(false);
  let batchScope = 0;
  let request = 0;
  let statsRequest = 0;
  let list: ListRef | undefined;
  let refreshButton: ViewRef | undefined;
  let originalRow: ViewRef | undefined;
  let restoreFocusRequest: number | null = null;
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
        state.message.set({ key: "memory.panel.batch_result", args: { deleted: String(completed.length), failed: String(failed.length) } });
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
          if (live()) message.set({ outcome, detail:
            { key: "memory.panel.vault_prepared_prepared_length_unavailable", args: { prepared: String(prepared), length: String(failed.length) } } });
        } else {
          message.set({ key: "memory.panel.vault_selected_items_are_unavailable_for_export_length", args: { length: String(failed.length) } });
        }
      }
    } catch {
      if (live()) message.set({ key: "memory.panel.vault_unable_to_save_the_selected_memory_export", args: undefined });
    } finally {
      state.busy.set(false);
    }
  }
  let scope: ListScope | undefined;
  const matches = () => !raw() && !!props.appliedQuery()?.term;
  const pageLimit = () => raw() ? 20 : PAGE_SIZE;
  const rows = () => page()?.rows ?? [];
  const total = () => page()?.total ?? 0;
  const collection = () => matches() ? props.t("memory.panel.matches") : raw() ? props.t("memory.panel.records") : props.t("memory.panel.notes");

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

  function isOriginalRow(row: Entry) {
    return original !== undefined && row.id === original.node_id && row.agent_id === original.agent_id;
  }

  function focusOriginalRow() {
    if (restoreFocusRequest === null || !current(restoreFocusRequest) || !originalRow) return;
    restoreFocusRequest = null;
    originalRow.focus();
  }

  function restoreFocus(generation: number) {
    if (!restoration) return;
    restoration = undefined;
    requestAnimationFrame(() => {
      if (!current(generation)) return;
      const index = visibleRows().findIndex(isOriginalRow);
      if (index < 0 || busy() || props.editing() || !list) {
        refreshButton?.focus();
        return;
      }
      restoreFocusRequest = generation;
      if (originalRow) focusOriginalRow();
      else list.scrollToIndex({ index, animated: false, viewPosition: 0.5 });
    });
  }

  async function loadPage(start: number) {
    if (!scope || !connected()) return;
    const { id, readingRaw, term, filter, key } = scope;
    const generation = ++request;
    const showingMatches = !readingRaw && !!term;
    const limit = readingRaw ? 20 : PAGE_SIZE;
    const previous = page();
    if (previous?.key !== key || (!showingMatches && offset() !== start)) page.set(null);
    loading.set(true);
    error.set("");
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
    } catch (cause) {
      if (!current(generation)) return;
      if (!readingRaw && isMemoryReadRefused(cause)) {
        page.set(null);
        props.onReadRefused();
      }
      error.set(showingMatches ? { key: "memory.panel.search_failed", args: undefined }
        : readingRaw ? { key: "memory.panel.read_raw_failed", args: undefined } : { key: "memory.panel.read_notes_failed", args: undefined });
    } finally {
      if (current(generation)) {
        loading.set(false);
        restoreFocus(generation);
      }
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
    if (restoration && (!online || readingRaw || restoration.agentId !== id ||
      restoration.term !== term || restoration.facet !== filter)) restoration = undefined;
    if (!id || !online) {
      scope = undefined;
      request += 1;
      page.set(null);
      error.set("");
      loading.set(false);
      return;
    }
    scope = { id, readingRaw, filter, term, key };
    untracked(() => void loadPage(samePage ? offset() : restoration?.offset ?? 0));
  });

  const visibleRows = () => matches() ? rows().slice(offset(), offset() + PAGE_SIZE) : rows();
  function movePage(amount: number) {
    const start = offset() + amount * pageLimit();
    if (matches()) offset.set(start);
    else void loadPage(start);
  }

  const actions = (exportAction?: JSX.Element) => <MemoryToolbar>
    {exportAction}
    <PanelAction ref={(node) => { refreshButton = node; }} disabled={!agentId() || loading() || props.editing()} onPress={() => {
      const id = agentId();
      if (id) {
        void loadPage(offset());
        void loadStats(id);
      }
    }} label={raw() ? props.t("memory.panel.refresh_records") : props.t("memory.panel.refresh_notes")} />
    <PanelAction disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => props.onChangeCollection(!raw())}
      label={raw() ? props.t("memory.panel.knowledge") : props.t("memory.panel.raw")} />
    <PanelAction disabled={!agentId() || props.editing() || busy() || confirming()} onPress={() => {
      if (selecting()) clearBatch();
      else {
        if (props.compact()) rawRecord.set(null);
        batchState().selecting.set(true);
      }
    }} label={selecting() ? props.t("memory.panel.done") : props.t("memory.panel.select")} />
  </MemoryToolbar>;

  return <View class={`flex-1 min-h-0 ${touchLayout() ? "gap-1" : "gap-2"}`}>
    <If when={stats()}>{(totals) => <Text class="text-xs tabular-nums text-muted-foreground">
      {props.t("memory.panel.vault_totals", { notes: String(totals().totalFacts), records: String(totals().totalMemories) })}
    </Text>}</If>
    <If when={agentId()} else={actions()}>{(id) => <Each of={[id()]} key={(value) => value}>
      {(agent) => <MemoryExport sdk={props.sdk} t={props.t} agentId={agent} toolbar={actions} />}
    </Each>}</If>
    <If when={selecting()}>
      <MemoryToolbar>
        <Text class="text-sm tabular-nums text-foreground">{props.t("memory.panel.vault_length_selected", { length: String(selection().length) })}</Text>
        <PanelAction disabled={loading() || busy() || confirming()} onPress={() => {
          const visible = visibleRows().filter((row) => row.agent_id && !isSelected(row));
          for (const row of visible) toggleRow(row);
        }} label={props.t("memory.panel.vault_select_visible_entries")} />
        <PanelAction disabled={!selection().length || !connected() || busy() || confirming() || selection().length > MARKDOWN_EXPORT_MAX}
          onPress={() => void runBatch("markdown")} label={props.t("memory.panel.vault_export_markdown")} />
        <PanelAction disabled={!selection().length || !connected() || busy() || confirming()}
          onPress={() => void runBatch("export")} label={props.t("memory.panel.export")} />
        <If when={canDelete()}>
          <PanelAction tone="danger" disabled={!selection().length || !connected() || busy() || confirming()}
            onPress={() => confirming.set(true)} label={failures().some((failure) => failure.retry)
              ? props.t("memory.panel.retry_deletes") : props.t("memory.panel.delete_selected")} />
        </If>
      </MemoryToolbar>
      <If when={selection().length > MARKDOWN_EXPORT_MAX}>
        <PanelStatus message={props.t("memory.panel.vault_select_markdown_export_max_entries_or_fewer", { markdown_export_max: String(MARKDOWN_EXPORT_MAX) })} />
      </If>
    </If>
    <If when={confirming()}>
      {/* runBatch closes the dialog as it starts, so the run is not awaited here. */}
      <PanelDialog title={raw() ? props.t("memory.panel.delete_raw") : props.t("memory.panel.delete_notes")}
        confirm={{ label: props.t("memory.panel.confirm_batch"), tone: "danger", disabled: !canDelete() || !connected(),
          run: () => { void runBatch("delete"); } }}
        cancel={{ label: props.t("common.cancel"), run: () => confirming.set(false) }}>
        <Text class="text-sm text-foreground">{raw() ? props.t("memory.panel.confirm_raw", { count: String(selection().length) }) : props.t("memory.panel.confirm_notes", { count: String(selection().length) })}</Text>
      </PanelDialog>
    </If>
    <If when={batchMessage()}>{(message) => <PanelStatus message={memoryExportStatus(props.t, message())} />}</If>
    <If when={batchState().exportMessage()}>{(message) => <PanelStatus message={memoryExportStatus(props.t, message())} />}</If>
    <If when={deletedRows().length > 0 || failures().length > 0}>
      <Scroll class="max-h-28">
        <Each of={deletedRows()} key={rowKey}>{(row) => <Text class="text-xs text-muted-foreground">
          {props.t("memory.panel.deleted_row", { item: String(row().content.slice(0, 80)) })}
        </Text>}</Each>
        <Each of={failures()} key={(failure) => rowKey(failure.row)}>{(failure) => <Text class="text-xs text-destructive">
          {`${failure().row.content.slice(0, 80)} · ${failure().message}`}
        </Text>}</Each>
      </Scroll>
    </If>
    <If when={!raw()}>
      <MemoryToolbar desktopClass="flex-row flex-wrap gap-1">
        <Each of={FACETS} key={(item) => item.id}>{(item) => <PanelAction tone="quiet" label={item().label(props.t)}
          class="border-border selected:border-primary selected:bg-(--pane-raised)"
          selected={facet() === item().id} disabled={props.editing()} onPress={() => facet.set(item().id)} />}</Each>
      </MemoryToolbar>
    </If>
    <If when={error()}>{(message) => <View class="flex-row items-center gap-2">
      <View class="min-w-0 flex-1"><PanelStatus error message={message()} /></View>
      <PanelAction disabled={!connected() || loading()} onPress={() => void loadPage(offset())}
        label={matches() ? props.t("memory.panel.retry_search") : props.t("memory.panel.vault_retry", { name: String(collection()) })} />
    </View>}</If>
    <If when={loading()}><PanelStatus
      message={page() ? props.t("memory.panel.vault_refreshing", { name: String(collection()) }) : matches() ? props.t("memory.panel.searching") : raw() ? props.t("memory.panel.loading_records") : props.t("memory.panel.loading_notes")} />
    </If>
    <If when={!rawRecord() || !props.compact()}>
      <List testID="memory-vault-list" ref={(node) => { list = node; }} each={visibleRows()} keyExtractor={rowKey} class="flex-1 min-h-0"
        empty={<If when={page() && !loading() && !error()}>
          <PanelEmpty text={matches() ? props.t("memory.panel.no_matches") : raw() ? props.t("memory.panel.no_records") : props.t("memory.panel.no_notes")} />
        </If>}>
        {(row) => {
          const title = () => raw() ? row().content.slice(0, 120) : row().content;
          const metadata = () => {
            const { agent_id, category, updated_at, tags } = row();
            if (raw()) return agent_id;
            const updated = new Date((updated_at ?? NaN) * 1000);
            const date = Number.isFinite(updated.getTime()) ? updated.toISOString().slice(0, 10) : "";
            return [agent_id, category, date, tags?.join(", ")].filter(Boolean).join(" · ");
          };
          const returningToRow = isOriginalRow(row());
          if (returningToRow) cleanup(() => { originalRow = undefined; });
          return <If when={row().agent_id} else={<Text class="py-2 text-sm text-muted-foreground">{title()}</Text>}>
            {(owner) => <NavigationRow label={selecting() ? props.t("memory.panel.select_row", { title: String(title()) }) : title()} disabled={props.editing() || busy() || confirming()}
              selected={selecting() && isSelected(row())}
              buttonRef={returningToRow ? (node) => { originalRow = node; } : undefined}
              onLayout={returningToRow ? focusOriginalRow : undefined}
              onPress={() => {
                if (selecting()) toggleRow(row());
                else if (raw()) rawRecord.set(row());
                else if (scope) props.onSelect({
                  agentId: scope.id, term: scope.term, facet: scope.filter, offset: offset(),
                  address: { agent_id: owner(), node_id: row().id },
                }, title());
              }}>
              <View class="min-w-0 flex-1 gap-1">
                <Text class="text-sm text-foreground">{title()}</Text>
                <Text class="text-xs text-muted-foreground">{metadata()}</Text>
              </View>
            </NavigationRow>}
          </If>;
        }}
      </List>
      <If when={page()}><MemoryToolbar>
        <If when={!matches() || total() > PAGE_SIZE}>
          <PanelAction disabled={!offset() || loading() || props.editing()} onPress={() => movePage(-1)}
            label={props.t("memory.panel.vault_previous", { name: String(collection()) })} />
        </If>
        <Text class="text-xs tabular-nums text-muted-foreground">{total()
          ? matches() ? props.t("memory.panel.matches_range", { start: String(offset() + 1), end: String(offset() + visibleRows().length), total: String(total()) }) : props.t("memory.panel.vault_range", { start: String(offset() + 1), end: String(offset() + visibleRows().length), total: String(total()) })
          : props.t("memory.panel.vault_zero", { name: String(collection()) })}</Text>
        <If when={!matches() || total() > PAGE_SIZE}>
          <PanelAction disabled={offset() + pageLimit() >= total() || loading() || props.editing()} onPress={() => movePage(1)}
            label={props.t("memory.panel.vault_next", { name: String(collection()) })} />
        </If>
      </MemoryToolbar></If>
    </If>
    <If when={rawRecord()}>{(record) => <View class="flex-1 min-h-0 gap-2">
      <PanelAction tone="quiet" class="self-start" onPress={() => rawRecord.set(null)} label={props.t("memory.panel.back")} />
      <Scroll scrollbar class="flex-1 min-h-0">
        <Text class="text-sm text-foreground">{record().content}</Text>
        <Each of={record().agent_id ? [record()] : []} key={rowKey}>
          {(row) => <MemoryProvenance t={props.t} sdk={props.sdk} kind="raw" agentId={row().agent_id!} target={row().id} />}
        </Each>
      </Scroll>
    </View>}</If>
  </View>;
}
