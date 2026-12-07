// Subagent trees (`subagent.tree`), one group per root session, named as the
// Sessions list names it. A group's session opens in Sessions with that
// conversation selected.
import { cleanup, computed, effect, Scroll, signal, Text, View } from "nsh";
import { Button, Progress, Radio, RadioGroup } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelHeader } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { type SessionRow, title } from "./Sessions";

type Node = {
  node_id: string;
  task: string;
  model: string | null;
  lifecycle: string;
  tool_count: number;
  last_tool: string | null;
  elapsed_ms: number;
  result_preview?: string | null;
  child_session?: string | null;
  total_tokens?: number | null;
};

type TranscriptRow = { index: number; role: string; content: string };
type Transcript = { kind: "loading" } | { kind: "ready"; rows: TranscriptRow[] } | { kind: "error"; message: string };

type Translate = (en: string, zh: string) => string;
type Branch = { node: Node; children: Branch[]; rollup: { descendant_count: number; max_depth_from_here: number; hotness: number } };
type Summary = { agents: number; tools: number; active: number; max_depth: number; total_duration_ms: number; depth_counts: number[] };
type Tree = { session: string; roots: Branch[]; summary: Summary };

const filters = [
  { value: "all", label: "All subagents", zh: "全部子 Agent" },
  { value: "running", label: "Running", zh: "运行中" },
  { value: "failed", label: "Failed", zh: "失败" },
  { value: "leaves", label: "Leaves", zh: "叶节点" },
];
const sorts = [
  { value: "status", label: "Status", zh: "状态" },
  { value: "tools", label: "Tool calls", zh: "工具调用" },
  { value: "duration", label: "Duration", zh: "耗时" },
  { value: "depth", label: "Depth", zh: "深度" },
];
const lifecycleLabels: Record<string, string> = {
  running: "运行中", completed: "已完成", failed: "失败", cancelled: "已取消", timed_out: "已超时",
};

function SubagentSummary(props: { summary: () => Summary; t: Translate }) {
  const { summary, t } = props;
  return <View class="gap-1">
    <Text class="text-sm text-foreground">{t(
      `${summary().agents} ${summary().agents === 1 ? "agent" : "agents"} · ${summary().active} active · ${summary().tools} tool calls · max depth ${summary().max_depth}`,
      `${summary().agents} 个 Agent · ${summary().active} 个运行中 · ${summary().tools} 次工具调用 · 最大深度 ${summary().max_depth}`,
    )}</Text>
    <Text class="text-xs text-muted-foreground">{t(`Combined elapsed time · ${summary().total_duration_ms} ms`, `累计耗时 · ${summary().total_duration_ms} ms`)}</Text>
    <View class="flex-row flex-wrap gap-x-3 gap-y-1">
      <Each of={summary().depth_counts.map((count, depth) => ({ count, depth })).filter(({ count }) => count > 0)} key={(entry) => entry.depth}>
        {(entry) => <View class="min-w-16 gap-1">
          <Text class="text-xs text-muted-foreground">{t(`Depth ${entry().depth} · ${entry().count}`, `深度 ${entry().depth} · ${entry().count} 个`)}</Text>
          <Progress value={100 * entry().count / summary().agents}
            accessibilityLabel={t(`Share of agents at depth ${entry().depth}`, `深度 ${entry().depth} 的 Agent 占比`)} />
        </View>}
      </Each>
    </View>
  </View>;
}

