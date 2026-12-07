// Subagent trees (`subagent.tree`), one group per root session, named as the
// Sessions list names it. A group's session opens in Sessions with that
// conversation selected.
import { cleanup, computed, effect, Scroll, signal, Text, View } from "nsh";
import { Button, Radio, RadioGroup } from "nsh/base";
import { PanelModel } from "aleph/panel";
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

type Branch = { node: Node; children: Branch[] };
type Tree = { session: string; roots: Branch[] };

const filters = [
  { value: "all", label: "All subagents" },
  { value: "running", label: "Running" },
  { value: "failed", label: "Failed" },
  { value: "leaves", label: "Leaves" },
];
const sorts = [
  { value: "status", label: "Status" },
  { value: "tools", label: "Tool calls" },
  { value: "duration", label: "Duration" },
  { value: "depth", label: "Depth" },
];

function ChildTranscript(props: { sdk: PanelSdk; session: () => string }) {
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
        ? "This account cannot read the child transcript."
        : "Child transcript could not be loaded." });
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
      <Text class="font-semibold text-foreground">Child transcript</Text>
      <Button disabled={transcript().kind === "loading"} onPress={() => void load()}><Text>Refresh transcript</Text></Button>
    </View>
    <If when={transcript().kind === "loading"}><Text class="text-muted-foreground">Loading child transcript…</Text></If>
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <If when={rows()?.length === 0}><Text class="text-muted-foreground">No text in the child transcript.</Text></If>
    <Each of={rows() ?? []} key={(row) => row.index}>{(row) => <View class="gap-1">
      <Text class="font-semibold text-muted-foreground">{row().role}</Text>
      <Text class="text-foreground">{row().content}</Text>
    </View>}</Each>
  </View>;
}

function SubagentBranch(props: { branch(): Branch; sdk: PanelSdk; selected: () => string | null; select: (node: string | null) => void }) {
  const node = () => props.branch().node;
  const expanded = () => props.selected() === node().node_id;
  return (
    <View class="gap-2 rounded-md border border-border p-3">
      <Button class="justify-start rounded p-1 active:bg-muted" accessibilityLabel={`${expanded() ? "Hide" : "Show"} subagent details · ${node().task}`}
        onPress={() => props.select(expanded() ? null : node().node_id)}>
        <Text class="font-semibold text-foreground">{node().task}</Text>
      </Button>
      <Text class="text-muted-foreground">{node().lifecycle.replaceAll("_", " ")} · {node().tool_count} tool calls</Text>
      <If when={node().model}>{(model) => <Text class="text-muted-foreground">{model()}</Text>}</If>
      <If when={node().last_tool}>{(tool) => <Text class="text-muted-foreground">Latest tool · {tool()}</Text>}</If>
      <If when={expanded()}>
        <Text class="text-muted-foreground">Elapsed · {node().elapsed_ms} ms</Text>
        <If when={node().total_tokens != null}><Text class="text-muted-foreground">{node().total_tokens} tokens</Text></If>
        <If when={node().result_preview}>{(preview) => <Text class="text-foreground">{preview()}</Text>}</If>
        <If when={node().child_session} else={<Text class="text-muted-foreground">No child session was recorded.</Text>}>
          {(session) => <ChildTranscript sdk={props.sdk} session={session} />}
        </If>
      </If>
      <Each of={props.branch().children} key={(child) => child.node.node_id}>
        {(child) => <SubagentBranch branch={child} sdk={props.sdk} selected={props.selected} select={props.select} />}
      </Each>
    </View>
  );
}

export function Subagents(props: { sdk: PanelSdk }) {
  const { sdk } = props;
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
        ? "Subagents are unavailable for this account."
        : "Subagents could not be loaded.");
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
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={() => void refresh()}><Text>Refresh subagents</Text></Button>
      </View>
      <Text class="font-semibold text-foreground">Subagents</Text>
      <RadioGroup accessibilityLabel="Filter subagents" class="flex-row flex-wrap gap-2">
        <Each of={filters} key={(option) => option.value}>
          {(option) => <Radio checked={filter() === option().value} accessibilityLabel={option().label}
            onChange={({ checked }) => { if (checked) filter.set(option().value); }}><Text>{option().label}</Text></Radio>}
        </Each>
      </RadioGroup>
      <RadioGroup accessibilityLabel="Sort subagents" class="flex-row flex-wrap gap-2">
        <Each of={sorts} key={(option) => option.value}>
          {(option) => <Radio checked={sort() === option().value} accessibilityLabel={option().label}
            onChange={({ checked }) => { if (checked) sort.set(option().value); }}><Text>{option().label}</Text></Radio>}
        </Each>
      </RadioGroup>
      <If when={loading()}><Text class="text-muted-foreground">Loading subagents…</Text></If>
      <If when={error() ?? (nodes() !== null && snapshot() === null ? "Subagents could not be loaded." : null)}>
        {(message) => <Text class="text-destructive">{message()}</Text>}
      </If>
      <If when={sessionsHidden()}>
        <Text class="text-destructive">Sessions is hidden. Show it in Settings to open this conversation.</Text>
      </If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-3">
          <If when={snapshot()?.length === 0}><Text class="text-muted-foreground">
            {filter() === "all" ? "No subagents in visible sessions." : "No subagents match this filter."}
          </Text></If>
          <Each of={snapshot() ?? []} key={(tree) => tree.session}>
            {(tree) => <View class="gap-2">
              <Button class="justify-start rounded p-1 active:bg-muted"
                accessibilityLabel={`Show ${sessionName(tree().session)} in Sessions`}
                onPress={() => sessionsHidden.set(!sdk.navigate("aleph:sessions", { session_key: tree().session }))}>
                <Text class="font-semibold text-foreground">{sessionName(tree().session)}</Text>
              </Button>
              <Each of={tree().roots} key={(root) => root.node.node_id}>
                {(root) => <SubagentBranch branch={root} sdk={sdk} selected={selected} select={selected.set} />}
              </Each>
            </View>}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}
