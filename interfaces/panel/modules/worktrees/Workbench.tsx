import { messageSignal, type Translator } from "../../i18n";
import { batch, cleanup, computed, Scroll, signal, Text, View, type JSX, type Signal } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { PanelAction, PanelInput, PanelRow } from "../../ui";
import type { PanelSdk, ProjectRoom } from "../../shell/sdk";
import { WorkspacePane } from "../../shell/WorkspacePane";
import { Terminal } from "../Terminal";
import { GitPatch } from "../chat/Diff";
import { newIdempotencyKey } from "../chatIdempotency";
import { TaskMemory, type Pane } from "./memory";
import type { RunHistory, RunRegistration, Submission } from "./runs";
import { Changes } from "./Changes";
import { Preview } from "./Preview";
import { TaskEditor, type FirstTurn } from "./TaskEditor";
import { TaskList } from "./TaskList";
import { isCurrent, retryDelay, retryMessage, sessions, statusLabel, type Snapshot, type Task, type ViewToken } from "./selection";

type Ticket = Pick<Task, "id" | "revision" | "path" | "branch"> & {
  ticket: string; requested_by: string; creator_id: string; repository: string; action: "merge" | "remove";
  source_commit: string; target_branch?: string; target_commit?: string; changes: string;
};
type Reviews = { pending: Ticket[]; departed: Task[]; failures?: { ticket: string; reason: string }[];
  patch?: string; next_cursor?: number; truncated?: boolean; binary?: boolean; lossy?: boolean };
type Props = {
  projectId: string; sdk: PanelSdk; t: Translator; manageable?: boolean; chatAvailable?: () => boolean;
  takeTarget?: (projectId: string) => { id: string; session: string } | undefined;
  memory?: TaskMemory; terminalAvailable?: () => boolean;
  renderRoom?: (room: ProjectRoom, draft: Signal<string>, back: () => void, unavailable: () => void) => JSX.Element;
};