function ChildTranscript(props: { sdk: PanelSdk; session: () => string; t: Translate }) {
  const { t } = props;
  const transcript = signal<Transcript>({ kind: "loading" });
  let revision = 0;
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function load() {
    const request = ++revision;
    const session = props.session();
    const current = () => !disposed && request === revision && props.sdk.active() && props.session() === session;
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
        ? t("This account cannot read the child transcript.", "当前账号无权读取子会话记录。")
        : t("Child transcript could not be loaded.", "无法读取子会话记录。") });
    }
  }
  effect(() => { void load(); });
  const rows = () => {
    const value = transcript();
    return value.kind === "ready" ? value.rows : null;
  };
  const error = () => {
    const value = transcript();
    return value.kind === "error" ? value.message : null;
  };
  return <View class="gap-2 border-t border-border pt-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">{t("Child transcript", "子会话记录")}</Text>
      <PanelAction disabled={transcript().kind === "loading"} onPress={() => void load()}><Text>{t("Refresh transcript", "刷新会话记录")}</Text></PanelAction>
    </View>
    <If when={transcript().kind === "loading"}><Text class="text-muted-foreground">{t("Loading child transcript…", "正在加载子会话记录…")}</Text></If>
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <If when={rows()?.length === 0}><Text class="text-muted-foreground">{t("No text in the child transcript.", "子会话没有文本记录。")}</Text></If>
    <Each of={rows() ?? []} key={(row) => row.index}>{(row) => <View class="gap-1">
      <Text class="font-semibold text-muted-foreground">{row().role}</Text>
      <Text class="text-foreground">{row().content}</Text>
    </View>}</Each>
  </View>;
}

function SubagentBranch(props: { branch(): Branch; sdk: PanelSdk; selected: () => string | null; select: (node: string | null) => void; t: Translate }) {
  const { t } = props;
  const node = () => props.branch().node;
  const rollup = () => props.branch().rollup;
  const expanded = () => props.selected() === node().node_id;
  const status = () => node().lifecycle.replaceAll("_", " ");
  const hotness = () => rollup().hotness.toFixed(2);
  return (
    <View class={`${PANEL_CARD} gap-2 p-3`}>
      <Button class="justify-start rounded p-1 active:bg-muted" accessibilityLabel={t(
        `${expanded() ? "Hide" : "Show"} subagent details · ${node().task}`,
        `${expanded() ? "收起" : "展开"}子 Agent 详情 · ${node().task}`,
      )} onPress={() => props.select(expanded() ? null : node().node_id)}>
        <Text class="font-semibold text-foreground">{node().task}</Text>
      </Button>
      <Text class="text-muted-foreground">{t(`${status()} · ${node().tool_count} tool calls`, `${lifecycleLabels[node().lifecycle] ?? status()} · ${node().tool_count} 次工具调用`)}</Text>
      <Progress value={Math.min(100, rollup().hotness * 100 / 6)}
        accessibilityLabel={t(`Branch activity, ${hotness()} tool calls per second`, `分支活跃度，每秒 ${hotness()} 次工具调用`)} />
      <If when={node().model}>{(model) => <Text class="text-muted-foreground">{model()}</Text>}</If>
      <If when={node().last_tool}>{(tool) => <Text class="text-muted-foreground">{t(`Latest tool · ${tool()}`, `最近使用的工具 · ${tool()}`)}</Text>}</If>
      <If when={expanded()}>
        <Text class="text-muted-foreground">{t(`Elapsed · ${node().elapsed_ms} ms`, `耗时 · ${node().elapsed_ms} ms`)}</Text>
        <Text class="text-muted-foreground">{t(`Branch activity · ${hotness()} tool calls/s`, `分支活跃度 · ${hotness()} 次工具调用/秒`)}</Text>
        <If when={rollup().descendant_count > 1}>
          <Text class="text-muted-foreground">{t(`Branch · ${rollup().descendant_count} agents · ${rollup().max_depth_from_here} levels below`,
            `分支 · ${rollup().descendant_count} 个 Agent · 向下 ${rollup().max_depth_from_here} 层`)}</Text>
        </If>
        <If when={node().total_tokens != null}><Text class="text-muted-foreground">{t(`${node().total_tokens} tokens`, `${node().total_tokens} 个 Token`)}</Text></If>
        <If when={node().result_preview}>{(preview) => <Text class="text-foreground">{preview()}</Text>}</If>
        <If when={node().child_session} else={<Text class="text-muted-foreground">{t("No child session was recorded.", "没有子会话记录。")}</Text>}>
          {(session) => <ChildTranscript sdk={props.sdk} session={session} t={t} />}
        </If>
      </If>
      <Each of={props.branch().children} key={(child) => child.node.node_id}>
        {(child) => <SubagentBranch branch={child} sdk={props.sdk} selected={props.selected} select={props.select} t={t} />}
      </Each>
    </View>
  );
}

