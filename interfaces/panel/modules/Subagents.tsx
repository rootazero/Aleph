import { messageSignal, type MessageRef, type Translator } from "../i18n";
// Subagent trees (`subagent.tree`), one group per root session, named as the
// Sessions list names it. A group's session opens in Sessions with that
// conversation selected.
import { cleanup, computed, effect, Scroll, signal, Text, token, View, type ViewRef } from "nsh";
import { Progress } from "nsh/base";
import { PanelModel } from "aleph/panel";
import {
  PANEL_PAGE_BODY, NavigationRow, PanelAction, PanelEmpty, PanelHeader, PanelListDetail, PanelRadio, PanelRadioGroup,
  PanelSection, PanelStatus
} from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { type SessionRow, title } from "./Sessions";

type Node = {
  node_id: string;
  task: string;
  model: string | null;
  lifecycle: string;
  tool_count: number;
  last_tool: string | null;
  last_activity?: string | null;
  elapsed_ms: number;
  result_preview?: string | null;
  child_session?: string | null;
  total_tokens?: number | null;
};

type TranscriptRow = { index: number; role: string; content: string };
type Transcript = { kind: "loading" } | { kind: "ready"; rows: TranscriptRow[] } | { kind: "error"; message: MessageRef };

type Branch = { node: Node; children: Branch[]; rollup: { descendant_count: number; max_depth_from_here: number; hotness: number } };
type Summary = { agents: number; tools: number; active: number; max_depth: number; total_duration_ms: number; depth_counts: number[] };
type Tree = { session: string; roots: Branch[]; summary: Summary };

const filters = [
  { value: "all", label: (t: Translator) => t("agents.panel.subagent_all") },
  { value: "running", label: (t: Translator) => t("agents.panel.subagent_running") },
  { value: "failed", label: (t: Translator) => t("agents.panel.subagent_failed") },
  { value: "leaves", label: (t: Translator) => t("agents.panel.subagent_leaves") },
];
const sorts = [
  { value: "status", label: (t: Translator) => t("agents.panel.trace_status") },
  { value: "tools", label: (t: Translator) => t("agents.panel.subagent_tools") },
  { value: "duration", label: (t: Translator) => t("agents.panel.trace_duration") },
  { value: "depth", label: (t: Translator) => t("agents.panel.subagent_depth") },
];
const lifecycleVisuals: Record<string, { glyph: string; role: "tr-tool-running" | "tr-tool-ok" | "tr-tool-err" | "tr-tool-pending" }> = {
  running: { glyph: "●", role: "tr-tool-running" },
  completed: { glyph: "✓", role: "tr-tool-ok" },
  failed: { glyph: "✗", role: "tr-tool-err" },
  cancelled: { glyph: "⊘", role: "tr-tool-pending" },
  timed_out: { glyph: "⌛", role: "tr-tool-err" },
};
function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.floor(ms / 1000);
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}
function formatTokens(count: number) {
  if (count < 1000) return `${count}`;
  if (count < 10000) return `${(count / 1000).toFixed(1)}k`;
  if (count < 1000000) return `${Math.floor(count / 1000)}k`;
  return count < 10000000 ? `${(count / 1000000).toFixed(1)}M` : `${Math.floor(count / 1000000)}M`;
}
const branchKeys = ["arrowup", "arrowdown", "arrowleft", "arrowright"];
const nodeKey = (session: string, node: string) => JSON.stringify([session, node]);
function depthSparkline(counts: number[]) {
  const max = Math.max(0, ...counts);
  return max === 0 ? "" : counts.map((count) => count === 0 ? " " : "▁▂▃▄▅▆▇█"[Math.round(count / max * 7)]).join("");
}
function branchHeatColor(hotness: number) {
  const heat = Math.max(0, Math.min(1, hotness / 6));
  return `rgb(${Math.floor(40 + heat * 200)}, ${Math.floor(90 + Math.max(0, 1 - Math.abs(heat - 0.5) * 2) * 90)}, ${Math.floor(200 - heat * 170)})`;
}
function activity(node: Node, t: Translator) {
  const current = node.lifecycle === "running" ? node.last_activity : null;
  if (node.last_tool && (!current || ["tool_called", "tool_returned"].includes(current)))
    return t("agents.panel.subagent_latest_tool_last_tool", { last_tool: String(node.last_tool) });
  if (current === "llm_thinking") return t("agents.panel.subagent_thinking");
  return current ?? "";
}

