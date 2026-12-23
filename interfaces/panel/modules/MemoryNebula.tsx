import type { Density } from "../shell/prefs";
import { messageSignal, type MessageRef, type Translator } from "../i18n";
import { cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, untracked, View, type JSX } from "nsh";
import { Button, TextView } from "nsh/base";
import { NebulaModel } from "aleph/panel";
import { RpcError, type PanelRoute, type PanelSdk } from "../shell/sdk";
import {
  NavigationRow, PANEL_PAGE_BODY, PaneFrame, PanelAction, panelCard, PanelEmpty, PanelInput, PanelSlider, PanelStatus, touchLayout,
} from "../ui";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import { ListFilter, type FilterFocusRegistration } from "../shell/ListFilter";
import { MemoryDiagnostics } from "../shell/MemoryDiagnostics";
import { newIdempotencyKey } from "./chatIdempotency";
import { MemoryToolbar, MemoryVault, type createMemoryBatchScopes, type VaultReturnContext } from "./MemoryVault";
import { NebulaCanvas } from "./NebulaCanvas";
import { CuratedMemory } from "./CuratedMemory";
import { isMemoryReadRefused, MemoryProvenance } from "./MemoryProvenance";
import { MemoryWriteLedger } from "./MemoryWriteLedger";
import type { Scene } from "./nebulaViewport";

type NoteAddress = { agent_id: string; node_id: string };
export type NoteRow = { id: string; agent_id?: string; name: string; category: string; path?: string; tags?: string[]; updated_at?: number; link_count?: number };
type GraphWindow = { nodes: NoteRow[]; total?: number; focus?: NoteAddress; truncated?: boolean };
type GraphView = GraphWindow & { scene: Scene; labels: string[]; prominence: number[]; index: Map<string, number>; windowKey: string };
type GraphLoad = { status: "loading"; target?: NoteAddress } | { status: "failed"; target?: NoteAddress; message: string };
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
type VaultNavigation = { phase: "detail" | "neighborhood" | "returning"; context: VaultReturnContext };
type Agent = { id: string; name: string | null; emoji?: string | null; is_default?: boolean };

