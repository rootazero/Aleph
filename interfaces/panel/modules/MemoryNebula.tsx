import { cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, untracked, View, type JSX } from "nsh";
import { Button, TextView } from "nsh/base";
import { NebulaModel } from "aleph/panel";
import { PANEL_CONTROL, PANEL_PAGE_BODY, PanelInput } from "../shell/panelLook";
import { RpcError, type PanelRoute, type PanelSdk } from "../shell/sdk";
import { NavigationRow, PaneFrame } from "../shell/PanelChrome";
import { ListFilter, type FilterFocusRegistration } from "../shell/ListFilter";
import { MemoryDiagnostics } from "../shell/MemoryDiagnostics";
import { newIdempotencyKey } from "./chatIdempotency";
import { MemoryVault, type createMemoryBatchScopes } from "./MemoryVault";
import { MemoryExport } from "./MemoryExport";
import { NebulaCanvas } from "./NebulaCanvas";
import { CuratedMemory } from "./CuratedMemory";
import { MemoryProvenance } from "./MemoryProvenance";
import { MemoryWriteLedger } from "./MemoryWriteLedger";
import type { Scene } from "./nebulaViewport";

type NoteAddress = { agent_id: string; node_id: string };
export type NoteRow = { id: string; agent_id?: string; name: string; category: string };
type GraphWindow = { nodes: NoteRow[]; total?: number; focus?: NoteAddress; truncated?: boolean };
type GraphView = GraphWindow & { scene: Scene; labels: string[]; index: Map<string, number>; windowKey: string };
type Detail = {
  node: NoteRow;
  content: string;
  revision?: string;
  backlinks: string[];
  backlink_targets?: NoteAddress[];
  outgoing?: { to: string; status: string; label?: string; relation?: string; target?: NoteAddress }[];
};
type Selected = { address: NoteAddress; name: string };
type NoteDraft = {
  action: "update" | "rename" | "delete";
  address: NoteAddress;
  revision: string;
  value: string;
  key: string;
};

function address(note: NoteRow): NoteAddress | null {
  return note.agent_id && note.id ? { agent_id: note.agent_id, node_id: note.id } : null;
}

function addressKey(target: NoteAddress): string {
  return JSON.stringify([target.agent_id, target.node_id]);
}