function lifecycleLabel(state: string, t: Translator) {
  switch (state) {
    case "running": return t("agents.panel.state_running");
    case "completed": return t("agents.panel.state_completed");
    case "failed": return t("agents.panel.state_failed");
    case "cancelled": return t("agents.panel.state_cancelled");
    case "timed_out": return t("agents.panel.state_timed_out");
    default: return state;
  }
}

function SubagentSummary(props: { summary: () => Summary; t: Translator; allSessions?: boolean }) {
  const { summary, t } = props;
  return <View class="gap-1">
    <If when={props.allSessions}>
      <Text class="text-sm font-semibold text-foreground">{t("agents.panel.subagent_all_visible_sessions")}</Text>
    </If>
    <Text class="text-sm text-foreground">{t("agents.panel.subagent_summary", { count: summary().agents, active: String(summary().active), tools: t("agents.panel.subagent_tool_count_tool_calls", { tool_count: summary().tools }), depth: String(summary().max_depth) })}</Text>
    <Text class="text-xs text-muted-foreground">{t("agents.panel.subagent_combined_elapsed_time_value1", { value1: String(formatDuration(summary().total_duration_ms)) })}</Text>
    <If when={props.allSessions} else={<View class="flex-row flex-wrap gap-x-3 gap-y-1">
      <Each of={summary().depth_counts.map((count, depth) => ({ count, depth })).filter(({ count }) => count > 0)} key={(entry) => entry.depth}>
        {(entry) => <View class="min-w-16 gap-1">
          <Text class="text-xs text-muted-foreground">{t("agents.panel.subagent_depth_depth_count", { depth: String(entry().depth), count: String(entry().count) })}</Text>
          <Progress value={100 * entry().count / summary().agents}
            accessibilityLabel={t("agents.panel.subagent_share_of_agents_at_depth_depth", { depth: String(entry().depth) })} />
        </View>}
      </Each>
    </View>}>
      <Text class="font-mono text-sm text-muted-foreground" accessibilityLabel={t("agents.panel.subagent_agent_depth_distribution")}>
        {depthSparkline(summary().depth_counts)}
      </Text>
    </If>
  </View>;
}

// A transcript is mounted by session identity; progress updates must not reload it.
function ChildTranscript(props: { sdk: PanelSdk; session: string; currentSession: () => string | null | undefined; t: Translator }) {
  const { t } = props;
  const transcript = signal<Transcript>({ kind: "loading" });
  let revision = 0;
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function load() {
    const request = ++revision;
    const session = props.session;
    const current = () => !disposed && request === revision && props.sdk.active() && props.currentSession() === session;
    transcript.set({ kind: "loading" });
    try {
      const history = await props.sdk.invoke("chat.history", { session_key: session, limit: 50 }) as {
        session_key?: string;
        messages?: { role?: unknown; content?: unknown }[];
      } | null;
      if (!current()) return;
      if (history?.session_key !== session || !Array.isArray(history.messages)) throw new Error("Invalid history reply");
      const rows = history.messages.flatMap((message, index) =>
        typeof message?.role === "string" && typeof message.content === "string" && message.content.length > 0
          ? [{ index, role: message.role, content: message.content }]
          : []);
      transcript.set({ kind: "ready", rows });
    } catch (failure) {
      if (current()) transcript.set({ kind: "error", message: failure instanceof RpcError && failure.code === -32000
        ? { key: "agents.panel.subagent_this_account_cannot_read_the_child", args: undefined }
        : { key: "agents.panel.subagent_child_transcript_could_not_be_loaded", args: undefined } });
    }
  }
  effect(() => { void load(); });
  const rows = () => {
    const value = transcript();
    return value.kind === "ready" ? value.rows : null;
  };
  const error = () => {
    const value = transcript();
    return value.kind === "error" ? t(value.message) : null;
  };
  return <View class="gap-2 border-t border-border pt-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">{t("agents.panel.subagent_child_transcript")}</Text>
      <PanelAction disabled={transcript().kind === "loading"} onPress={() => void load()}><Text>{t("agents.panel.subagent_refresh_transcript")}</Text></PanelAction>
    </View>
    <If when={transcript().kind === "loading"}><PanelStatus message={t("agents.panel.subagent_loading_child_transcript")} /></If>
    <If when={error()}>{(message) => <PanelStatus message={message()} error />}</If>
    <If when={rows()?.length === 0}><Text class="text-muted-foreground">{t("agents.panel.subagent_no_text_in_the_child_transcript")}</Text></If>
    <Each of={rows() ?? []} key={(row) => row.index}>{(row) => <View class="gap-1">
      <Text class="font-semibold text-muted-foreground">{row().role}</Text>
      <Text class="text-foreground">{row().content}</Text>
    </View>}</Each>
  </View>;
}

