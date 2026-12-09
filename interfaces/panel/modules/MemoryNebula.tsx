import { cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, untracked, View, type JSX } from "nsh";
import { Button, Slider, TextView } from "nsh/base";
import { NebulaModel } from "aleph/panel";
import { PANEL_CONTROL, PANEL_PAGE_BODY, PanelInput } from "../shell/panelLook";
import { RpcError, type PanelRoute, type PanelSdk } from "../shell/sdk";
import { NavigationRow, PaneFrame } from "../shell/PanelChrome";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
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
export type NoteRow = { id: string; agent_id?: string; name: string; category: string; path?: string; tags?: string[]; updated_at?: number; link_count?: number };
type GraphWindow = { nodes: NoteRow[]; total?: number; focus?: NoteAddress; truncated?: boolean };
type GraphView = GraphWindow & { scene: Scene; labels: string[]; prominence: number[]; index: Map<string, number>; windowKey: string };
type Detail = {
  node: NoteRow;
  content: string;
  revision?: string;
  backlinks: string[];
  backlink_targets?: NoteAddress[];
  outgoing?: { to: string; raw?: string; status: string; label?: string; relation?: string; target?: NoteAddress }[];
};
const WIKI_MARKDOWN = [{ name: "wikilink", pattern: String.raw`\[\[(?<target>[^\[\]|\n]+)(?:\|(?<label>[^\[\]\n]*))?\]\]` }];