export function Workbench(props: Props): JSX.Element {
  const { sdk, projectId } = props;
  const { t } = props;
  const trees = signal<Snapshot[]>([]), error = messageSignal(t), notice = messageSignal(t);
  const mode = signal<"tasks" | "editor" | "reviews" | "manage">("tasks");
  const reviews = signal<Reviews | null>(null), detail = signal<Ticket | null>(null), page = signal<Reviews | null>(null);
  const busy = signal(false), blocked = signal(false), loaded = signal(false), width = signal(0);
  const memory = props.memory ?? new TaskMemory(() => {}, () => {});
  const { views, selected, listOpen, terminals, operations, runs } = memory;
  const view = memory.view.bind(memory), draft = memory.draft.bind(memory);
  const archive = signal<Task | null>(null), titleEdit = signal({ id: "", revision: 0, title: "" });
  function manage({ id, revision, title }: Task) {
    titleEdit.set({ id, revision, title });
    mode.set("manage");
  }
  const editedTitle = () => titleEdit().title.trim();
  const titleStale = (tree: Task) => tree.id !== titleEdit().id || tree.revision !== titleEdit().revision;
  const active = computed(() => trees().find(t => t.id === selected()));
  const wide = () => width() >= 990;
  let generation = 0, serial = 0, disposed = false, verify = true;
  let retry: ReturnType<typeof setTimeout> | undefined, refresh: ReturnType<typeof setTimeout> | undefined;
  const token = (): ViewToken => ({ connection: sdk.connectionScope(), subject: sdk.connection().subject ?? "",
    project: projectId, tree: selected(), generation });
  const live = () => !disposed && sdk.active() && sdk.connection().state === "connected";
  const current = (request: ViewToken) => live() && isCurrent(request, token());
  function invalidate() {
    ++generation; ++serial; verify = true;
    clearTimeout(retry); clearTimeout(refresh);
    archive.set(null);
    batch(() => {
      trees.set([]); loaded.set(false); mode.set("tasks");
      detail.set(null); reviews.set(null); page.set(null); busy.set(false); blocked.set(false); error.set(""); notice.set("");
    });
  }
  function fail(reason: unknown) {
    const delay = retryDelay(reason);
    const data = (reason as { data?: string })?.data;
    if (data === "forbidden" || data === "not_found") {
      invalidate(); schedule(); error.set({ key: "worktrees.panel.access_expired", args: undefined });
    } else if (delay) {
      blocked.set(true);
      error.set(retryMessage(delay));
      clearTimeout(retry);
      retry = setTimeout(() => { blocked.set(false); void load(); }, delay);
    } else error.set(data === "conflict" ? { key: "worktrees.panel.conflict", args: undefined } :
      { key: "worktrees.panel.unconfirmed", args: undefined });
  }
  function choose(id: string, session?: string) {
    const tree = trees().find(t => t.id === id);
    if (!tree) return;
    const keys = sessions(tree), state = view(id);
    if (id !== selected() || (session && session !== state.session())) ++generation;
    batch(() => {
      if (session && keys.includes(session)) state.session.set(session);
      else if (!keys.includes(state.session())) state.session.set(keys[0] ?? "");
      selected.set(id); mode.set("tasks"); busy.set(false); detail.set(null); page.set(null); notice.set("");
      listOpen.set(false);
      if (!blocked()) error.set("");
    });
  }
  function accept(rows: Snapshot[]) {
    if (rows.some(t => t.project_id !== projectId)) throw Error("Unexpected task project");
    const next = rows.filter(t => t.state !== "removed");
    if (selected() && !next.some(t => t.id === selected())) {
      ++generation; busy.set(false); mode.set("tasks"); selected.set(""); listOpen.set(true);
      detail.set(null); page.set(null); reviews.set(null);
    }
    memory.reconcile(next);
    trees.set(next); loaded.set(true);
  }
  async function recover(valid: () => boolean) {
    const versions = new Map([...memory.drafts.keys()].map(key => [key, runs.version(key)] as const));
    const metrics = await sdk.invoke("gateway.metrics.run_concurrency", {}) as {
      running_sessions: string[]; registrations?: Record<string, RunRegistration>;
    };
    if (!valid()) return;
    const active = [...versions].filter(([key, previous]) => previous?.verifyReceipt || runs.active(key) ||
      metrics.registrations?.[key] || metrics.running_sessions?.includes(key));
    if (!active.length) return;
    const approvals = await sdk.invoke("exec.approvals.pending", {}) as {
      pending: { record: { session_key?: string; expires_at_ms?: number }; remaining_ms: number }[];
    };
    if (!valid()) return;
    for (const [key, previous] of active) {
      if (runs.version(key) !== previous) continue;
      const history = await sdk.invoke("chat.history", { session_key: key, limit: 1, run_observation: {} }) as RunHistory;
      if (!valid()) return;
      const approval = approvals.pending.some(item => item.record.session_key === key &&
        (item.record.expires_at_ms === 0 || item.remaining_ms > 0));
      runs.reconcile(key, history, approval, previous, metrics.registrations?.[key]);
    }
  }
  async function load(check = false) {
    verify ||= check;
    if (!live() || blocked()) return;
    const request = ++serial, connection = sdk.connectionScope();
    const valid = () => live() && request === serial && connection === sdk.connectionScope();
    try {
      const rows = await sdk.invoke(verify ? "worktrees.refresh" : "worktrees.list", { project_id: projectId }) as Snapshot[];
      if (!valid()) return;
      verify = false;
      // A background snapshot cannot confirm a failed mutation or a dropped receipt.
      accept(rows);
      if (check || mode() === "tasks") error.set("");
      const target = props.takeTarget?.(projectId);
      if (target) {
        const { id, session } = target;
        const tree = rows.find(row => row.id === id && row.state === "ready" && sessions(row).includes(session));
        if (tree) { view(id).pane.set("conversation"); choose(id, session); }
        else error.set({ key: "worktrees.panel.task_unavailable", args: undefined });
      }
      try { await recover(valid); } catch (reason) {
        if (valid()) {
          if (retryDelay(reason)) fail(reason);
          else error.set({ key: "worktrees.panel.run_unavailable", args: undefined });
        }
      }
    } catch (reason) {
      if (!valid()) return;
      if (!retryDelay(reason)) invalidate();
      const failure = reason as { code?: number; data?: string };
      if (failure.data === "forbidden" || failure.data === "not_found" || failure.code === -32009 || failure.code === -32008) {
        memory.revoke(); error.set({ key: "worktrees.panel.access_denied", args: undefined });
      } else fail(reason);
    }
  }
  function schedule() {
    clearTimeout(refresh);
    refresh = setTimeout(() => void load(), 300);
  }
  function reset() { invalidate(); void load(); }
  cleanup(sdk.subscribe(reset));
  cleanup(sdk.on("connection.", ({ topic }) => { if (topic === "connection.stale" || topic === "connection.warning") reset(); }));
  cleanup(sdk.on("projects.changed", ({ data }) => {
    const id = (data as { project_id?: string })?.project_id;
    if (!id || id === projectId) reset();
  }));
  cleanup(sdk.on("worktrees.changed", ({ data }) => {
    const event = data as { worktree_id: string; sequence: number; revision: number };
    const tree = trees().find(t => t.id === event.worktree_id);
    // Core sequences each tree independently and uses the revision as the sequence.
    if (event.sequence !== event.revision || (tree && event.revision > tree.revision + 1)) verify = true;
    if (!tree || tree.revision < event.revision || event.sequence !== event.revision) schedule();
  }));
  cleanup(sdk.on("stream.running_set_changed", ({ data }) => {
    const snapshot = data as { running?: string[] };
    if (!snapshot.running) return;
    for (const key of memory.drafts.keys()) {
      if (runs.active(key) && !snapshot.running.includes(key)) {
        schedule(); break;
      }
    }
  }));
  if (!props.memory) {
    cleanup(sdk.on("stream.run", event => memory.receive(event)));
    cleanup(sdk.on("approval.", event => memory.receive(event)));
  }
  cleanup(() => { disposed = true; ++generation; ++serial; clearTimeout(retry); clearTimeout(refresh); });
  void load();

  function prepared(tree: Snapshot) {
    const state = view(tree.id), session = state.session();
    const previous = runs.retry([session]);
    return tree.state === "ready" && !!session && !!draft(tree.id, session)().trim() &&
      (!previous || !!previous.accepted || previous.text === draft(tree.id, session)()) &&
      !["starting", "running", "queued", "approval"].includes(runs.status([session])) && !blocked();
  }
  async function start(tree: Snapshot, retry?: Submission) {
    if (!live() || blocked() || tree.state !== "ready" || (!retry && !prepared(tree))) return;
    const state = view(tree.id), session = retry?.session ?? state.session();
    if (!sessions(tree).includes(session) || (retry && (runs.retry([session]) !== retry || runs.active(session)))) return;
    const input = draft(tree.id, session), text = retry?.text ?? input();
    const previous = runs.retry([session]);
    const submission = runs.begin(session, text, retry);
    const valid = () => memory.drafts.get(session) === input && views.get(tree.id) === state;
    state.checked.set(false);
    try {
      const ack = await sdk.invokeOnConnection("chat.send", { session_key: session, worktree_id: tree.id, message: text,
        mode: "code", channel: "gui:chat", stream: true, idempotency_key: submission.key }) as { run_id: string; session_key: string };
      if (!valid()) return;
      if (!ack.run_id || ack.session_key !== session) throw Error("Invalid acknowledgement");
      // A cached receipt has no new terminal event. Verify even an already finished target.
      const replay = submission === previous;
      runs.ack(submission, ack.run_id, replay);
      if (replay && live()) schedule();
      if ((!retry || retry === submission) && input() === text) { memory.clearText(session, text); input.set(""); }
    } catch (reason) {
      if (!valid()) return;
      runs.uncertain(submission);
      if (live() && (selected() === tree.id || retryDelay(reason))) fail(reason);
    }
  }
  function created(tree: Snapshot, text: string, firstTurn: FirstTurn) {
    ++serial;
    accept([tree, ...trees().filter(t => t.id !== tree.id)]);
    const keys = sessions(tree);
    choose(tree.id, keys[0]);
    const input = draft(tree.id, keys[0]);
    const available = keys.length === 1 && !input();
    if (available) input.set(text);
    if (!available || firstTurn === "recover") {
      notice.set({ key: "worktrees.panel.recovered", args: undefined });
    } else if (firstTurn === "run") void start(tree);
  }
  async function operate(action: string, tree: Pick<Task, "id" | "revision">, ticket?: string) {
    if (busy() || blocked() || !live()) return;
    const request = token(), id = tree.id;
    const rename = action === "rename" ? { title: editedTitle() } : {};
    const key = JSON.stringify([action, id, tree.revision, ticket, rename]);
    const operation_id = operations.get(key) ?? newIdempotencyKey();
    operations.set(key, operation_id); busy.set(true); error.set(""); notice.set("");
    try {
      const result = await sdk.invoke(`worktrees.${action}`, action === "reconcile" ? { worktree_id: id }
        : action === "sessions.create" ? { id, operation_id } : { id, operation_id, revision: tree.revision, ...rename, ...(ticket ? { ticket } : {}) }) as { session_key?: string; ticket?: string };
      if (!current(request)) { schedule(); return; }
      operations.delete(key);
      await load();
      if (!current(request)) return;
      if (result.session_key) choose(id, result.session_key);
      else if (mode() === "reviews") await review();
      else mode.set("tasks");
      notice.set(result.ticket ? { key: "worktrees.panel.requested", args: undefined } : { key: "worktrees.panel.completed", args: undefined });
    } catch (reason) { if (current(request)) fail(reason); }
    finally { if (current(request)) busy.set(false); }
  }
  async function review(ticket?: Ticket, cursor?: number) {
    const request = token();
    busy.set(true); error.set(""); notice.set(""); mode.set("reviews"); detail.set(null); page.set(null);
    try {
      const result = await sdk.invoke("worktrees.reviews", { project_id: projectId, ...(ticket?.action === "merge" ? { ticket: ticket.ticket, cursor } : {}) }) as Reviews;
      if (!current(request)) return;
      if (ticket?.action === "merge") { detail.set(ticket); page.set(result); }
      else {
        reviews.set(result);
        if (ticket) {
          const current = result.pending.find(row => row.ticket === ticket.ticket && row.id === ticket.id &&
            row.revision === ticket.revision && row.action === "remove");
          if (!current) throw { data: "conflict" };
          detail.set(current);
        }
      }
    } catch (reason) { if (current(request)) fail(reason); }
    finally { if (current(request)) busy.set(false); }
  }
  const disabled = () => busy() || blocked();
  const action = (tree: Task, method: string, text: string) => <PanelAction disabled={disabled()} label={text}
    onPress={() => void operate(method, tree)} />;
  const operationLabel = (ticket: Ticket) => ticket.action === "merge" ? t("worktrees.panel.merge") : t("worktrees.panel.remove");
  const lifecycle = (tree: Task, departed = false) => <View class="gap-2">
    <Text>{tree.title} · {tree.branch} · {statusLabel(tree.state, t)}</Text><Text>{tree.path}</Text>
    <If when={tree.diagnostic}><Text class="text-destructive">{tree.diagnostic}</Text></If>
    <PanelRow>
      {action(tree, "reconcile", t("worktrees.panel.reconcile"))}
      <If when={tree.state === "ready"}>
        <PanelAction disabled={disabled()} label={t("worktrees.panel.archive")} onPress={() => archive.set({ ...tree })} />
        <If when={!departed}>{action(tree, "merge", t("worktrees.panel.request_merge"))}</If>
      </If>
      <If when={tree.state === "archived"}>
        <If when={!departed}>{action(tree, "restore", t("worktrees.panel.restore"))}</If>
        {action(tree, "remove", t("worktrees.panel.request_removal"))}
      </If>
    </PanelRow>
  </View>;
  const confirmation = (ticket: Ticket) => <View class="min-h-0 flex-1 gap-2">
    <Text>{ticket.requested_by} · {operationLabel(ticket)} · {ticket.creator_id} · {ticket.repository}</Text>
    <Text>{ticket.path} · {ticket.branch} @ {ticket.source_commit}</Text>
    <If when={ticket.action === "remove"} else={
      <Scroll class="max-h-24" scrollbar><Text>{ticket.target_branch} @ {ticket.target_commit} · {ticket.changes}</Text></Scroll>
    }>
      <Text>{t("worktrees.panel.archived")} · {ticket.changes}</Text>
      <Text class="text-destructive">{t("worktrees.panel.removal_warning")}</Text>
      <PanelAction disabled={disabled()} label={t("worktrees.panel.confirm_removal")} onPress={() => void operate("remove", ticket, ticket.ticket)} />
    </If>
    <If when={page()}>{result => <View class="min-h-0 flex-1 gap-2">
      <If when={result().binary || result().lossy || result().truncated}>
        <Text class="text-destructive">{t("worktrees.panel.patch_warning")}</Text>
      </If>
      <GitPatch virtualized patch={() => result().patch ?? ""} />
      <If when={result().next_cursor != null} else={
        <PanelAction disabled={disabled()} label={t("worktrees.panel.confirm_merge")} onPress={() => void operate("merge", ticket, ticket.ticket)} />
      }>
        <PanelAction disabled={disabled()} label={t("worktrees.panel.next_patch")} onPress={() => void review(ticket, result().next_cursor)} />
      </If>
    </View>}</If>
  </View>;
  function conversation(id: string, key: string) {
    const request = token();
    return props.renderRoom?.({ room_project_id: projectId, worktree_id: id, session_key: key, roomGeneration: generation,
      current: () => current(request) && mode() === "tasks" && active()?.state === "ready" && view(id).session() === key },
      draft(id, key), () => listOpen.set(true), reset);
  }
  function task(id: string) {
    const state = view(id);
    const tree = () => trees().find(t => t.id === id)!;
    const pane = (name: Pane, text: string) => <PanelAction tone="quiet" selected={state.pane() === name} label={text}
      onPress={() => { state.pane.set(name); if (name === "diff" || name === "preview") state.rail.set(true); }} />;
    const diff = () => <Changes sdk={sdk} worktreeId={() => id} t={t} memory={state.file} />;
    const preview = () => <Preview sdk={sdk} worktreeId={() => id} t={t}
      memory={state.preview} selected={() => state.tab} select={tab => { state.tab = tab; }} />;
    const chat = () => <View class="min-h-0 min-w-0 flex-1 gap-1">
      <PanelRow>
        <Each of={sessions(tree())}>{(key, i) => <PanelAction label={t("worktrees.panel.session", { index: String(i() + 1) })}
          selected={state.session() === key()} onPress={() => { if (state.session() !== key()) choose(id, key()); }} />}</Each>
        {action(tree(), "sessions.create", t("worktrees.panel.new_session"))}
      </PanelRow>
      <If when={props.chatAvailable?.() && props.renderRoom && state.session()} else={<Text>{t("worktrees.panel.chat_unavailable")}</Text>}>
        <Each of={state.session() ? [state.session()] : []} key={key => key}>{key => conversation(id, key())}</Each>
      </If>
    </View>;
    const terminal = () => <If when={props.terminalAvailable?.()} else={
      <Text>{t("worktrees.panel.terminal_unavailable")}</Text>}>
      <Terminal sdk={sdk} t={t} worktreeId={() => id} selections={terminals} />
    </If>;
    return <View class="min-h-0 min-w-0 flex-1 gap-1">
      <PanelRow>
        <Text class="text-sm font-semibold">{tree().title}</Text>
        <PanelAction label={t("worktrees.panel.manage_task")} onPress={() => manage(tree())} />
        <If when={!wide()} else={<If when={!state.rail()}><PanelAction label={t("worktrees.panel.show_workspace")} onPress={() => state.rail.set(true)} /></If>}>
          {pane("conversation", t("worktrees.panel.chat"))}{pane("terminal", t("worktrees.panel.terminal"))}
          {pane("diff", t("worktrees.panel.diff"))}{pane("preview", t("worktrees.panel.preview"))}
        </If>
      </PanelRow>
      <If when={tree().state === "ready"} else={lifecycle(tree())}>
        <If when={wide()} else={<>
          <If when={state.pane() === "conversation"}>{chat()}</If>
          <If when={state.pane() === "terminal"}>{terminal()}</If>
          <If when={state.pane() === "diff"}>{diff()}</If>
          <If when={state.pane() === "preview"}>{preview()}</If>
        </>}>
          <WorkspacePane open={state.rail()} band={null} focusOnOpen={false} preferredWidth={state.width()}
            onCommitWidth={w => state.width.set(w)} title={t("worktrees.panel.workspace")} t={t}
            closeLabel={t("worktrees.panel.hide_workspace")} close={() => state.rail.set(false)} main={
              <ResizablePanelGroup class="min-h-0 flex-1" axis="vertical" handleClass="bg-border" handleAccessibilityLabel={t("worktrees.panel.resize_terminal")}>
                <ResizablePanel minSize={140}>{chat()}</ResizablePanel>
                <ResizablePanel fixed size={state.height()} minSize={90} onResize={e => state.height.set(e.size)}>{terminal()}</ResizablePanel>
              </ResizablePanelGroup>
            }>
            <If when={state.rail()}>
              <ResizablePanelGroup class="min-h-0 flex-1" axis="vertical" handleClass="bg-border" handleAccessibilityLabel={t("worktrees.panel.resize_diff")}>
                <ResizablePanel minSize={100}>{diff()}</ResizablePanel>
                <ResizablePanel minSize={140}>{preview()}</ResizablePanel>
              </ResizablePanelGroup>
            </If>
          </WorkspacePane>
        </If>
      </If>
    </View>;
  }
  return <View class="min-h-0 min-w-0 flex-1 gap-2" onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <If when={!archive()}><PanelRow>
      <PanelAction disabled={busy()} label={t("worktrees.panel.tasks")} onPress={() => { mode.set("tasks"); listOpen.set(true); }} />
      <PanelAction disabled={disabled()} label={t("worktrees.panel.new_task")} onPress={() => { error.set(""); mode.set("editor"); }} />
      <PanelAction disabled={disabled()} label={t("worktrees.panel.refresh_tasks")} onPress={() => void load(true)} />
      <If when={props.manageable}><PanelAction disabled={disabled()} label={t("worktrees.panel.review_requests")} onPress={() => void review()} /></If>
    </PanelRow></If>
    <If when={loaded() && memory.pendingCreate() && mode() === "tasks"}>
      <PanelAction label={t("worktrees.panel.recover_creation")} onPress={() => mode.set("editor")} />
    </If>
    <If when={error()}><Text class="text-destructive">{error()}</Text></If>
    <If when={notice()}><Text>{notice()}</Text></If>
    <If when={archive()} else={<>
    <If when={mode() === "editor"}>
      <TaskEditor memory={memory} projectId={projectId} t={t} sdk={sdk} manageable={!!props.manageable} created={created} failed={fail} cancel={() => mode.set("tasks")} />
    </If>
    <If when={mode() === "manage" ? active() : null}>{tree => <View class="gap-2">
      {lifecycle(tree())}
      <If when={tree().state === "ready" || tree().state === "archived"}>
        <PanelInput accessibilityLabel={t("worktrees.panel.task_title")} readonly={disabled()} value={titleEdit().title}
          onChange={event => titleEdit.update(edit => ({ ...edit, title: event.value }))} />
        <If when={titleStale(tree())}>
          <Text>{t("worktrees.panel.title_conflict")}</Text>
          <PanelAction disabled={disabled()} label={t("worktrees.panel.reload_title")} onPress={() => manage(tree())} />
        </If>
        <PanelAction disabled={disabled() || titleStale(tree()) || !editedTitle() || editedTitle() === tree().title}
          label={t("worktrees.panel.save_title")} onPress={() => void operate("rename", titleEdit())} />
      </If>
    </View>}</If>
    <If when={mode() === "reviews"}>
      <If when={detail()} else={<Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3">
          <Each of={reviews()?.pending ?? []}>{item => <PanelAction disabled={disabled()} label={`${operationLabel(item())} · ${item().branch} · ${item().requested_by}`}
            onPress={() => void review(item())} />}</Each>
          <Each of={reviews()?.departed ?? []}>{tree => lifecycle(tree(), true)}</Each>
          <Each of={reviews()?.failures ?? []}>{failed => <Text class="text-destructive">{failed().ticket} · {failed().reason}</Text>}</Each>
          <If when={reviews() && !reviews()?.pending.length}><Text>{t("worktrees.panel.no_requests")}</Text></If>
      </View></Scroll>}>{item => confirmation(item())}</If>
    </If>
    <If when={mode() === "tasks"}>
      <View class="min-h-0 min-w-0 flex-1 flex-row gap-2">
        <If when={wide() || listOpen() || !active()}>
          <View class={wide() ? "min-h-0 w-44" : "min-h-0 flex-1"}>
            <TaskList t={t} trees={trees} selected={selected} choose={choose} prepared={prepared}
              status={tree => tree.state === "ready" && runs.status(sessions(tree)) || tree.state}
              retry={tree => {
                const submission = runs.retry(sessions(tree));
                return tree.state === "ready" && !blocked() && submission && !runs.active(submission.session) ? submission : undefined;
              }}
              retrySend={(tree, submission) => void start(tree, submission)}
              checked={id => view(id).checked()} toggle={id => view(id).checked.update(value => !value)}
              start={rows => { for (const tree of rows) void start(tree); }} />
          </View>
        </If>
        <If when={wide() || !listOpen()}>
          <Each of={active() ? [selected()] : []} key={id => id}>{id => task(id())}</Each>
        </If>
        <If when={loaded() && !trees().length}><Text>{t("worktrees.panel.no_tasks")}</Text></If>
      </View>
    </If>
    </>}>{target => <View class="gap-2">
      <Text>{target().title} · {target().branch}</Text><Text>{target().path}</Text>
      <Text>{t("worktrees.panel.archive_warning")}</Text>
      <PanelRow>
        <PanelAction label={t("worktrees.panel.cancel_archive")} onPress={() => archive.set(null)} />
        <PanelAction disabled={disabled()} label={t("worktrees.panel.confirm_archive")} onPress={() => {
          const snapshot = target(); archive.set(null); void operate("archive", snapshot);
        }} />
      </PanelRow>
    </View>}</If>
  </View>;
}