export function Subagents(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const t: Translate = (en, zh) => props.chinese?.() ? zh : en;
  const nodes = signal<unknown[] | null>(null);
  const sort = signal("status");
  const filter = signal("all");
  const selected = signal<string | null>(null);
  const snapshot = computed(() => {
    const current = nodes();
    return current === null ? null : PanelModel.subagentTrees(current, sort(), filter()) as Tree[] | null;
  });
  const error = signal<string | null>(null);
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
      error.set(null);
    } catch (failure) {
      if (disposed || !sdk.active()) return;
      nodes.set(null);
      error.set(failure instanceof RpcError && failure.code === -32000
        ? t("Subagents are unavailable for this account.", "当前账号无权查看子 Agent。")
        : t("Subagents could not be loaded.", "无法加载子 Agent。"));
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
      <PanelHeader title={t("Subagents", "子 Agent")}>
        <PanelAction onPress={() => void refresh()}><Text>{t("Refresh subagents", "刷新子 Agent")}</Text></PanelAction>
      </PanelHeader>
      <Text class="text-sm text-muted-foreground">{t("Counts cover all visible agents in each session.", "统计涵盖每个会话中所有有权查看的 Agent。")}</Text>
      <RadioGroup accessibilityLabel={t("Filter subagents", "筛选子 Agent")} class="flex-row flex-wrap gap-2">
        <Each of={filters} key={(option) => option.value}>
          {(option) => <Radio checked={filter() === option().value} accessibilityLabel={t(option().label, option().zh)}
            onChange={({ checked }) => { if (checked) filter.set(option().value); }}><Text>{t(option().label, option().zh)}</Text></Radio>}
        </Each>
      </RadioGroup>
      <RadioGroup accessibilityLabel={t("Sort subagents", "排序子 Agent")} class="flex-row flex-wrap gap-2">
        <Each of={sorts} key={(option) => option.value}>
          {(option) => <Radio checked={sort() === option().value} accessibilityLabel={t(option().label, option().zh)}
            onChange={({ checked }) => { if (checked) sort.set(option().value); }}><Text>{t(option().label, option().zh)}</Text></Radio>}
        </Each>
      </RadioGroup>
      <If when={loading()}><Text class="text-muted-foreground">{t("Loading subagents…", "正在加载子 Agent…")}</Text></If>
      <If when={error() ?? (nodes() !== null && snapshot() === null ? t("Subagents could not be loaded.", "无法加载子 Agent。") : null)}>
        {(message) => <Text class="text-destructive">{message()}</Text>}
      </If>
      <If when={sessionsHidden()}>
        <Text class="text-destructive">{t("Sessions is hidden. Show it in Settings to open this conversation.", "会话页已隐藏，请在设置中显示会话页后再打开。")}</Text>
      </If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-3">
          <If when={snapshot()?.length === 0}><Text class="text-muted-foreground">
            {filter() === "all" ? t("No subagents in visible sessions.", "可见会话中没有子 Agent。") : t("No subagents match this filter.", "没有符合筛选条件的子 Agent。")}
          </Text></If>
          <Each of={snapshot() ?? []} key={(tree) => tree.session}>
            {(tree) => <View class={`${PANEL_CARD} gap-2 p-3`}>
              <Button class="justify-start rounded p-1 active:bg-muted"
                accessibilityLabel={t(`Show ${sessionName(tree().session)} in Sessions`, `在会话中打开 ${sessionName(tree().session)}`)}
                onPress={() => sessionsHidden.set(!sdk.navigate("aleph:sessions", { session_key: tree().session }))}>
                <Text class="font-semibold text-foreground">{sessionName(tree().session)}</Text>
              </Button>
              <SubagentSummary summary={() => tree().summary} t={t} />
              <Each of={tree().roots} key={(root) => root.node.node_id}>
                {(root) => <SubagentBranch branch={root} sdk={sdk} selected={selected} select={selected.set} t={t} />}
              </Each>
            </View>}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}