function wikiName(value: string): string {
  return value.trim().replace(/\.md$/i, "").toLowerCase();
}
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
type Agent = { id: string; name: string | null; emoji?: string | null; is_default?: boolean };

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
  const density = signal(5);
  const graphNotesOpen = signal(false);
  const vault = () => view() === "vault";
  const raw = signal(false);
  const appliedQuery = signal<{ term: string; generation: number } | null>(null);
  const agents = signal<Agent[]>([]);
  const choosingAgent = signal(false);
  const agentError = signal(false);
  const partition = signal<string | null>(null);
  const activePartition = () => partition() ?? "main";
  const compact = () => horizontalSizeClass() === "compact";
  const menuOpen = signal(true);
  const memoryOverlay = signal<"curated" | "ledger" | "diagnostics" | null>(null);
  const label = (zh: string, en: string) => props.chinese() ? zh : en;

  function showView(next: MemoryView) {
    resetSearch();
    appliedQuery.set(null);
    query.set("");
    raw.set(false);
    view.set(next);
  }

  function changeView(next: MemoryView) {
    if (view() === next || draft() || saving()) return;
    clearSelection();
    showView(next);
    if (next === "galaxy" && !graph() && !graphLoading()) void loadGraph();
  }

  function changePartition(id: string) {
    choosingAgent.set(false);
    if (partition() === id || draft() || saving()) return;
    memoryOverlay.set(null);
    graphNotesOpen.set(false);
    recentNotes.set([]);
    clearSelection();
    resetSearch();
    appliedQuery.set(null);
    query.set("");
    graphRequest += 1;
    graph.set(null);
    graphLoading.set(false);
    graphError.set(null);
    partition.set(id);
    if (!vault()) void loadGraph();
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
  const wikiStatus = signal<string | null>(null);
  const draft = signal<NoteDraft | null>(null);
  const saving = signal(false);
  const mutationError = signal<string | null>(null);
  const affected = signal<{ address: NoteAddress; failedSource?: NoteAddress } | null>(null);
  const focusRequest = signal<{ index: number; revision: number } | null>(null);
  let graphRequest = 0;
  let searchRequest = 0;
  let detailRequest = 0;
  let wikiRequest = 0;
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
    const snapshot = graph();
    const index = note && snapshot?.index.get(addressKey(note.address));
    return typeof index === "number" && snapshot?.scene.points[index] ? index : -1;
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
      const now = Date.now() / 1000;
      const prominence = response.nodes.map(({ updated_at, link_count }) => {
        const days = updated_at == null ? 90 : Math.max(0, (now - updated_at) / 86400);
        return 0.35 + 0.35 / (1 + days / 30) + 0.3 * Math.min(1, (link_count ?? 0) / 12);
      });
      graph.set({ ...response, scene, labels: response.nodes.map((note) => note.name), prominence, index, windowKey });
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

  async function search(term = query().trim()) {
    const agentId = partition();
    resetSearch();
    if (!agentId || !current()) return;
    const request = searchRequest;
    const selectionAtSubmit = detailRequest;
    if (vault()) {
      appliedQuery.set(term || appliedQuery()?.term ? { term, generation: request } : null);
      return;
    }
    if (!term) return;
    searching.set(true);
    const isCurrent = () => current() && request === searchRequest && agentId === partition();
    try {
      const response = await props.sdk.invoke("graph.search", { query: term, agent_id: agentId }) as { results: NoteRow[] };
      if (!Array.isArray(response?.results)) throw new Error("Invalid note search response.");
      if (isCurrent() && !vault()) {
        hits.set(response.results);
        graphNotesOpen.set(true);
        const first = response.results.find((note) => address(note) !== null);
        const target = first && address(first);
        if (first && target && detailRequest === selectionAtSubmit) navigateNote(target, first.name, true);
      }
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
    wikiStatus.set(null);
    try {
      const response = await props.sdk.invoke("graph.node_detail", target) as Detail;
      if (!current() || request !== detailRequest) return;
      const reportedAddress = address(response.node);
      if (response.node.id !== target.node_id || (reportedAddress && reportedAddress.agent_id !== target.agent_id)) {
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

  function navigateNote(target: NoteAddress, name: string, center = false) {
    if (draft() || saving() || !current()) return;
    const opened = selected();
    if (!opened || addressKey(opened.address) !== addressKey(target) || detailError()) void select(target, name);
    if (!center || vault()) return;
    const snapshot = graph();
    const index = snapshot?.index.get(addressKey(target));
    if (index !== undefined && snapshot?.scene.points[index]) focusIndex(index);
    else if ((!snapshot?.focus || addressKey(snapshot.focus) !== addressKey(target)) &&
      (!graphLoading() || !pendingGraphTarget || addressKey(pendingGraphTarget) !== addressKey(target))) {
      void loadGraph(target, true);
    }
  }

  function selectGraphRow(note: NoteRow) {
    const target = address(note);
    if (target) navigateNote(target, note.name, true);
  }

  async function openWikiLink(value: string) {
    const source = detail();
    const agentId = partition();
    const name = wikiName(value);
    if (!source || !agentId || !name || draft() || !current()) return;
    const request = ++wikiRequest;
    const selection = detailRequest;
    const ambiguous = label("此 Wiki 链接对应多条笔记。可通过搜索选择。", "This wiki link matches several notes. Select one through search.");
    const matches = new Map<string, NoteAddress>();
    wikiStatus.set(null);
    for (const link of source.outgoing ?? []) {
      if (link.status !== "active" || !link.target) continue;
      if ([link.raw, link.to].some((entry) => entry && wikiName(entry) === name)) {
        matches.set(addressKey(link.target), link.target);
      }
    }
    if (matches.size > 1) {
      wikiStatus.set(ambiguous);
      return;
    }
    for (const target of matches.values()) {
      navigateNote(target, target.node_id, true);
      return;
    }
    const isCurrent = () => current() && request === wikiRequest && selection === detailRequest && agentId === partition() && !draft();
    try {
      const result = await props.sdk.invoke("graph.search", { query: value.trim(), agent_id: agentId }) as { results: NoteRow[] };
      if (!isCurrent()) return;
      const exact = result.results.filter((note) => [note.id, note.name].some((entry) => wikiName(entry) === name));
      for (const note of exact) {
        const target = address(note);
        if (target) matches.set(addressKey(target), target);
      }
      const target = matches.values().next().value;
      if (target && matches.size === 1 && exact.every((note) => address(note))) {
        navigateNote(target, exact[0].name, true);
        return;
      }
      wikiStatus.set(matches.size > 1 ? ambiguous : label("未找到可打开的笔记。", "No accessible note matched this wiki link."));
    } catch (error) {
      if (isCurrent()) wikiStatus.set(errorMessage(error));
    }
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
    if (graphLoading() && pendingGraphTarget) {
      graphRequest += 1;
      graphLoading.set(false);
    }
    selected.set(null);
    detail.set(null);
    detailError.set(null);
    wikiStatus.set(null);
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

  const galaxyWidth = signal<number | null>(null);
  const roomForOverlay = () => !compact() && (galaxyWidth() ?? Infinity) >= 400;
  const detailOnly = () => selected() !== null && (compact() || (!vault() && !roomForOverlay()));
  const galaxyOverlay = () => !vault() && roomForOverlay();
  const hasStars = () => graph()?.scene.points.some((point) => point !== null) ?? false;
  const showRecent = () => !vault() && connected() && !selected() && (recentNotes().length > 0 || hasStars()) &&
    (galaxyOverlay() || !graphNotesOpen());
  const graphStatus = () => !connected() ? label("记忆连接不可用", "Memory connection unavailable")
    : graphError() ?? (graphLoading() || (!partition() && !agentError()) ? label("正在加载星图…", "Loading graph…")
      : agentError() ? label("无法载入 Agent", "Could not load Agents") : label("图中没有笔记", "No graph notes"));
  const agentName = () => agents().find((agent) => agent.id === partition())?.name || partition();
  const agentLabel = (agent: Agent) => `${agent.emoji ? `${agent.emoji} ` : ""}${agent.name || agent.id}`;
  const activeAgentLabel = () => {
    const agent = agents().find((entry) => entry.id === partition());
    return agent ? agentLabel(agent) : partition();
  };
  const sidebar = () => <View class="gap-2 p-2">
    <If when={!compact()}><Text class="text-lg font-semibold text-sidebar-foreground">{label("记忆", "Memory Nebula")}</Text></If>
    <NavigationRow label={activeAgentLabel() ? `${label("选择 Agent", "Choose Agent")}: ${activeAgentLabel()}` : label("选择 Agent", "Choose Agent")}
      expanded={choosingAgent()} disabled={!!draft() || !agents().length} onPress={() => choosingAgent.update((open) => !open)}>
      <WorkbenchIcon name="agents" />
      <Text class="flex-1 text-sm text-sidebar-foreground">{activeAgentLabel() ?? label("选择 Agent", "Choose Agent")}</Text>
      <WorkbenchIcon name={choosingAgent() ? "expand" : "collapse"} />
    </NavigationRow>
    <If when={choosingAgent()}><View class="gap-1 rounded-(--radius) border border-sidebar-border p-1">
      <Each of={agents()} key={(agent) => agent.id}>{(agent) => <NavigationRow
        label={agentLabel(agent())} selected={agent().id === partition()} disabled={!!draft()} onPress={() => changePartition(agent().id)}>
        <Text class="flex-1 text-sm text-sidebar-foreground">{agentLabel(agent())}</Text>
        <If when={agent().id === partition()}><WorkbenchIcon name="check" /></If>
      </NavigationRow>}</Each>
    </View></If>
    <If when={agentError()}><NavigationRow label={label("重试加载 Agent", "Retry Agents")} onPress={() => void discoverAgents()} /></If>
    <NavigationRow label={label("星图", "Galaxy")} selected={!vault()} disabled={!!draft()} onPress={() => changeView("galaxy")}>
      <WorkbenchIcon name="galaxy" /><Text class="text-sm text-sidebar-foreground">{label("星图", "Galaxy")}</Text>
    </NavigationRow>
    <NavigationRow label={label("表格", "Browse notes")} selected={vault()} disabled={!!draft()} onPress={() => changeView("vault")}>
      <WorkbenchIcon name="sessions" /><Text class="text-sm text-sidebar-foreground">{label("表格", "Browse notes")}</Text>
    </NavigationRow>
    <ListFilter label={raw() ? label("搜索原始记录", "Search raw records") : label("搜索笔记", "Search notes")}
      value={query} registerFocus={props.registerFilterFocus} onSubmit={() => void search()}
      onChange={(value) => {
        query.set(value);
        if (!vault()) resetSearch();
      }} />
    <If when={query().trim() && partition()}>
      <Text class="px-2 text-xs text-muted-foreground">{label("搜索范围：", "Search scoped to ")}{agentName()}{label("。", ".")}</Text>
    </If>
    <Button onPress={() => void search()} disabled={!partition() || searching()}>
      <Text>{raw() ? label("搜索记录", "Search records") : label("搜索", "Search")}</Text>
    </Button>
    <If when={!vault()}>
      <View class="gap-1 px-2">
        <Text class="text-sm text-sidebar-foreground">{label("连线密度", "Link density")} {density()}</Text>
        <Slider accessibilityLabel={label("连线密度", "Link density")} min={0} max={10} step={1} value={density()}
          trackClass="h-6 justify-center" indicatorClass="h-1.5 rounded-full bg-muted"
          rangeClass="rounded-full bg-primary" thumbClass="size-4 rounded-full border border-border bg-background"
          onChange={({ value }) => { if (typeof value === "number") density.set(value); }} />
      </View>
      <NavigationRow label={label("图中笔记", "Graph notes")} expanded={graphNotesOpen()}
        onPress={() => graphNotesOpen.update((open) => !open)} />
    </If>
    <NavigationRow label={label("记忆设置", "Memory settings")} onPress={props.openMemorySettings}>
      <WorkbenchIcon name="settings" /><Text class="text-sm text-sidebar-foreground">{label("记忆设置", "Memory settings")}</Text>
    </NavigationRow>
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
      <If when={searchError()}><View class="flex-row items-center gap-2">
        <Text class="flex-1 text-destructive" accessibilityLiveRegion="polite">{searchError()}</Text>
        <Button disabled={!connected() || !!draft()} onPress={() => void search()}><Text>Retry search</Text></Button>
      </View></If>
      <If when={searching()}><Text class="text-muted-foreground">Searching…</Text></If>
      <View class={vault() ? "flex-1 min-h-0 flex-col gap-3" : "flex-1 min-h-0 relative"}
        onLayout={({ bounds }) => galaxyWidth.set(bounds.size.width)}>
        <If when={!vault()}>
          <View class={detailOnly() ? "hidden" : "relative flex-1 min-h-0 overflow-hidden rounded-(--radius) bg-[#080818]"}>
            <If when={connected() && hasStars() ? graph() : null}>
              {(snapshot) => <NebulaCanvas
                scene={snapshot().scene}
                windowKey={snapshot().windowKey}
                selected={selectedIndex}
                density={density}
                visible={() => !detailOnly()}
                hasOverlay={() => galaxyOverlay() && (selected() !== null || showRecent())}
                labels={() => snapshot().labels}
                prominence={() => snapshot().prominence}
                focusRequest={focusRequest}
                onClear={() => { if (!draft() && !saving()) clearSelection(); }}
                onSelect={(index) => {
                  const note = snapshot().nodes[index];
                  if (note) selectGraphRow(note);
                }}
              />}
            </If>
            <View class="absolute left-2 right-2 top-2 flex-row flex-wrap justify-between gap-1">
              <View class="flex-row flex-wrap items-center gap-1 rounded-(--radius) bg-background">
                <Button onPress={() => void loadGraph(graph()?.focus)} disabled={!partition() || !connected() || graphLoading()} class="px-3 py-2">
                  <Text class="text-foreground">{label("刷新星图", "Refresh graph")}</Text>
                </Button>
                <If when={graph()?.focus}>
                  <Button onPress={() => void loadGraph()} disabled={!connected() || graphLoading()} class="px-3 py-2">
                    <Text class="text-foreground">{label("返回概览", "Back to overview")}</Text>
                  </Button>
                </If>
              </View>
              <If when={connected() ? graph() : null}>
                {(snapshot) => <View class="ml-auto items-end rounded-(--radius) bg-background px-2 py-1">
                  <Text class="text-sm text-foreground">{snapshot().focus
                    ? `${snapshot().nodes.length} ${label("条邻域笔记", "notes in this neighborhood")}${snapshot().truncated ? label("（已截断）", " (limited)") : ""}`
                    : `${snapshot().nodes.length} ${label("/", "of")} ${snapshot().total ?? snapshot().nodes.length} ${label("条笔记", "graph notes")}`}</Text>
                  <If when={!snapshot().focus && snapshot().truncated}>
                    <Text class="text-sm text-muted-foreground">{label("概览已截断", "Overview limited")}</Text>
                  </If>
                </View>}
              </If>
            </View>
            <If when={!connected() || !hasStars() || graphLoading() || graphError()}>
              <View class={connected() && hasStars()
                ? "absolute left-2 top-14 max-w-[65%] items-start gap-1 rounded-(--radius) bg-background p-2"
                : "absolute left-0 right-0 top-[35%] items-center gap-2 px-8"} accessibilityLiveRegion="polite">
                <Text class={connected() && hasStars() ? "text-foreground" : "text-center text-slate-200"}>{graphStatus()}</Text>
                <If when={graphError()}>
                  <Button class="rounded-(--radius) bg-background px-2 py-1" onPress={() => void loadGraph(pendingGraphTarget, !!pendingGraphTarget)}
                    disabled={!connected() || graphLoading()}><Text>{label("重试星图", "Retry graph")}</Text></Button>
                </If>
              </View>
            </If>
          </View>
        </If>
        <If when={!vault() && graphNotesOpen()}>
          <PaneFrame role="detail" detailEdge="none" label={label("图中笔记", "Graph notes")}
            class={detailOnly() ? "hidden" : galaxyOverlay()
              ? "absolute left-2 top-14 bottom-28 z-10 w-60 max-w-[37%] rounded-(--radius) border p-2"
              : "h-44 border-t p-2"}>
          <List
            each={hits() ?? graph()?.nodes ?? []}
            keyExtractor={noteKey}
            empty={<Text class="text-muted-foreground">{hits() ? "No matching notes" : graph() ? "No graph notes" : ""}</Text>}
            class="flex-1"
          >
            {(row) => (
              <If when={address(row())} else={<Text class="py-2 text-muted-foreground">{row().name}</Text>}>
                <Button onPress={() => selectGraphRow(row())} disabled={!connected() || !!draft()} class="items-start px-2 py-2">
                  <Text class="text-foreground">{row().name}</Text>
                  <Text class="text-muted-foreground">{`${row().agent_id} · ${row().category}`}</Text>
                </Button>
              </If>
            )}
          </List>
          </PaneFrame>
        </If>
        <If when={vault()}>
          <View class={detailOnly() ? "hidden" : "flex-1 min-h-0 min-w-0"}>
            <Each of={partition() ? [activePartition()] : []} key={(id) => id}>
              {(id) => <MemoryExport sdk={props.sdk} chinese={props.chinese} agentId={id} />}
            </Each>
            <MemoryVault sdk={props.sdk} chinese={props.chinese} refreshGeneration={vaultRevision} editing={() => !!draft()} batchScope={props.batchScope}
              agentId={partition} appliedQuery={appliedQuery} raw={raw} compact={compact}
              canDeleteNote={props.canMutate} canDeleteRaw={props.canDeleteRaw} onDeleteSettled={refreshBatch}
              onChangeCollection={(next) => {
                clearSelection();
                resetSearch();
                appliedQuery.set(null);
                query.set("");
                raw.set(next);
              }}
              onSelect={(target, name) => navigateNote(target, name)} />
          </View>
        </If>
        <If when={showRecent()}>
          <PaneFrame role="detail" detailEdge={galaxyOverlay() ? "none" : "top"}
            class={galaxyOverlay() ? "absolute bottom-2 right-2 w-56 max-h-40 max-w-[42%] rounded-(--radius) border" : "max-h-28"}>
            <Scroll scrollbar class="min-h-0" contentClass="gap-1 p-2">
              <If when={recentNotes().length} else={<Text class="text-sm text-muted-foreground">
                {label("选择星图中的笔记以查看详情。", "Select a note in the graph to see its details.")}
              </Text>}>
                <Text class="text-sm font-semibold text-foreground">{label("最近查看", "Recently viewed")}</Text>
                <Each of={recentNotes()} key={(entry) => addressKey(entry.address)}>
                  {(entry) => <NavigationRow label={entry().name} onPress={() => navigateNote(entry().address, entry().name, true)} />}
                </Each>
              </If>
            </Scroll>
          </PaneFrame>
        </If>
        <If when={selected()}>
          {(note) => (
            <PaneFrame role="detail" detailEdge={galaxyOverlay() ? "none" : "top"}
              label={label("笔记详情", "Note details")}
              class={galaxyOverlay() ? "absolute bottom-2 right-2 z-10 h-96 max-h-[65%] w-72 max-w-[60%] rounded-(--radius) border" : "flex-1"}>
              <Scroll scrollbar class="flex-1 min-h-0" contentClass="gap-2 p-3">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button class={PANEL_CONTROL} onPress={clearSelection} disabled={saving() || !!draft()}>
                    <Text>{detailOnly() ? label("返回笔记", "Back to notes") : label("关闭详情", "Close note")}</Text>
                  </Button>
                  <Text class="flex-1 text-foreground">{note().name}</Text>
                  <If when={!vault() && selectedIndex() >= 0}>
                    <Button class={PANEL_CONTROL} onPress={() => {
                      centerSelected();
                      if (detailOnly()) clearSelection();
                    }} disabled={!connected() || graphLoading() || !!draft()}><Text>Center note</Text></Button>
                  </If>
                  <If when={!vault()}>
                    <Button onPress={() => showView("vault")} disabled={!!draft()}>
                      <Text>{label("在列表中查看", "View in list")}</Text>
                    </Button>
                  </If>
                  <If when={vault() || graph()?.focus?.agent_id !== note().address.agent_id || graph()?.focus?.node_id !== note().address.node_id}>
                    <Button onPress={() => {
                      const target = note().address;
                      const hideDetail = detailOnly();
                      showView("galaxy");
                      if (hideDetail) clearSelection();
                      void loadGraph(target, true);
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
                  <View class="gap-1">
                    <Text class="font-semibold text-foreground">{detail()?.node.category}</Text>
                    <If when={detail()?.node.path}>
                      <Text class="text-sm text-muted-foreground">{detail()?.node.path?.split("/").join(" › ")}</Text>
                    </If>
                    <If when={detail()?.node.tags?.length}>
                      <View class="flex-row flex-wrap gap-1">
                        <Each of={detail()?.node.tags ?? []} key={(tag) => tag}>
                          {(tag) => <Text class="rounded-(--radius) bg-muted px-2 py-1 text-sm text-muted-foreground">{tag()}</Text>}
                        </Each>
                      </View>
                    </If>
                  </View>
                  <TextView markdown={detail()?.content ?? ""} options={{ html: false, mdx: false, frontmatter: true }} links="report" selectable
                    extensions={WIKI_MARKDOWN} renderCustom={(node) => node.name === "wikilink" ? <Button
                      class="px-1 text-primary" disabled={!connected() || !!draft()}
                      onPress={() => void openWikiLink(node.attributes?.target ?? "")}>
                      <Text>{node.attributes?.label?.trim() || node.attributes?.target || node.text}</Text>
                    </Button> : null} />
                  <If when={wikiStatus()}><Text accessibilityLiveRegion="polite" class="text-muted-foreground">{wikiStatus()}</Text></If>
                  <Each of={[note().address]} key={addressKey}>
                    {(target) => <MemoryProvenance sdk={props.sdk} kind="note" agentId={target().agent_id} target={target().node_id} />}
                  </Each>
                  <If when={relations().length === 0}><Text class="text-muted-foreground">No links</Text></If>
                  <Each of={relations()}>
                    {(link) => (
                      <If when={link().target} else={<Text class="text-muted-foreground">{link().label}</Text>}>
                        {(target) => (
                          <Button onPress={() => navigateNote(target(), target().node_id)} disabled={!connected() || !!draft()} class="items-start">
                            <Text class="text-foreground">{link().label}</Text>
                          </Button>
                        )}
                      </If>
                    )}
                  </Each>
                  <If when={recentNotes().length > 1}>
                    <Text class="font-semibold text-foreground">{label("最近查看", "Recently viewed")}</Text>
                    <Each of={recentNotes().filter((entry) => addressKey(entry.address) !== addressKey(note().address))} key={(entry) => addressKey(entry.address)}>
                      {(entry) => <Button disabled={!connected() || !!draft()} onPress={() => navigateNote(entry().address, entry().name, true)} class="items-start">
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