type Selection = { session: string; node: string };
type TreeControls = {
  selected: () => Selection | null;
  select: (selection: Selection) => void;
  collapsed: () => Set<string>;
  toggle: (key: string) => void;
  move: (key: string, direction: string) => void;
  rowRefs: Map<string, ViewRef>;
  t: Translator;
};

function SubagentBranch(props: { branch(): Branch; session: string; nested?: boolean; controls: TreeControls }) {
  const { t } = props.controls;
  const node = () => props.branch().node;
  const key = () => nodeKey(props.session, node().node_id);
  const expanded = () => !props.controls.collapsed().has(key());
  const mountedKey = key();
  cleanup(() => props.controls.rowRefs.delete(mountedKey));
  return <View class={props.nested ? "ml-3 gap-1 border-l border-border pl-2" : "gap-1"}>
    <View class="flex-row items-start gap-1" captureKeys={branchKeys}
      onKeyDown={({ key: direction }) => props.controls.move(key(), direction)}>
      <If when={props.branch().children.length > 0}>
        <PanelAction tone="quiet" expanded={expanded()} accessibilityLabel={expanded() ? t("agents.panel.collapse_branch", { task: String(node().task) }) : t("agents.panel.expand_branch", { task: String(node().task) })} onPress={() => props.controls.toggle(key())}><Text>{expanded() ? "▾" : "▸"}</Text></PanelAction>
      </If>
      <NavigationRow label={t("agents.panel.subagent_show_subagent_details_task", { task: String(node().task) })}
        class="min-w-0 flex-1" selected={props.controls.selected()?.session === props.session && props.controls.selected()?.node === node().node_id}
        onPress={() => props.controls.select({ session: props.session, node: node().node_id })}
        buttonRef={(ref) => props.controls.rowRefs.set(key(), ref)}>
        <View class="min-w-0 flex-1 gap-1">
          <View class="flex-row items-center gap-2">
            <If when={props.nested}><Text class="font-mono text-muted-foreground">└─</Text></If>
            <Text style={{ color: token(lifecycleVisuals[node().lifecycle]?.role ?? "muted-foreground") }}>
              {lifecycleVisuals[node().lifecycle]?.glyph ?? "○"}
            </Text>
            <View class="h-3 w-1 rounded" style={{ backgroundColor: branchHeatColor(props.branch().rollup.hotness) }} />
            <Text class="min-w-0 flex-1 truncate font-semibold text-foreground">{node().task}</Text>
          </View>
          <Text class="text-xs text-muted-foreground">{t("agents.panel.lifecycle_calls", { state: String(lifecycleLabel(node().lifecycle, t)), count: node().tool_count })}</Text>
          <Text class="font-mono text-xs text-muted-foreground">{[
            node().model, node().total_tokens != null ? t("agents.panel.subagent_tokens", { count: node().total_tokens!, formatted: formatTokens(node().total_tokens!) }) : null,
            formatDuration(node().elapsed_ms),
          ].filter(Boolean).join(" · ")}</Text>
          <If when={activity(node(), t)}>{(value) => <Text class="text-xs text-muted-foreground">{value()}</Text>}</If>
          <Text class="text-xs text-muted-foreground">{t("agents.panel.subagent_branch_activity_value1_tool_calls_s", { value1: String(props.branch().rollup.hotness.toFixed(2)) })}</Text>
          <If when={props.branch().rollup.descendant_count > 1}>
            <Text class="text-xs text-muted-foreground">{t("agents.panel.subagent_descendant_count_agents_in_branch", { descendant_count: props.branch().rollup.descendant_count })}</Text>
          </If>
          <If when={node().result_preview}>{(preview) => <Text class="truncate text-xs text-muted-foreground">→ {preview()}</Text>}</If>
        </View>
      </NavigationRow>
    </View>
    <If when={expanded()}>
      <Each of={props.branch().children} key={(child) => child.node.node_id}>
        {(child) => <SubagentBranch branch={child} session={props.session} nested controls={props.controls} />}
      </Each>
    </If>
  </View>;
}

