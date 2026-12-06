import { cleanup, effect, List, Scroll, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { PANEL_FIELD } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";
import { saveMemoryExport } from "./MemoryExport";
import { MemoryProvenance } from "./MemoryProvenance";

const PAGE_SIZE = 30;
const EXPORT_MAX = 50;
type Agent = { id: string; name: string | null; is_default: boolean };
type Fact = { id: string; agent_id: string; content: string; category: string };
type Page = { facts: Fact[]; total: number };
type RawRecord = { id: string; agent_id: string; content: string; session_id?: string | null; timestamp?: number };
type VaultRow = Fact | RawRecord;
type RawPage = { memories: RawRecord[]; total: number };
type Collection = "notes" | "raw";
type NoteDetail = {
  node: { id: string; agent_id: string; name: string };
  content: string;
  revision?: string;
};

const rowKey = (row: VaultRow) => JSON.stringify([row.agent_id, row.id]);

export function MemoryVault(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  canMutate: () => boolean;
  canDeleteRaw: () => boolean;
  onDeleted: (addresses: { agent_id: string; node_id: string }[]) => void;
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
  const selecting = signal(false);
  const selections = signal(new Map<string, ReadonlyMap<string, VaultRow>>());
  const scope = () => JSON.stringify([agentId(), collection()]);
  const selectedRows = () => selections().get(scope());
  const selectedCount = () => selectedRows()?.size ?? 0;
  const confirming = signal(false);
  const working = signal(false);
  const result = signal("");
  const tr = (en: string, zh: string) => props.chinese() ? zh : en;
  let request = 0;
  let disposed = false;
  cleanup(() => { request += 1; disposed = true; });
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

  const visibleRows = () => raw() ? records() : notes();
  const mayDelete = () => raw() ? props.canDeleteRaw() : props.canMutate();
  const selectionLocked = () => working() || props.editing() || confirming();

  function updateSelection(rows: readonly VaultRow[], checked: boolean) {
    const next = new Map(selectedRows());
    for (const row of rows) {
      if (checked) next.set(rowKey(row), row);
      else next.delete(rowKey(row));
    }
    selections.update((previous) => {
      const scoped = new Map(previous);
      if (next.size) scoped.set(scope(), next);
      else scoped.delete(scope());
      return scoped;
    });
    result.set("");
  }

  async function readNote(row: VaultRow): Promise<NoteDetail> {
    const detail = await props.sdk.invoke("graph.node_detail", { agent_id: row.agent_id, node_id: row.id }) as NoteDetail;
    if (detail?.node?.id !== row.id || detail.node.agent_id !== row.agent_id
      || typeof detail.node.name !== "string" || typeof detail.content !== "string") {
      throw new Error("Invalid selected note response");
    }
    return detail;
  }

  async function runBatch(operation: "export" | "delete") {
    const id = agentId();
    if (!id || working() || props.editing() || !props.sdk.active()) return;
    const rows = Array.from(selectedRows()?.values() ?? []);
    const deleting = operation === "delete";
    if (!rows.length || (deleting && (!confirming() || !mayDelete()))) return;
    if (!deleting && rows.length > EXPORT_MAX) return;
    const writingRaw = raw();
    const startingScope = scope();
    const stillCurrent = () => !disposed && props.sdk.active() && scope() === startingScope;
    working.set(true);
    confirming.set(false);
    result.set("");
    const removed: VaultRow[] = [];
    try {
      const entries: string[] = [];
      for (const row of rows) {
        if (!stillCurrent()) return;
        if (!deleting) {
          if (writingRaw) {
            const record = row as RawRecord;
            const date = new Date((record.timestamp ?? NaN) * 1000);
            const title = Number.isFinite(date.getTime()) ? date.toISOString() : record.id;
            const session = record.session_id ? ` · session ${record.session_id}` : "";
            entries.push(`# ${title}\n\n\`${record.id}\` · ${record.agent_id}${session}\n\n${record.content.trim()}`);
          } else {
            const detail = await readNote(row);
            entries.push(`# ${detail.node.name}\n\n\`${row.id}\`\n\n${detail.content.trimEnd()}`);
          }
          continue;
        }
        try {
          if (writingRaw) {
            const reply = await props.sdk.invoke("memory.delete", {
              id: row.id, idempotency_key: newIdempotencyKey(),
            }) as { ok?: boolean };
            if (reply?.ok !== true) throw new Error("Raw deletion could not be confirmed");
          } else {
            const detail = await readNote(row);
            if (!stillCurrent() || !mayDelete()) return;
            if (!detail.revision) throw new Error("Note revision unavailable");
            const address = { agent_id: row.agent_id, node_id: row.id };
            const reply = await props.sdk.invoke("graph.mutate_note", {
              address, revision: detail.revision, action: { type: "delete" }, idempotency_key: newIdempotencyKey(),
            }) as { status?: string; address?: typeof address };
            if (reply?.status !== "deleted" || reply.address?.agent_id !== address.agent_id
              || reply.address?.node_id !== address.node_id) throw new Error("Note deletion could not be confirmed");
          }
          removed.push(row);
        } catch {
          // Keep unconfirmed entries selected and refresh the list after all replies.
        }
      }
      if (!stillCurrent()) return;
      if (deleting) {
        updateSelection(removed, false);
        if (writingRaw) {
          await loadPage(id, offset());
        } else if (removed.length) {
          props.onDeleted(removed.map((row) => ({ agent_id: row.agent_id, node_id: row.id })));
        } else {
          await loadPage(id, offset());
        }
        if (stillCurrent()) {
          const failed = rows.length - removed.length;
          result.set(failed
            ? tr(`Deleted ${removed.length} entries. ${failed} could not be confirmed.`, `已删除 ${removed.length} 条，${failed} 条无法确认。`)
            : tr(`Deleted ${removed.length} entries.`, `已删除 ${removed.length} 条。`));
        }
      } else {
        const saved = await saveMemoryExport(`${entries.join("\n\n").trimEnd()}\n`, "markdown");
        if (stillCurrent()) result.set(saved
          ? tr(`Exported ${rows.length} entries.`, `已导出 ${rows.length} 条。`)
          : tr("Export canceled.", "已取消导出。"));
      }
    } catch {
      if (stillCurrent()) result.set(tr("Unable to export the selected entries.", "无法导出所选条目。"));
    } finally {
      if (!disposed) working.set(false);
    }
  }

  function choose(id: string) {
    if (selectionLocked()) return;
    choosing.set(false);
    result.set("");
    if (agentId() === id && page()) return;
    if (props.agentId() !== id) props.onChangeAgent(id);
    void loadPage(id, 0);
  }

  function changeCollection(next: Collection) {
    const id = agentId();
    if (!id || collection() === next || selectionLocked()) return;
    props.onChangePartition();
    result.set("");
    choosing.set(false);
    collection.set(next);
    void loadPage(id, 0);
  }

  function searchRecords() {
    const id = agentId();
    if (!id || loading() || selectionLocked()) return;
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
      <Button disabled={selectionLocked() || !agents()?.length} onPress={() => choosing.set(!choosing())}>
        <Text>{agents()?.find((agent) => agent.id === agentId())?.name || agentId() || "Choose Agent"}</Text>
      </Button>
      <Button disabled={loading() || selectionLocked()} onPress={() => {
        const id = agentId();
        if (id) void loadPage(id, offset());
        else void discover();
      }}><Text>{raw() ? "Refresh records" : "Refresh notes"}</Text></Button>
      <Button disabled={!agentId() || selectionLocked()} onPress={() => changeCollection(raw() ? "notes" : "raw")}>
        <Text>{raw() ? "Knowledge notes" : "Raw records"}</Text>
      </Button>
      <Button disabled={!page() || choosing() || selectionLocked()} onPress={() => selecting.set(!selecting())}>
        <Text>{selecting() ? tr("Done selecting", "完成选择") : tr("Select entries", "选择条目")}</Text>
      </Button>
    </View>
    <If when={selecting() && !choosing()}>
      <View class="flex-row flex-wrap items-center gap-2 border-b border-border pb-2">
        <Text accessibilityLiveRegion="polite">{tr(`${selectedCount()} selected`, `已选 ${selectedCount()} 条`)}</Text>
        <Button disabled={!visibleRows().length || selectionLocked()} onPress={() => updateSelection(visibleRows(), true)}>
          <Text>{tr("Select visible entries", "选择当前页")}</Text>
        </Button>
        <Button disabled={!selectedCount() || selectionLocked()}
          onPress={() => updateSelection(Array.from(selectedRows()?.values() ?? []), false)}>
          <Text>{tr("Clear selection", "清除选择")}</Text>
        </Button>
        <Button disabled={!selectedCount() || selectedCount() > EXPORT_MAX || selectionLocked()}
          onPress={() => void runBatch("export")}><Text>{tr("Export Markdown", "导出 Markdown")}</Text></Button>
        <If when={mayDelete()}>
          <Button disabled={!selectedCount() || selectionLocked()} onPress={() => confirming.set(true)}>
            <Text>{tr("Delete selected", "删除所选条目")}</Text>
          </Button>
        </If>
      </View>
      <If when={selectedCount() > EXPORT_MAX}>
        <Text class="text-muted-foreground">{tr(`Select ${EXPORT_MAX} entries or fewer to export.`, `最多可导出 ${EXPORT_MAX} 条。`)}</Text>
      </If>
      <If when={confirming()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Text>{tr(`Permanently delete ${selectedCount()} selected entries?`, `永久删除所选的 ${selectedCount()} 条记录？`)}</Text>
          <Button onPress={() => confirming.set(false)}><Text>{tr("Cancel deletion", "取消删除")}</Text></Button>
          <Button onPress={() => void runBatch("delete")}><Text>{tr("Confirm batch deletion", "确认批量删除")}</Text></Button>
        </View>
      </If>
    </If>
    <If when={result()}><Text accessibilityLiveRegion="polite">{result()}</Text></If>
    <If when={raw() && !choosing()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Input class={`flex-1 ${PANEL_FIELD}`} disabled={selectionLocked()}
          placeholder="Search raw records" value={draftQuery()} onChange={({ value }) => draftQuery.set(value)}
          onSubmit={searchRecords} />
        <Button disabled={loading() || selectionLocked()} onPress={searchRecords}><Text>Search records</Text></Button>
      </View>
    </If>
    <If when={choosing()} else={
      <View class="flex-1 min-h-0 gap-2">
        <If when={raw()} else={<List each={notes()} keyExtractor={rowKey} class="flex-1"
          empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading notes…" : "No notes")}</Text>}>
          {(note) => <If when={selecting()} else={<Button class="items-start" disabled={selectionLocked()} onPress={() => {
            props.onSelect({ agent_id: note().agent_id, node_id: note().id }, note().content);
          }}>
            <Text class="text-foreground">{note().content}</Text>
            <Text class="text-muted-foreground">{note().agent_id} · {note().category}</Text>
          </Button>}>
            <Checkbox accessibilityLabel={tr(`Select ${note().content}`, `选择 ${note().content}`)}
              checked={selectedRows()?.has(rowKey(note())) ?? false} disabled={selectionLocked()}
              onChange={({ checked }) => updateSelection([note()], checked)}><Text>{note().content}</Text></Checkbox>
          </If>}
        </List>}>
          <View class="flex-1 min-h-0 gap-2">
            <List each={records()} keyExtractor={rowKey} class="flex-1"
              empty={<Text class="text-muted-foreground">{error() ?? (loading() ? "Loading records…" : "No records")}</Text>}>
              {(record) => <If when={selecting()} else={<Button class="items-start" disabled={selectionLocked()} onPress={() => rawRecord.set(record())}>
                <Text class="text-foreground">{record().content.slice(0, 120)}</Text>
                <Text class="text-muted-foreground">{record().agent_id}</Text>
              </Button>}>
                <Checkbox accessibilityLabel={tr(`Select ${record().content.slice(0, 120)}`, `选择 ${record().content.slice(0, 120)}`)}
                  checked={selectedRows()?.has(rowKey(record())) ?? false} disabled={selectionLocked()}
                  onChange={({ checked }) => updateSelection([record()], checked)}><Text>{record().content.slice(0, 120)}</Text></Checkbox>
              </If>}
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
          <Button disabled={offset() === 0 || selectionLocked()} onPress={() => void loadPage(agentId()!, offset() - pageLimit())}>
            <Text>{raw() ? "Previous records" : "Previous notes"}</Text>
          </Button>
          <Text class="text-muted-foreground">{data().total
            ? `${offset() + 1}–${offset() + (raw() ? records().length : notes().length)} of ${data().total}`
            : raw() ? "0 records" : "0 notes"}</Text>
          <Button disabled={offset() + pageLimit() >= data().total || selectionLocked()}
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