export function MemoryNebula(props: {
  density?: () => Density;
  sdk: PanelSdk;
  canMutate: () => boolean;
  canDeleteRaw: () => boolean;
  batchScope: ReturnType<typeof createMemoryBatchScopes>;
  route?: () => PanelRoute | null;
  t: Translator;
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
  const vaultNavigation = signal<VaultNavigation | null>(null);
  const returningVault = () => {
    const navigation = vaultNavigation();
    return navigation?.phase === "returning" ? navigation.context : undefined;
  };
  const agents = signal<Agent[]>([]);
  const choosingAgent = signal(false);
  const agentError = signal(false);
  const partition = signal<string | null>(null);
  const activePartition = () => partition() ?? "main";
  const compact = () => horizontalSizeClass() === "compact";
  const menuOpen = signal(true);
  const memoryOverlay = signal<"curated" | "ledger" | "diagnostics" | null>(null);

  function showView(next: MemoryView, navigation: VaultNavigation | null = null) {
    resetSearch();
    vaultNavigation.set(navigation);
    const term = navigation?.phase === "returning" ? navigation.context.term : "";
    appliedQuery.set(term ? { term, generation: searchRequest } : null);
    query.set(term);
    raw.set(false);
    view.set(next);
  }

  function showNeighborhood(target: NoteAddress) {
    const origin = vaultNavigation();
    const context = origin?.phase === "neighborhood" ||
      (origin?.phase === "detail" && addressKey(origin.context.address) === addressKey(target))
      ? origin.context : null;
    const hideDetail = !roomForOverlay();
    showView("galaxy", context && { phase: "neighborhood", context });
    if (hideDetail) clearSelection();
    void loadGraph(target, true);
  }

  function returnToVault() {
    const origin = vaultNavigation();
    if (origin?.phase !== "neighborhood" || origin.context.agentId !== partition() || !current() || draft() || saving()) return;
    clearSelection();
    showView("vault", { phase: "returning", context: origin.context });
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
    vaultNavigation.set(null);
    graphNotesOpen.set(false);
    recentNotes.set([]);
    clearSelection();
    resetSearch();
    appliedQuery.set(null);
    query.set("");
    graphLoad.set(null);
    graph.set(null);
    partition.set(id);
    if (!vault()) void loadGraph();
  }

  const vaultRevision = signal(0);
  const graph = signal<GraphView | null>(null);
  const graphLoad = signal<GraphLoad | null>(null);
  const graphLoading = () => graphLoad()?.status === "loading";
  const graphError = () => {
    const load = graphLoad();
    return load?.status === "failed" ? load.message : null;
  };
  const query = signal("");
  const hits = signal<NoteRow[] | null>(null);
  const searching = signal(false);
  const searchError = signal<string | null>(null);
  const selected = signal<Selected | null>(null);
  const recentNotes = signal<Selected[]>([]);
  const detail = signal<Detail | null>(null);
  const detailError = signal<string | null>(null);
  const wikiStatus = messageSignal(props.t);
  const draft = signal<NoteDraft | null>(null);
  const saving = signal(false);
  const mutationError = signal<string | null>(null);
  const affected = signal<{ address: NoteAddress; failedSource?: NoteAddress } | null>(null);
  const focusRequest = signal<{ index: number; revision: number } | null>(null);
  let searchRequest = 0;
  let detailRequest = 0;
  let wikiRequest = 0;
  let cameraRevision = 0;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const connected = () => props.sdk.connection().state === "connected";
  effect(() => {
    if (!connected()) {
      memoryOverlay.set(null);
      vaultNavigation.set(null);
    }
  });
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
    const load: GraphLoad = { status: "loading", target };
    focusRequest.set(null);
    graphLoad.set(load);
    const isCurrent = () => current() && graphLoad() === load;
    try {
      const params = target ? { limit: 500, focus: target } : { limit: 100, agent_id: agentId };
      const response = await props.sdk.invoke("graph.query", params) as GraphWindow;
      if (!isCurrent()) return;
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
      if (!isCurrent()) return;
      if (vaultNavigation()?.phase === "neighborhood" && isMemoryReadRefused(error, target?.node_id)) {
        vaultNavigation.set(null);
        graph.set(null);
        if (target) recentNotes.update((notes) => notes.filter(({ address }) => addressKey(address) !== addressKey(target)));
        if (!draft() && !saving()) clearSelection();
      }
      graphLoad.set({ status: "failed", target, message: errorMessage(error) });
    } finally {
      if (isCurrent()) graphLoad.set(null);
    }
  }

  function retryGraph() {
    const load = graphLoad();
    if (load?.status === "failed") void loadGraph(load.target, !!load.target);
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
    const navigation = vaultNavigation();
    if (navigation?.phase === "detail" && addressKey(navigation.context.address) !== addressKey(target)) vaultNavigation.set(null);
    // The selection owns both the in-flight neighborhood and its retry.
    const pending = graphLoad()?.target;
    if (pending && addressKey(pending) !== addressKey(target)) graphLoad.set(null);
    focusRequest.set(null);
    const request = ++detailRequest;
    selected.set({ address: target, name });
    detail.set(null);
    detailError.set(null);
    wikiStatus.set("");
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
      if (!current() || request !== detailRequest) return;
      if (isMemoryReadRefused(error, target.node_id)) {
        vaultNavigation.set(null);
        recentNotes.update((notes) => notes.filter(({ address }) => addressKey(address) !== addressKey(target)));
      }
      detailError.set(errorMessage(error));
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
    else if (!snapshot?.focus || addressKey(snapshot.focus) !== addressKey(target)) {
      const load = graphLoad();
      if (load?.status !== "loading" || !load.target || addressKey(load.target) !== addressKey(target)) {
        void loadGraph(target, true);
      }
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
    const ambiguous: MessageRef = { key: "memory.panel.nebula_this_wiki_link_matches_several_notes_select", args: undefined };
    const matches = new Map<string, NoteAddress>();
    wikiStatus.set("");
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
      wikiStatus.set(matches.size > 1 ? ambiguous : { key: "memory.panel.nebula_no_accessible_note_matched_this_wiki_link", args: undefined });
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
    if (vaultNavigation()?.phase === "detail") vaultNavigation.set(null);
    detailRequest += 1;
    if (graphLoad()?.target) graphLoad.set(null);
    focusRequest.set(null);
    selected.set(null);
    detail.set(null);
    detailError.set(null);
    wikiStatus.set("");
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
    if (detailOnly()) clearSelection();
    if (position >= 0) focusIndex(position);
  }

  function relations() {
    const note = detail();
    if (!note) return [];
    const backlinks = new Map(note.backlink_targets?.map((target) => [target.node_id, target]));
    return [
      ...note.backlinks.map((from) => ({ label: `← ${from}`, target: backlinks.get(from) })),
      ...(note.outgoing ?? []).map((link) => ({
        label: props.t("memory.panel.outgoing_link", { title: String(link.label ?? link.to), relation: String(link.relation ? " · " + link.relation : ""), status: String(link.status === "active" ? "" : " · " + link.status) }),
        target: link.status === "active" ? link.target : undefined,
      })),
    ];
  }

  const galaxyWidth = signal<number | null>(null);
  const roomForOverlay = () => !compact() && (galaxyWidth() ?? Infinity) >= 400;
  const detailOnly = () => selected() !== null && (compact() || (!vault() && !roomForOverlay()));
  const returnFromDetail = () => detailOnly() && vaultNavigation()?.phase === "neighborhood";
  const galaxyOverlay = () => !vault() && roomForOverlay();
  const hasStars = () => graph()?.scene.points.some((point) => point !== null) ?? false;
  const showRecent = () => !vault() && connected() && !selected() && (recentNotes().length > 0 || hasStars()) &&
    (galaxyOverlay() || !graphNotesOpen());
  const graphStatus = () => !connected() ? props.t("memory.panel.nebula_memory_connection_unavailable")
    : graphError() ?? (graphLoading() || (!partition() && !agentError()) ? props.t("memory.panel.nebula_loading_graph")
      : agentError() ? props.t("memory.panel.nebula_could_not_load_agents") : props.t("memory.panel.nebula_no_graph_notes"));
  const showGraphMessage = () => !connected() || !hasStars() || graphLoading() || graphError();
  const graphMessage = () => <>
    <Text class={graphNotesOpen() || (connected() && hasStars()) ? "text-foreground" : "text-center text-slate-200"}>{graphStatus()}</Text>
    <If when={graphError()}>
      {/* The status may sit on the dark canvas, so the action keeps an opaque fill. */}
      <PanelAction class="bg-background" onPress={retryGraph}
        ref={(node) => { if (node && graph() && current() && !detailOnly()) node.focus(); }}
        disabled={!connected() || graphLoading()} label={props.t("memory.panel.nebula_retry_graph")} />
    </If>
  </>;
  const agentName = () => agents().find((agent) => agent.id === partition())?.name || partition();
  const agentLabel = (agent: Agent) => `${agent.emoji ? `${agent.emoji} ` : ""}${agent.name || agent.id}`;
  const activeAgentLabel = () => {
    const agent = agents().find((entry) => entry.id === partition());
    return agent ? agentLabel(agent) : partition();
  };
  const sidebar = () => <View class="gap-2 p-2">
    <If when={!compact()}><Text class="text-lg font-semibold text-sidebar-foreground">{props.t("memory.panel.nebula_memory_nebula")}</Text></If>
    <View>
      <NavigationRow density={props.density?.()} label={activeAgentLabel() ? `${props.t("memory.panel.nebula_choose_agent")}: ${activeAgentLabel()}` : props.t("memory.panel.nebula_choose_agent")}
        expanded={choosingAgent()} disabled={!!draft() || !agents().length} onPress={() => choosingAgent.update((open) => !open)}>
        <WorkbenchIcon name="agents" />
        <Text class="flex-1 text-sm text-sidebar-foreground">{activeAgentLabel() ?? props.t("memory.panel.nebula_choose_agent")}</Text>
        <WorkbenchIcon name={choosingAgent() ? "expand" : "collapse"} />
      </NavigationRow>
      <If when={choosingAgent()}><View class="border-l border-sidebar-border pl-1">
        <Each of={agents()} key={(agent) => agent.id}>{(agent) => <NavigationRow density={props.density?.()}
          label={agentLabel(agent())} selected={agent().id === partition()} disabled={!!draft()} onPress={() => changePartition(agent().id)}>
          <Text class="flex-1 text-sm text-sidebar-foreground">{agentLabel(agent())}</Text>
          <If when={agent().id === partition()}><WorkbenchIcon name="check" /></If>
        </NavigationRow>}</Each>
      </View></If>
      <If when={agentError()}><NavigationRow density={props.density?.()} label={props.t("memory.panel.nebula_retry_agents")} onPress={() => void discoverAgents()} /></If>
      <NavigationRow density={props.density?.()} label={props.t("memory.panel.nebula_galaxy")} selected={!vault()} disabled={!!draft()} onPress={() => changeView("galaxy")}>
        <WorkbenchIcon name="galaxy" /><Text class="text-sm text-sidebar-foreground">{props.t("memory.panel.nebula_galaxy")}</Text>
      </NavigationRow>
      <NavigationRow density={props.density?.()} label={props.t("memory.panel.nebula_browse_notes")} selected={vault()} disabled={!!draft()} onPress={() => changeView("vault")}>
        <WorkbenchIcon name="sessions" /><Text class="text-sm text-sidebar-foreground">{props.t("memory.panel.nebula_browse_notes")}</Text>
      </NavigationRow>
    </View>
    <ListFilter label={raw() ? props.t("memory.panel.nebula_search_raw_records") : props.t("memory.panel.nebula_search_notes")}
      value={query} registerFocus={props.registerFilterFocus} onSubmit={() => void search()}
      onChange={(value) => {
        query.set(value);
        if (!vault()) resetSearch();
      }} />
    <If when={query().trim() && partition()}>
      <Text class="px-2 text-xs text-muted-foreground">{props.t("memory.panel.nebula_search_scoped_to")}{agentName()}{props.t("memory.panel.period")}</Text>
    </If>
    <PanelAction onPress={() => void search()} disabled={!partition() || searching()}
      label={raw() ? props.t("memory.panel.nebula_search_records") : props.t("memory.panel.nebula_search")} />
    <If when={!vault()}>
      <View class="gap-1 px-2">
        <Text class="text-sm text-sidebar-foreground">{props.t("memory.panel.nebula_link_density")}</Text>
        <PanelSlider label={props.t("memory.panel.nebula_link_density")} min={0} max={10} step={1} value={density()}
          change={(value) => density.set(value)} />
      </View>
      <NavigationRow density={props.density?.()} label={props.t("memory.panel.nebula_graph_notes")} expanded={graphNotesOpen()}
        onPress={() => graphNotesOpen.update((open) => !open)} />
    </If>
    <NavigationRow density={props.density?.()} label={props.t("memory.panel.nebula_memory_settings")} onPress={props.openMemorySettings}>
      <WorkbenchIcon name="settings" /><Text class="text-sm text-sidebar-foreground">{props.t("memory.panel.nebula_memory_settings")}</Text>
    </NavigationRow>
  </View>;
  effect(() => {
    const publish = props.setSidebarContent;
    if (!publish || compact()) return;
    publish(() => <Scroll class="flex-1 min-h-0" scrollbar>{sidebar()}</Scroll>);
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
    <View class={vault() && touchLayout() ? "min-h-0 min-w-0 flex-1 gap-2 px-4 py-2" : PANEL_PAGE_BODY}>
      <MemoryToolbar>
        <PanelAction disabled={!connected()} onPress={() => memoryOverlay.set("curated")} label={props.t("memory.panel.curated")} />
        <PanelAction disabled={!connected()} onPress={() => memoryOverlay.set("ledger")} label={props.t("memory.panel.show_writes")} />
        <PanelAction disabled={!connected()} expanded={memoryOverlay() === "diagnostics"}
          onPress={() => memoryOverlay.set(memoryOverlay() === "diagnostics" ? null : "diagnostics")}
          label={memoryOverlay() === "diagnostics" ? props.t("memory.panel.hide_diagnostics") : props.t("memory.panel.show_diagnostics")} />
      </MemoryToolbar>
      <If when={memoryOverlay() === "curated" && connected()}>
        <CuratedMemory t={props.t} sdk={props.sdk} agentId={activePartition()} close={() => memoryOverlay.set(null)} />
      </If>
      <If when={memoryOverlay() === "ledger" && connected()}>
        <MemoryWriteLedger t={props.t} sdk={props.sdk} agentId={activePartition()} close={() => memoryOverlay.set(null)} />
      </If>
      <If when={memoryOverlay() === "diagnostics" && connected()}>
        <Scroll class="max-h-96" scrollbar>
          <MemoryDiagnostics t={props.t} sdk={props.sdk} agentId={activePartition()} />
        </Scroll>
      </If>
      <If when={searchError()}>{(message) => <View class="flex-row items-center gap-2">
        <View class="min-w-0 flex-1"><PanelStatus error message={message()} /></View>
        <PanelAction disabled={!connected() || !!draft()} onPress={() => void search()} label={props.t("memory.panel.retry_search")} />
      </View>}</If>
      <If when={searching()}><PanelStatus message={props.t("memory.panel.searching")} /></If>
      <View class={vault() ? "flex-1 min-h-0 flex-col gap-3" : "flex-1 min-h-0 relative"}
        onLayout={({ bounds }) => galaxyWidth.set(bounds.size.width)}>
        <If when={!vault()}>
          <View class={detailOnly() ? "hidden" : "relative flex-1 min-h-0 overflow-hidden rounded-(--radius) bg-[#080818]"}>
            <If when={connected() && hasStars() ? graph() : null}>
              {(snapshot) => <NebulaCanvas t={props.t}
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
                <PanelAction tone="quiet" onPress={() => void loadGraph(graph()?.focus)} disabled={!partition() || !connected() || graphLoading()}
                  label={props.t("memory.panel.nebula_refresh_graph")} />
                <If when={vaultNavigation()?.phase === "neighborhood"}>
                  <PanelAction tone="quiet" onPress={returnToVault} disabled={!connected() || saving() || !!draft()}
                    label={props.t("memory.panel.nebula_back_to_notes")} />
                </If>
                <If when={graph()?.focus}>
                  <PanelAction tone="quiet" onPress={() => {
                    vaultNavigation.set(null);
                    void loadGraph();
                  }} disabled={!connected() || graphLoading()}
                    label={props.t("memory.panel.nebula_back_to_overview")} />
                </If>
              </View>
              <If when={connected() ? graph() : null}>
                {(snapshot) => <View class="ml-auto items-end rounded-(--radius) bg-background px-2 py-1">
                  <Text class="text-sm tabular-nums text-foreground">{snapshot().focus
                    ? `${snapshot().nodes.length} ${props.t("memory.panel.nebula_notes_in_this_neighborhood")}${snapshot().truncated ? props.t("memory.panel.nebula_limited") : ""}`
                    : props.t("memory.panel.graph_summary", { count: String(snapshot().nodes.length), total: String(snapshot().total ?? snapshot().nodes.length) })}</Text>
                  <If when={!snapshot().focus && snapshot().truncated}>
                    <Text class="text-sm text-muted-foreground">{props.t("memory.panel.nebula_overview_limited")}</Text>
                  </If>
                </View>}
              </If>
            </View>
            <If when={!graphNotesOpen() && showGraphMessage()}>
              <View class={connected() && hasStars()
                ? galaxyOverlay() && graphNotesOpen()
                  ? "absolute right-2 top-14 max-w-[58%] items-start gap-1 rounded-(--radius) bg-background p-2"
                  : "absolute left-2 top-14 max-w-[65%] items-start gap-1 rounded-(--radius) bg-background p-2"
                : "absolute left-0 right-0 top-[35%] items-center gap-2 px-8"} accessibilityLiveRegion="polite">
                {graphMessage()}
              </View>
            </If>
          </View>
        </If>
        <If when={!vault() && graphNotesOpen()}>
          <PaneFrame role="detail" detailEdge="none" label={props.t("memory.panel.nebula_graph_notes")}
            class={detailOnly() ? "hidden" : galaxyOverlay()
              ? `absolute left-2 top-14 bottom-28 z-10 w-60 max-w-[37%] p-2 ${panelCard("floating")}`
              : "h-44 border-t p-2"}>
          <If when={showGraphMessage()}>
            <View class="items-start gap-1 bg-background" accessibilityLiveRegion="polite">
              {graphMessage()}
            </View>
          </If>
          <List
            each={hits() ?? graph()?.nodes ?? []}
            keyExtractor={noteKey}
            empty={<PanelEmpty text={hits() ? props.t("memory.panel.no_matches") : graph() ? props.t("memory.panel.nebula_no_graph_notes") : ""} />}
            class="flex-1"
          >
            {(row) => (
              <If when={address(row())} else={<Text class="py-2 text-sm text-muted-foreground">{row().name}</Text>}>
                <NavigationRow label={row().name} onPress={() => selectGraphRow(row())} disabled={!connected() || !!draft()}>
                  <View class="min-w-0 flex-1">
                    <Text class="text-sm text-foreground">{row().name}</Text>
                    <Text class="text-xs text-muted-foreground">{`${row().agent_id} · ${row().category}`}</Text>
                  </View>
                </NavigationRow>
              </If>
            )}
          </List>
          </PaneFrame>
        </If>
        <If when={vault()}>
          <View class={detailOnly() ? "hidden" : "flex-1 min-h-0 min-w-0"}>
            <MemoryVault sdk={props.sdk} t={props.t} refreshGeneration={vaultRevision} editing={() => !!draft()} batchScope={props.batchScope}
              agentId={partition} appliedQuery={appliedQuery} raw={raw} compact={compact}
              returnContext={returningVault()}
              onReadRefused={() => {
                vaultNavigation.set(null);
                if (!draft() && !saving()) clearSelection();
              }}
              canDeleteNote={props.canMutate} canDeleteRaw={props.canDeleteRaw} onDeleteSettled={refreshBatch}
              onChangeCollection={(next) => {
                vaultNavigation.set(null);
                clearSelection();
                resetSearch();
                appliedQuery.set(null);
                query.set("");
                raw.set(next);
              }}
              onSelect={(origin, name) => {
                if (draft() || saving() || !current()) return;
                vaultNavigation.set({ phase: "detail", context: origin });
                navigateNote(origin.address, name);
              }} />
          </View>
        </If>
        <If when={showRecent()}>
          <PaneFrame role="detail" detailEdge={galaxyOverlay() ? "none" : "top"}
            class={galaxyOverlay() ? `absolute bottom-2 right-2 w-56 max-h-40 max-w-[42%] ${panelCard("floating")}` : "max-h-28"}>
            <Scroll scrollbar class="min-h-0" contentClass="gap-1 p-2">
              <If when={recentNotes().length} else={<Text class="text-sm text-muted-foreground">
                {props.t("memory.panel.nebula_select_a_note_in_the_graph_to")}
              </Text>}>
                <Text class="text-sm font-semibold text-foreground">{props.t("memory.panel.nebula_recently_viewed")}</Text>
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
              label={props.t("memory.panel.nebula_note_details")}
              class={galaxyOverlay() ? `absolute bottom-2 right-2 z-10 h-96 max-h-[65%] w-72 max-w-[60%] ${panelCard("floating")}` : "flex-1"}>
              <Scroll scrollbar class="flex-1 min-h-0" contentClass="gap-2 p-3">
                <View class="flex-row flex-wrap items-center gap-2">
                  <If when={returnFromDetail()}>
                    <PanelAction tone="quiet" onPress={returnToVault} disabled={!connected() || saving() || !!draft()}
                      label={props.t("memory.panel.nebula_back_to_notes")} />
                  </If>
                  <PanelAction tone="quiet" onPress={clearSelection} disabled={saving() || !!draft()}
                    label={detailOnly() && !returnFromDetail() ? props.t("memory.panel.nebula_back_to_notes") : props.t("memory.panel.nebula_close_note")} />
                  <Text class="flex-1 text-base font-medium text-foreground">{note().name}</Text>
                  <If when={!vault() && selectedIndex() >= 0}>
                    <PanelAction onPress={centerSelected} disabled={!connected() || graphLoading() || !!draft()} label={props.t("memory.panel.center")} />
                  </If>
                  <If when={!vault()}>
                    <PanelAction onPress={() => showView("vault")} disabled={!!draft()}
                      label={props.t("memory.panel.nebula_view_in_list")} />
                  </If>
                  <If when={vault() || graph()?.focus?.agent_id !== note().address.agent_id || graph()?.focus?.node_id !== note().address.node_id}>
                    <PanelAction onPress={() => showNeighborhood(note().address)} disabled={!connected() || graphLoading() || !!draft()} label={props.t("memory.panel.neighborhood")} />
                  </If>
                </View>
                <If when={!vault() && selectedIndex() < 0}>
                  <PanelStatus message={props.t("memory.panel.outside_graph")} />
                </If>
                <If when={detailError()}>{(message) =>
                  <View class="flex-row items-center gap-2">
                    <View class="flex-1"><PanelStatus error message={message()} /></View>
                    <PanelAction onPress={() => void select(note().address, note().name)} disabled={!connected() || saving()}
                      label={props.t("memory.panel.retry_note")} />
                  </View>}
                </If>
                <If when={props.canMutate() && !!detail()?.revision && !draft()}>
                  <View class="flex-row flex-wrap gap-2">
                    <PanelAction onPress={() => startDraft("update")} disabled={!connected()} label={props.t("memory.panel.edit_markdown")} />
                    <PanelAction onPress={() => startDraft("rename")} disabled={!connected()} label={props.t("memory.panel.rename")} />
                    <PanelAction tone="danger" onPress={() => startDraft("delete")} disabled={!connected()} label={props.t("memory.panel.delete")} />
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
                          accessibilityLabel={pending().action === "update" ? props.t("memory.panel.markdown") : props.t("memory.panel.new_title")}
                          readonly={saving() || !!affected()}
                        />
                      }>
                        <Text class="text-sm text-foreground">{props.t("memory.panel.delete")}{note().name}?</Text>
                      </If>
                      <If when={mutationError()}>{(message) => <>
                        <PanelStatus error message={message()} />
                        <PanelAction class="self-start" onPress={() => void select(affected()?.address ?? pending().address, note().name)}
                          disabled={!connected() || saving()} label={affected() ? props.t("memory.panel.reload_affected") : props.t("memory.panel.reload")} />
                        <If when={affected()?.failedSource}>
                          {(source) => <PanelAction class="self-start" onPress={() => void select(source(), source().node_id)}
                            disabled={!connected() || saving()} label={props.t("memory.panel.backlink")} />}
                        </If>
                      </>}</If>
                      <If when={!affected() && draftMatchesNote() && !!detail()?.revision && pending().revision !== detail()?.revision}>
                        <PanelAction class="self-start" onPress={useCurrentRevision} disabled={saving()} label={props.t("memory.panel.use_revision")} />
                      </If>
                      <View class="flex-row gap-2">
                        <PanelAction tone={pending().action === "delete" ? "danger" : "primary"} busy={saving()}
                          onPress={() => void submitDraft()} disabled={!canSubmitDraft()}
                          label={saving() ? props.t("memory.panel.saving") : affected() && pending().action === "rename" ? props.t("memory.panel.resume") : pending().action === "delete" ? props.t("memory.panel.confirm_delete") : props.t("memory.panel.save")} />
                        <PanelAction tone="quiet" onPress={cancelDraft} disabled={saving()} label={props.t("common.cancel")} />
                      </View>
                    </View>
                  )}
                </If>
                <If when={detail()} else={<If when={!detailError() && connected()}><PanelStatus message={props.t("memory.panel.loading_note")} /></If>}>
                  <View class="gap-1">
                    <Text class="text-sm font-semibold text-foreground">{detail()?.node.category}</Text>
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
                  <If when={wikiStatus()}>{(message) => <PanelStatus message={message()} />}</If>
                  <Each of={[note().address]} key={addressKey}>
                    {(target) => <MemoryProvenance t={props.t} sdk={props.sdk} kind="note" agentId={target().agent_id} target={target().node_id}
                      onReadRefused={() => vaultNavigation.set(null)} />}
                  </Each>
                  <If when={relations().length === 0}><PanelStatus message={props.t("memory.panel.no_links")} /></If>
                  <Each of={relations()}>
                    {(link) => (
                      <If when={link().target} else={<Text class="text-sm text-muted-foreground">{link().label}</Text>}>
                        {(target) => (
                          <PanelAction tone="quiet" class="self-start" onPress={() => navigateNote(target(), target().node_id)}
                            disabled={!connected() || !!draft()} label={link().label} />
                        )}
                      </If>
                    )}
                  </Each>
                  <If when={recentNotes().length > 1}>
                    <Text class="text-sm font-semibold text-foreground">{props.t("memory.panel.nebula_recently_viewed")}</Text>
                    <Each of={recentNotes().filter((entry) => addressKey(entry.address) !== addressKey(note().address))} key={(entry) => addressKey(entry.address)}>
                      {(entry) => <PanelAction tone="quiet" class="self-start" disabled={!connected() || !!draft()}
                        onPress={() => navigateNote(entry().address, entry().name, true)} label={entry().name} />}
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
        <PanelAction tone="quiet" class="self-start" accessibilityLabel={props.t("memory.panel.nebula_memory_menu")}
          accessibilityState={{ expanded: menuOpen() }} onPress={() => menuOpen.update((open) => !open)}
          label={props.t("memory.panel.nebula_memory_nebula")} />
        <If when={menuOpen()}>{sidebar()}</If>
      </If>}>
        <PaneFrame role="navigation" class="w-52" label={props.t("memory.panel.nebula_memory_navigation")}>{sidebar()}</PaneFrame>
      </If>
    </If>
    {workspace}
  </View>;
}