function SubagentDetail(props: { branch(): Branch; sdk: PanelSdk; t: Translator }) {
  const { t } = props;
  const node = () => props.branch().node;
  const transcriptSession = signal<string | null>(null);
  effect(() => { if (transcriptSession() && transcriptSession() !== node().child_session) transcriptSession.set(null); });
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
    <Text class="font-semibold text-foreground">{node().task}</Text>
    <Text style={{ color: token(lifecycleVisuals[node().lifecycle]?.role ?? "muted-foreground") }}>{lifecycleVisuals[node().lifecycle]?.glyph} {lifecycleLabel(node().lifecycle, t)}</Text>
    <If when={node().model}>{(model) => <Text class="text-muted-foreground">{t("agents.panel.subagent_model_model", { model: String(model()) })}</Text>}</If>
    <Text class="text-muted-foreground">{t("agents.panel.subagent_tool_count_tool_calls", { tool_count: node().tool_count })}</Text>
    <Text class="text-muted-foreground">{t("agents.panel.subagent_elapsed_value1", { value1: String(formatDuration(node().elapsed_ms)) })}</Text>
    <If when={node().total_tokens != null}><Text class="text-muted-foreground">{t("agents.panel.subagent_tokens", { count: node().total_tokens!, formatted: formatTokens(node().total_tokens!) })}</Text></If>
    <If when={activity(node(), t)}>{(value) => <Text class="text-muted-foreground">{value()}</Text>}</If>
    <Text class="text-muted-foreground">{t("agents.panel.subagent_branch", {
      agents: t("agents.panel.branch_agents", { count: props.branch().rollup.descendant_count }),
      levels: t("agents.panel.branch_levels", { count: props.branch().rollup.max_depth_from_here }),
    })}</Text>
    <Text class="text-muted-foreground">{t("agents.panel.subagent_branch_activity_value1_tool_calls_s", { value1: String(props.branch().rollup.hotness.toFixed(2)) })}</Text>
    <If when={node().result_preview}>{(preview) => <Text class="text-foreground">{preview()}</Text>}</If>
    <If when={node().child_session} else={<PanelStatus message={t("agents.panel.subagent_no_child_session_was_recorded")} />}>
      <If when={!transcriptSession()}>
        <PanelAction onPress={() => transcriptSession.set(node().child_session ?? null)}><Text>{t("agents.panel.subagent_open_transcript")}</Text></PanelAction>
      </If>
    </If>
    <Each of={transcriptSession() ? [transcriptSession()!] : []} key={(session) => session}>
      {(session) => <ChildTranscript sdk={props.sdk} session={session()} currentSession={() => node().child_session} t={t} />}
    </Each>
  </View></Scroll>;
}