function noteKey(note: NoteRow): string {
  return JSON.stringify([note.agent_id ?? null, note.id]);
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

type MemoryView = "galaxy" | "vault";
type Agent = { id: string; name: string | null; is_default?: boolean };

export function MemoryNebula(props: {
  sdk: PanelSdk;
  canMutate: () => boolean;
  canDeleteRaw: () => boolean;
  batchScope: ReturnType<typeof createMemoryBatchScopes>;
  route?: () => PanelRoute | null;
  chinese: () => boolean;
  registerFilterFocus: FilterFocusRegistration;
  setSidebarContent?: (content: (() => JSX.Element) | null) => void;
  openMemorySettings: () => void;
}) {
  const view = signal<MemoryView>("galaxy");
  const density = signal(1);
  const vault = () => view() === "vault";
  const raw = signal(false);
  const rawQuery = signal<{ term: string; generation: number } | null>(null);
  const agents = signal<Agent[]>([]);
  const choosingAgent = signal(false);
  const agentError = signal(false);
  const partition = signal<string | null>(null);
  const activePartition = () => partition() ?? "main";
  const compact = () => horizontalSizeClass() === "compact";
  const menuOpen = signal(true);
  const memoryOverlay = signal<"curated" | "ledger" | "diagnostics" | null>(null);
  const label = (zh: string, en: string) => props.chinese() ? zh : en;

  function changeView(next: MemoryView) {
    if (view() === next) return;
    clearSelection();
    resetSearch();
    raw.set(false);
    view.set(next);
  }

  function changePartition(id: string) {
    choosingAgent.set(false);
    if (partition() === id) return;
    memoryOverlay.set(null);
    recentNotes.set([]);
    clearSelection();
    resetSearch();
    rawQuery.set(null);
    query.set("");
    graph.set(null);
    partition.set(id);
    void loadGraph();
  }

  const vaultRevision = signal(0);
  const graph = signal<GraphView | null>(null);
  const graphLoading = signal(false);
  const graphError = signal<string | null>(null);
  const query = signal("");
  const hits = signal<NoteRow[] | null>(null);
  const searching = signal(false);
  const searchError = signal<string | null>(null);
  const selected = signal<Selected | null>(null);
  const recentNotes = signal<Selected[]>([]);
  const detail = signal<Detail | null>(null);
  const detailError = signal<string | null>(null);
  const draft = signal<NoteDraft | null>(null);
  const saving = signal(false);
  const mutationError = signal<string | null>(null);
  const affected = signal<{ address: NoteAddress; failedSource?: NoteAddress } | null>(null);
  const focusRequest = signal<{ index: number; revision: number } | null>(null);
  let graphRequest = 0;
  let searchRequest = 0;
  let detailRequest = 0;
  let cameraRevision = 0;
  let pendingGraphTarget: NoteAddress | undefined;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const connected = () => props.sdk.connection().state === "connected";
  effect(() => { if (!connected()) memoryOverlay.set(null); });
  const current = () => !disposed && props.sdk.active() && connected();
  async function discoverAgents() {
    agentError.set(false);
    try {
      const result = await props.sdk.invoke("agents.list") as { agents?: Agent[]; default_id?: string };
      if (!current()) return;
      if (!Array.isArray(result.agents)) throw new Error("Invalid Agent list response.");
      agents.set(result.agents);
      const initial = result.agents.find((agent) => agent.id === result.default_id)
        ?? result.agents.find((agent) => agent.is_default) ?? result.agents[0];
      if (initial) changePartition(initial.id);
      else agentError.set(true);
    } catch {
      if (current()) agentError.set(true);
    }
  }
  const selectedIndex = () => {
    const note = selected();
    return note ? graph()?.index.get(addressKey(note.address)) ?? -1 : -1;
  };

  function resetSearch() {
    searchRequest += 1;
    hits.set(null);
    searchError.set(null);
    searching.set(false);
  }

  function focusIndex(index: number) {
    focusRequest.set({ index, revision: ++cameraRevision });
  }

  async function loadGraph(target?: NoteAddress, center = false) {
    const agentId = partition();
    if (!agentId || !current()) return;
    const request = ++graphRequest;
    pendingGraphTarget = target;
    focusRequest.set(null);
    graphLoading.set(true);
    graphError.set(null);
    try {
      const params = target ? { limit: 500, focus: target } : { limit: 100, agent_id: agentId };
      const response = await props.sdk.invoke("graph.query", params) as GraphWindow;
      if (!current() || request !== graphRequest) return;
      if (target && (!response.focus || addressKey(response.focus) !== addressKey(target))) {
        throw new Error("The gateway cannot open this note’s neighborhood.");
      }
      const scene = NebulaModel.scene(response) as Scene | null;
      if (!scene || scene.points.length !== response.nodes.length) {
        throw new Error("The gateway returned an invalid graph.");
      }
      const index = new Map(response.nodes.map((note, position) => [noteKey(note), position]));
      const windowKey = target ? addressKey(target) : "overview";
      graph.set({ ...response, scene, labels: response.nodes.map((note) => note.name), index, windowKey });
      if (center && target) {
        const position = index.get(addressKey(target));
        if (position !== undefined) focusIndex(position);
      }
    } catch (error) {
      if (current() && request === graphRequest) graphError.set(errorMessage(error));
    } finally {
      if (current() && request === graphRequest) graphLoading.set(false);
    }
  }

  async function search() {
    const term = query().trim();
    const agentId = partition();
    resetSearch();
    if (!agentId || !current()) return;
    const request = searchRequest;
    if (raw()) {
      rawQuery.set({ term, generation: request });
      return;
    }
    if (!term) return;
    searching.set(true);
    const isCurrent = () => current() && request === searchRequest && agentId === partition();
    try {
      const response = await props.sdk.invoke("graph.search", { query: term, agent_id: agentId }) as { results: NoteRow[] };
      if (isCurrent()) hits.set(response.results);
    } catch (error) {
      if (isCurrent()) searchError.set(errorMessage(error));
    } finally {
      if (isCurrent()) searching.set(false);
    }
  }

  async function select(target: NoteAddress, name: string) {
    if (!current()) return;
    // A neighborhood request belongs to the selection that opened it.
    if (graphLoading() && pendingGraphTarget && addressKey(pendingGraphTarget) !== addressKey(target)) {
      graphRequest += 1;
      graphLoading.set(false);
      graphError.set(null);
    }
    const request = ++detailRequest;
    selected.set({ address: target, name });
    detail.set(null);
    detailError.set(null);
    try {
      const response = await props.sdk.invoke("graph.node_detail", target) as Detail;
      if (!current() || request !== detailRequest) return;
      const reportedAddress = address(response.node);
      if (reportedAddress && addressKey(reportedAddress) !== addressKey(target)) {
        throw new Error("The gateway returned a different note address.");
      }
      const opened = { address: target, name: response.node.name };
      selected.set(opened);
      recentNotes.update((entries) => [opened, ...entries.filter((entry) => addressKey(entry.address) !== addressKey(target))].slice(0, 5));
      detail.set(response);
    } catch (error) {
      if (current() && request === detailRequest) detailError.set(errorMessage(error));
    }
  }

  function selectRow(note: NoteRow) {
    const target = address(note);
    if (target && !draft()) void select(target, note.name);
  }

  function startDraft(action: NoteDraft["action"]) {
    const note = detail();
    const target = note && address(note.node);
    if (!current() || !props.canMutate() || !note?.revision || !target) return;
    mutationError.set(null);
    affected.set(null);
    const value = action === "update" ? note.content : action === "rename" ? note.node.name : "";
    draft.set({ action, address: target, revision: note.revision, value, key: newIdempotencyKey() });
  }

  function changeDraft(value: string) {
    const pending = draft();
    if (pending && !saving() && !affected() && value !== pending.value) {
      draft.set({ ...pending, value, key: newIdempotencyKey() });
    }
  }

  function draftMatchesNote() {
    const pending = draft();
    const note = selected();
    return !!pending && !!note && addressKey(note.address) === addressKey(pending.address);
  }

  function useCurrentRevision() {
    const pending = draft();
    const revision = detail()?.revision;
    if (pending && revision && draftMatchesNote()) {
      draft.set({ ...pending, revision, key: newIdempotencyKey() });
      mutationError.set(null);
    }
  }

  function cancelDraft() {
    draft.set(null);
    affected.set(null);
    mutationError.set(null);
  }

  function canSubmitDraft() {
    const pending = draft();
    if (!pending || !current() || !props.canMutate() || saving()) return false;
    if (affected()) return pending.action === "rename";
    return draftMatchesNote() && pending.revision === detail()?.revision &&
      (pending.action !== "rename" || !!pending.value.trim());
  }

  function clearSelection() {
    detailRequest += 1;
    selected.set(null);
    detail.set(null);
    detailError.set(null);
  }

  async function submitDraft() {
    const pending = draft();
    if (!pending || !canSubmitDraft()) return;
    saving.set(true);
    mutationError.set(null);
    try {
      const action = pending.action === "update" ? { type: "update", content: pending.value } :
        pending.action === "rename" ? { type: "rename", title: pending.value } : { type: "delete" };
      const result = await props.sdk.invoke("graph.mutate_note", {
        address: pending.address,
        revision: pending.revision,
        action,
        idempotency_key: pending.key,
      }) as { address: NoteAddress; status: "updated" | "renamed" | "deleted" };
      if (!current()) return;
      if (result.address.agent_id !== pending.address.agent_id) {
        throw new Error("The gateway returned a different note partition.");
      }
      cancelDraft();
      resetSearch();
      vaultRevision.set(vaultRevision() + 1);
      const deleted = result.status === "deleted";
      let focus = graph()?.focus;
      if (focus && addressKey(focus) === addressKey(pending.address)) {
        focus = deleted ? undefined : result.address;
      }
      if (deleted || result.status === "renamed") {
        recentNotes.update((entries) => entries.filter((entry) => addressKey(entry.address) !== addressKey(pending.address)));
      }
      if (deleted) {
        clearSelection();
      } else {
        void select(result.address, selected()?.name ?? result.address.node_id);
      }
      void loadGraph(focus);
    } catch (error) {
      if (disposed || !props.sdk.active()) return;
      mutationError.set(errorMessage(error));
      const data = error instanceof RpcError
        ? error.data as {
          reconciliation_required?: boolean;
          address?: NoteAddress;
          failed_source?: NoteAddress;
        } | undefined : undefined;
      const reported = data?.reconciliation_required ? data.address : undefined;
      if (reported?.agent_id === pending.address.agent_id && reported.node_id) {
        const failedSource = data?.failed_source;
        affected.set({ address: reported, failedSource: failedSource?.agent_id === reported.agent_id && failedSource.node_id ? failedSource : undefined });
        resetSearch();
        vaultRevision.set(vaultRevision() + 1);
        void loadGraph();
      }
    } finally {
      if (!disposed && props.sdk.active()) saving.set(false);
    }
  }

  function refreshBatch(agent: string | null, deleted: NoteAddress[]) {
    if (!current() || agent !== partition()) return;
    const wasDeleted = (target: NoteAddress) => deleted.some((item) => addressKey(item) === addressKey(target));
    const selection = selected();
    if (selection && wasDeleted(selection.address)) clearSelection();
    const focus = graph()?.focus;
    recentNotes.update((entries) => entries.filter((entry) => !wasDeleted(entry.address)));
    resetSearch();
    void loadGraph(focus && !wasDeleted(focus) ? focus : undefined);
  }

  function centerSelected() {
    const position = selectedIndex();
    if (position >= 0) focusIndex(position);
  }

  function relations() {
    const note = detail();
    if (!note) return [];
    const backlinks = new Map(note.backlink_targets?.map((target) => [target.node_id, target]));
    return [
      ...note.backlinks.map((from) => ({ label: `← ${from}`, target: backlinks.get(from) })),
      ...(note.outgoing ?? []).map((link) => ({
        label: `→ ${link.label ?? link.to}${link.relation ? ` · ${link.relation}` : ""}${link.status === "active" ? "" : ` · ${link.status}`}`,
        target: link.status === "active" ? link.target : undefined,
      })),
    ];
  }

  const detailOnly = () => compact() && selected() !== null;
  const sidebar = () => <View class="gap-2 p-2">
    <If when={!compact()}><Text class="text-lg font-semibold text-sidebar-foreground">{label("记忆", "Memory Nebula")}</Text></If>
    <Button disabled={!!draft() || !agents().length} onPress={() => choosingAgent.update((open) => !open)}>
      <Text>{agents().find((agent) => agent.id === partition())?.name || partition() || label("选择 Agent", "Choose Agent")}</Text>
    </Button>
    <If when={choosingAgent()}><View class="gap-1">
      <Each of={agents()} key={(agent) => agent.id}>{(agent) => <NavigationRow
        label={agent().name || agent().id} selected={agent().id === partition()} onPress={() => changePartition(agent().id)} />}</Each>
    </View></If>
    <If when={agentError()}><Button onPress={() => void discoverAgents()}><Text>Retry Agents</Text></Button></If>
    <View class="flex-row gap-1">
      <NavigationRow label={label("星图", "Galaxy")} class="flex-1" selected={!vault()}
        disabled={!!draft()} onPress={() => changeView("galaxy")} />
      <NavigationRow label={label("表格", "Browse notes")} class="flex-1" selected={vault()}
        disabled={!!draft()} onPress={() => changeView("vault")} />
    </View>
    <ListFilter label={raw() ? label("搜索原始记录", "Search raw records") : label("搜索笔记", "Search notes")}
      value={query} registerFocus={props.registerFilterFocus} onSubmit={() => void search()}
      onChange={(value) => {
        query.set(value);
        resetSearch();
        if (!value.trim()) rawQuery.set(null);
      }} />
    <Button onPress={() => void search()} disabled={!partition() || searching()}>
      <Text>{raw() ? "Search records" : "Search"}</Text>
    </Button>
    <If when={!vault()}>
      <View class="flex-row items-center flex-wrap gap-1">
        <Button accessibilityLabel="Show fewer relations" onPress={() => density.update((level) => level - 1)} disabled={density() === 0}>
          <Text>{label("减少连线", "Fewer links")}</Text>
        </Button>
        <Button accessibilityLabel="Show more relations" onPress={() => density.update((level) => level + 1)} disabled={density() === 2}>
          <Text>{label("增加连线", "More links")}</Text>
        </Button>
      </View>
    </If>
    <NavigationRow label={label("记忆设置", "Memory settings")} onPress={props.openMemorySettings} />
  </View>;
  effect(() => {
    const publish = props.setSidebarContent;
    if (!publish || compact()) return;
    publish(sidebar);
    return () => publish(null);
  });
  effect(() => {
    const route = props.route?.();
    if (route && "module" in route && route.module === "aleph:memory-nebula") {
      untracked(() => changeView(route.view === "table" ? "vault" : "galaxy"));
    }
  });
  void discoverAgents();

  const workspace = (
    <View class={PANEL_PAGE_BODY}>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={!connected()} onPress={() => memoryOverlay.set("curated")}><Text>Curated memory</Text></Button>
        <Button disabled={!connected()} onPress={() => memoryOverlay.set("ledger")}><Text>Show write decisions</Text></Button>
        <Button disabled={!connected()} onPress={() => memoryOverlay.set(memoryOverlay() === "diagnostics" ? null : "diagnostics")}>
          <Text>{memoryOverlay() === "diagnostics" ? "Hide memory diagnostics" : "Memory diagnostics"}</Text>
        </Button>
      </View>
      <If when={memoryOverlay() === "curated" && connected()}>
        <CuratedMemory sdk={props.sdk} agentId={activePartition()} close={() => memoryOverlay.set(null)} />
      </If>
      <If when={memoryOverlay() === "ledger" && connected()}>
        <MemoryWriteLedger sdk={props.sdk} agentId={activePartition()} close={() => memoryOverlay.set(null)} />
      </If>
      <If when={memoryOverlay() === "diagnostics" && connected()}>
        <Scroll class="max-h-96" scrollbar>
          <MemoryDiagnostics sdk={props.sdk} agentId={activePartition()} />
        </Scroll>
      </If>
      <If when={searchError()}><Text class="text-destructive">{searchError()}</Text></If>
      <If when={searching()}><Text class="text-muted-foreground">Searching…</Text></If>
      <If when={!vault()}>
        <View class="flex-row items-center gap-2">
          <Button onPress={() => void loadGraph(graph()?.focus)} disabled={!partition() || graphLoading()} class="px-3 py-2">
            <Text class="text-foreground">Refresh graph</Text>
          </Button>
          <If when={graph()?.focus}>
            <Button onPress={() => void loadGraph()} disabled={!connected() || graphLoading()} class="px-3 py-2">
              <Text class="text-foreground">Back to overview</Text>
            </Button>
          </If>
        </View>
        <If when={!connected()}><Text class="text-muted-foreground">Memory connection unavailable</Text></If>
        <If when={graphError()}>
          <View class="flex-row items-center gap-2">
            <Text class="flex-1 text-destructive">{graphError()}</Text>
            <Button onPress={() => void loadGraph(pendingGraphTarget, !!pendingGraphTarget)} disabled={!connected() || graphLoading()}>
              <Text>Retry graph</Text>
            </Button>
          </View>
        </If>
        <If when={connected() && graphLoading()}><Text class="text-muted-foreground">Loading graph…</Text></If>
        <If when={graph()}>
          {(view) => (
            <View class={detailOnly() ? "hidden" : "flex-1 min-h-0 gap-1"}>
              <Text class="text-muted-foreground">{view().focus
                ? `${view().nodes.length} notes in this neighborhood${view().truncated ? " (limited)" : ""}`
                : `${view().nodes.length} of ${view().total ?? view().nodes.length} graph notes`}</Text>
              <If when={view().nodes.length > 0}>
                <NebulaCanvas
                  scene={view().scene}
                  windowKey={view().windowKey}
                  selected={selectedIndex}
                  density={density}
                  labels={() => view().labels}
                  focusRequest={focusRequest}
                  onSelect={(index) => {
                    const note = view().nodes[index];
                    if (note) selectRow(note);
                  }}
                />
              </If>
            </View>
          )}
        </If>
      </If>
      <View class={vault() || horizontalSizeClass() === "compact"
        ? "flex-1 min-h-0 flex-col gap-3" : "flex-1 min-h-0 flex-row gap-3"}>
        <View class={detailOnly() ? "hidden" : "flex-1 min-h-0 min-w-0"}>
          <If when={vault()} else={<List
            each={hits() ?? graph()?.nodes ?? []}
            keyExtractor={noteKey}
            empty={<Text class="text-muted-foreground">{hits() ? "No matching notes" : graph() ? "No graph notes" : ""}</Text>}
            class="flex-1"
          >
            {(row) => (
              <If when={address(row())} else={<Text class="py-2 text-muted-foreground">{row().name}</Text>}>
                <Button onPress={() => selectRow(row())} disabled={!connected() || !!draft()} class="items-start px-2 py-2">
                  <Text class="text-foreground">{row().name}</Text>
                  <Text class="text-muted-foreground">{`${row().agent_id} · ${row().category}`}</Text>
                </Button>
              </If>
            )}
          </List>}>
            <Each of={partition() ? [activePartition()] : []} key={(id) => id}>
              {(id) => <MemoryExport sdk={props.sdk} chinese={props.chinese} agentId={id} />}
            </Each>
            <MemoryVault sdk={props.sdk} chinese={props.chinese} refreshGeneration={vaultRevision} editing={() => !!draft()} batchScope={props.batchScope}
              agentId={partition} query={query} rawQuery={rawQuery} raw={raw} searchHits={hits} onClearSearch={resetSearch}
              canDeleteNote={props.canMutate} canDeleteRaw={props.canDeleteRaw} onDeleteSettled={refreshBatch}
              onChangeCollection={(next) => {
                clearSelection();
                resetSearch();
                rawQuery.set(null);
                query.set("");
                raw.set(next);
              }}
              onSelect={(target, name) => void select(target, name)} />
          </If>
        </View>
        <If when={selected()}>
          {(note) => (
            <PaneFrame role="detail" detailEdge={vault() || detailOnly() ? "top" : "left"} class="flex-1">
              <Scroll scrollbar class="flex-1 min-h-0" contentClass="gap-2 p-3">
                <View class="flex-row flex-wrap items-center gap-2">
                  <If when={detailOnly()}>
                    <Button class={PANEL_CONTROL} onPress={clearSelection} disabled={saving() || !!draft()}><Text>Back to notes</Text></Button>
                  </If>
                  <Text class="flex-1 text-foreground">{note().name}</Text>
                  <If when={!vault() && selectedIndex() >= 0}>
                    <Button class={PANEL_CONTROL} onPress={() => {
                      centerSelected();
                      if (detailOnly()) clearSelection();
                    }} disabled={!connected() || graphLoading() || !!draft()}><Text>Center note</Text></Button>
                  </If>
                  <If when={graph()?.focus?.agent_id !== note().address.agent_id || graph()?.focus?.node_id !== note().address.node_id}>
                    <Button onPress={() => {
                      view.set("galaxy");
                      void loadGraph(note().address, true);
                      if (detailOnly()) clearSelection();
                    }} disabled={!connected() || graphLoading() || !!draft()}>
                      <Text>Show neighborhood</Text>
                    </Button>
                  </If>
                </View>
                <If when={!vault() && selectedIndex() < 0}>
                  <Text class="text-muted-foreground">Not in the current graph</Text>
                </If>
                <If when={detailError()}>
                  <View class="flex-row items-center gap-2">
                    <Text class="flex-1 text-destructive">{detailError()}</Text>
                    <Button onPress={() => void select(note().address, note().name)} disabled={!connected() || saving()}>
                      <Text>Retry note</Text>
                    </Button>
                  </View>
                </If>
                <If when={props.canMutate() && !!detail()?.revision && !draft()}>
                  <View class="flex-row flex-wrap gap-2">
                    <Button onPress={() => startDraft("update")} disabled={!connected()}><Text>Edit Markdown</Text></Button>
                    <Button onPress={() => startDraft("rename")} disabled={!connected()}><Text>Rename</Text></Button>
                    <Button onPress={() => startDraft("delete")} disabled={!connected()}><Text>Delete</Text></Button>
                  </View>
                </If>
                <If when={draft()}>
                  {(pending) => (
                    <View class="gap-2">
                      <If when={pending().action === "delete"} else={
                        <PanelInput
                          value={pending().value}
                          onChange={({ value }) => changeDraft(value)}
                          multiline={pending().action === "update"}
                          accessibilityLabel={pending().action === "update" ? "Note Markdown" : "New note title"}
                          readonly={saving() || !!affected()}
                          class="rounded-(--radius) border border-input px-3 py-2 text-foreground"
                        />
                      }>
                        <Text class="text-foreground">Delete {note().name}?</Text>
                      </If>
                      <If when={mutationError()}>
                        <Text class="text-destructive">{mutationError()}</Text>
                        <Button onPress={() => void select(affected()?.address ?? pending().address, note().name)} disabled={!connected() || saving()}>
                          <Text>{affected() ? "Reload affected note" : "Reload note"}</Text>
                        </Button>
                        <If when={affected()?.failedSource}>
                          {(source) => <Button onPress={() => void select(source(), source().node_id)} disabled={!connected() || saving()}>
                            <Text>Inspect backlink source</Text>
                          </Button>}
                        </If>
                      </If>
                      <If when={!affected() && draftMatchesNote() && !!detail()?.revision && pending().revision !== detail()?.revision}>
                        <Button onPress={useCurrentRevision} disabled={saving()}><Text>Use latest revision</Text></Button>
                      </If>
                      <View class="flex-row gap-2">
                        <Button onPress={() => void submitDraft()} disabled={!canSubmitDraft()}>
                          <Text>{saving() ? "Saving…" : affected() && pending().action === "rename" ? "Resume rename" : pending().action === "delete" ? "Confirm delete" : "Save"}</Text>
                        </Button>
                        <Button onPress={cancelDraft} disabled={saving()}><Text>Cancel</Text></Button>
                      </View>
                    </View>
                  )}
                </If>
                <If when={detail()} else={<If when={!detailError() && connected()}><Text class="text-muted-foreground">Loading note…</Text></If>}>
                  <TextView markdown={detail()?.content ?? ""} options={{ html: false, mdx: false }} links="report" selectable />
                  <Each of={[note().address]} key={addressKey}>
                    {(target) => <MemoryProvenance sdk={props.sdk} kind="note" agentId={target().agent_id} target={target().node_id} />}
                  </Each>
                  <If when={relations().length === 0}><Text class="text-muted-foreground">No links</Text></If>
                  <Each of={relations()}>
                    {(link) => (
                      <If when={link().target} else={<Text class="text-muted-foreground">{link().label}</Text>}>
                        {(target) => (
                          <Button onPress={() => void select(target(), target().node_id)} disabled={!connected() || !!draft()} class="items-start">
                            <Text class="text-foreground">{link().label}</Text>
                          </Button>
                        )}
                      </If>
                    )}
                  </Each>
                  <If when={recentNotes().length > 1}>
                    <Text class="font-semibold text-foreground">{label("最近查看", "Recently viewed")}</Text>
                    <Each of={recentNotes().filter((entry) => addressKey(entry.address) !== addressKey(note().address))} key={(entry) => addressKey(entry.address)}>
                      {(entry) => <Button disabled={!connected() || !!draft()} onPress={() => void select(entry().address, entry().name)} class="items-start">
                        <Text class="text-foreground">{entry().name}</Text>
                      </Button>}
                    </Each>
                  </If>
                </If>
              </Scroll>
            </PaneFrame>
          )}
        </If>
      </View>
    </View>
  );

  return <View class={compact() ? "flex-1 min-h-0" : "flex-1 min-h-0 flex-row"}>
    <If when={!props.setSidebarContent || compact()}>
      <If when={!compact()} else={<If when={!detailOnly()}>
        <Button accessibilityLabel={label("记忆菜单", "Memory menu")} accessibilityState={{ expanded: menuOpen() }}
          onPress={() => menuOpen.update((open) => !open)} class="items-start px-4 py-2">
          <Text class="font-semibold text-foreground">{label("记忆", "Memory Nebula")}</Text>
        </Button>
        <If when={menuOpen()}>{sidebar()}</If>
      </If>}>
        <PaneFrame role="navigation" class="w-52" label={label("记忆导航", "Memory navigation")}>{sidebar()}</PaneFrame>
      </If>
    </If>
    {workspace}
  </View>;
}