export function Subagents(props: { sdk: PanelSdk; t: Translator; compact?: boolean }) {
  const { sdk } = props;
  const { t } = props;
  const nodes = signal<unknown[] | null>(null);
  const sort = signal("status");
  const filter = signal("all");
  const selected = signal<Selection | null>(null);
  const collapsed = signal(new Set<string>());
  const rowRefs = new Map<string, ViewRef>();
  let focusKey: string | null = null;
  const controls: TreeControls = {
    selected, collapsed, rowRefs, t, move: moveBranchFocus,
    select: (selection) => {
      focusKey = nodeKey(selection.session, selection.node);
      const current = selected();
      selected.set(current?.session === selection.session && current.node === selection.node ? null : selection);
    },
    toggle: (key) => collapsed.update((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key); else next.add(key);
      return next;
    }),
  };
  const allSessions = computed(() => {
    const current = nodes();
    return current?.length ? PanelModel.subagentSummary(current) as Summary | null : null;
  });
  const snapshot = computed(() => {
    const current = nodes();
    return current === null ? null : PanelModel.subagentTrees(current, sort(), filter()) as Tree[] | null;
  });
  function moveBranchFocus(key: string, direction: string) {
    const closed = collapsed();
    const visible: { key: string; parent?: string; firstChild?: string }[] = [];
    function collect(branches: Branch[], session: string, parent?: string) {
      for (const branch of branches) {
        const key = nodeKey(session, branch.node.node_id);
        const child = branch.children[0];
        visible.push({ key, parent, firstChild: child && nodeKey(session, child.node.node_id) });
        if (!closed.has(key)) collect(branch.children, session, key);
      }
    }
    for (const tree of snapshot() ?? []) collect(tree.roots, tree.session);
    const index = visible.findIndex((entry) => entry.key === key);
    const row = visible[index];
    if (!row) return;
    let next: string | undefined;
    switch (direction.toLowerCase()) {
      case "arrowup": next = visible[index - 1]?.key; break;
      case "arrowdown": next = visible[index + 1]?.key; break;
      case "arrowleft":
        if (row.firstChild && !closed.has(key)) controls.toggle(key);
        else next = row.parent;
        break;
      case "arrowright":
        if (row.firstChild && closed.has(key)) controls.toggle(key);
        else next = row.firstChild;
        break;
    }
    if (next) rowRefs.get(next)?.focus();
  }

  const selectedBranch = computed(() => {
    const selection = selected();
    if (!selection || !sdk.active()) return null;
    const tree = snapshot()?.find((tree) => tree.session === selection.session);
    const find = (branches: Branch[]): Branch | null => {
      for (const branch of branches) {
        if (branch.node.node_id === selection.node) return branch;
        if (!collapsed().has(nodeKey(selection.session, branch.node.node_id))) {
          const child = find(branch.children);
          if (child) return child;
        }
      }
      return null;
    };
    return tree ? find(tree.roots) : null;
  });
  effect(() => { if (selected() && !selectedBranch()) selected.set(null); });
  const error = messageSignal(t);
  const loading = signal(false);
  const sessionsHidden = signal(false);
  // Session key → its name in `sessions.list`. A session missing there (or a
  // list that could not be read) keeps its key as the group's name. Read on
  // every mount: the shell mounts one tab at a time, so returning here after a
  // rename in Sessions or Chat reads the new title. Keep it per mount. A
  // rename or delete made elsewhere while this is open arrives as
  // `stream.session_updated` (see `stopRenames`).
  const sessionNames = signal(new Map<string, string>());
  const sessionName = (key: string) => sessionNames().get(key) ?? key;
  let disposed = false;
  let pending = false;

  async function refresh() {
    if (disposed || !sdk.active()) return;
    if (loading()) {
      pending = true;
      return;
    }
    loading.set(true);
    try {
      const [result, listed] = await Promise.all([
        sdk.invoke("subagent.tree") as Promise<{ nodes: unknown[] }>,
        (sdk.invoke("sessions.list") as Promise<{ sessions?: SessionRow[] } | null>).catch(() => null),
      ]);
      if (disposed || !sdk.active()) return;
      if (!Array.isArray(result.nodes)) throw new Error("Invalid subagent snapshot");
      nodes.set(result.nodes);
      if (listed?.sessions) sessionNames.set(new Map(listed.sessions.map((row) => [row.key, title(row)])));
      error.set("");
    } catch (failure) {
      if (disposed || !sdk.active()) return;
      nodes.set(null);
      error.set(failure instanceof RpcError && failure.code === -32000
        ? { key: "agents.panel.subagent_subagents_are_unavailable_for_this_account", args: undefined }
        : { key: "agents.panel.subagent_subagents_could_not_be_loaded", args: undefined });
    } finally {
      if (!disposed) {
        loading.set(false);
        if (pending) {
          pending = false;
          void refresh();
        }
      }
    }
  }

  const stopTree = sdk.on("run.subagent_tree", () => void refresh());
  const stopGaps = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void refresh();
  });
  // The Gateway announces a rename or delete with `stream.session_updated`
  // and no `origin_run_id`; a frame that names a run is a turn finishing,
  // which changes no title. Only a conversation shown here is worth a refetch.
  const stopRenames = sdk.on("stream.session_updated", ({ data }) => {
    const update = data as { session_key?: unknown; origin_run_id?: unknown } | null;
    if (typeof update?.session_key !== "string" || update.origin_run_id) return;
    const key = update.session_key;
    if (snapshot()?.some((tree) => tree.session === key)) void refresh();
  });
  cleanup(() => {
    disposed = true;
    stopTree();
    stopGaps();
    stopRenames();
  });
  void refresh();

  return (
    <View class={PANEL_PAGE_BODY}>
      <PanelHeader title={t("agents.panel.subagent_subagents")}>
        <PanelAction onPress={() => void refresh()} label={t("agents.panel.subagent_refresh_subagents")} />
      </PanelHeader>
      <Text class="text-sm text-muted-foreground">{t("agents.panel.subagent_counts_cover_all_visible_agents_in")}</Text>
      <PanelRadioGroup label={t("agents.panel.subagent_filter_subagents")} axis="horizontal">
        <Each of={filters} key={(option) => option.value}>
          {(option) => <PanelRadio label={option().label(t)} checked={filter() === option().value}
            choose={() => filter.set(option().value)} />}
        </Each>
      </PanelRadioGroup>
      <PanelRadioGroup label={t("agents.panel.subagent_sort_subagents")} axis="horizontal">
        <Each of={sorts} key={(option) => option.value}>
          {(option) => <PanelRadio label={option().label(t)} checked={sort() === option().value}
            choose={() => sort.set(option().value)} />}
        </Each>
      </PanelRadioGroup>
      <If when={loading()}><PanelStatus message={t("agents.panel.subagent_loading_subagents")} /></If>
      <If when={error() || (nodes() !== null && snapshot() === null ? t("agents.panel.subagent_subagents_could_not_be_loaded") : null)}>
        {(message) => <PanelStatus message={message()} error />}
      </If>
      <If when={sessionsHidden()}>
        <PanelStatus error message={t("agents.panel.subagent_the_dashboard_session_directory_is_unavailable")} />
      </If>
      <PanelListDetail id="subagents" compact={props.compact} selected={() => selectedBranch() !== null}
        detailLabel={t("agents.panel.subagent_subagent_details")} backLabel={t("agents.panel.subagent_back_to_subagents")}
        back={() => selected.set(null)} returnFocus={() => { if (focusKey) rowRefs.get(focusKey)?.focus(); }}
        list={() => <Scroll class="min-h-0 flex-1" scrollbar>
        <View class="gap-3">
          <If when={allSessions()}>{(summary) => <SubagentSummary summary={summary} t={t} allSessions />}</If>
          <If when={snapshot()?.length === 0}>
            <PanelEmpty text={filter() === "all" ? t("agents.panel.subagent_no_subagents_in_visible_sessions") : t("agents.panel.subagent_no_subagents_match_this_filter")} />
          </If>
          <Each of={snapshot() ?? []} key={(tree) => tree.session}>
            {(tree) => <PanelSection>
              <PanelAction tone="quiet" class="justify-start self-start"
                accessibilityLabel={t("agents.panel.subagent_show_value1_in_sessions", { value1: String(sessionName(tree().session)) })}
                onPress={() => sessionsHidden.set(!sdk.navigate("aleph:overview", { section: "sessions", session_key: tree().session }))}>
                <Text class="text-sm font-semibold text-foreground">{sessionName(tree().session)}</Text>
              </PanelAction>
              <SubagentSummary summary={() => tree().summary} t={t} />
              <Each of={tree().roots} key={(root) => root.node.node_id}>
                {(root) => <SubagentBranch branch={root} session={tree().session} controls={controls} />}
              </Each>
            </PanelSection>}
          </Each>
        </View>
      </Scroll>}
        detail={() => <Each of={selected() && selectedBranch() ? [{ selection: selected()!, branch: selectedBranch()! }] : []} key={(entry) => nodeKey(entry.selection.session, entry.selection.node)}>
          {(entry) => <SubagentDetail branch={() => entry().branch} sdk={sdk} t={t} />}
        </Each>} />
    </View>
  );
}
