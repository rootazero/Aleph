import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Run = { id: string; agent_id: string; status: string; summary?: string | null; error?: string | null };
type Comment = { id: string; author: string; body: string };
type TaskEvent = { id: string; event_type: string; agent_id: string; timestamp: string };
type Journal = {
  task_id: string;
  agent_id: string;
  summary: string;
  decisions: string[];
  artifacts_ref: string[];
  next_steps: string[];
  confidence: number | null;
};
type Activity = { runs: Run[]; comments: Comment[]; events: TaskEvent[]; journal: Journal | null };

export function TeamTaskActivity(props: { sdk: PanelSdk; taskId: string }) {
  const activity = signal<Activity | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  const draft = signal("");
  const posting = signal(false);
  const postError = signal(false);
  let attempt: { body: string; key: string } | null = null;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => props.sdk.active() && !disposed;

  async function load() {
    if (loading() || posting()) return;
    activity.set(null);
    error.set(null);
    postError.set(false);
    loading.set(true);
    const address = { task_id: props.taskId };
    try {
      const [runs, comments, events, record] = await Promise.all([
        props.sdk.invoke("teams.list_task_runs", address) as Promise<{ runs: Run[] }>,
        props.sdk.invoke("teams.list_task_comments", address) as Promise<{ comments: Comment[] }>,
        props.sdk.invoke("teams.list_task_events", { ...address, recent_only: true }) as Promise<{ events: TaskEvent[] }>,
        props.sdk.invoke("teams.task.journal.get", address).catch((failure) => {
          if (failure instanceof RpcError && failure.code === -32601) return { journal: null };
          throw failure;
        }) as Promise<{ journal: Journal | null }>,
      ]);
      if (!current()) return;
      if (!Array.isArray(runs?.runs) || !Array.isArray(comments?.comments) || !Array.isArray(events?.events)) {
        throw new Error("Invalid task activity response.");
      }
      const journal = record?.journal;
      if (journal !== null && (
        journal?.task_id !== props.taskId || typeof journal.agent_id !== "string" || typeof journal.summary !== "string" ||
        ![journal.decisions, journal.artifacts_ref, journal.next_steps].every(
          (rows) => Array.isArray(rows) && rows.every((row) => typeof row === "string"),
        ) || (journal.confidence !== null && (!Number.isInteger(journal.confidence) || journal.confidence < 0 || journal.confidence > 100))
      )) {
        throw new Error("Invalid task journal response.");
      }
      activity.set({ runs: runs.runs, comments: comments.comments, events: events.events, journal });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        draft.set("");
        error.set("This task is no longer available.");
      } else {
        error.set("Unable to read task activity.");
      }
    } finally {
      if (current()) loading.set(false);
    }
  }

  async function postComment() {
    const data = activity();
    const body = draft().trim();
    if (!current() || !data || !body || posting() || postError()) return;
    if (attempt?.body !== body) attempt = { body, key: newIdempotencyKey() };
    posting.set(true);
    postError.set(false);
    try {
      // Match the legacy Panel's attribution for comments written in its drawer.
      const reply = await props.sdk.invoke("teams.add_task_comment", {
        task_id: props.taskId, author: "panel", body, idempotency_key: attempt.key,
      }) as { comment?: Comment };
      if (!current()) return;
      const comment = reply?.comment;
      if (typeof comment?.id !== "string" || typeof comment.author !== "string" || typeof comment.body !== "string") {
        throw new Error("Invalid task comment response.");
      }
      activity.set({ ...data, comments: [...data.comments.filter((row) => row.id !== comment.id), comment] });
      draft.set("");
      attempt = null;
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        activity.set(null);
        draft.set("");
        error.set("This task is no longer available.");
      } else {
        postError.set(true);
      }
    } finally {
      if (current()) posting.set(false);
    }
  }

  void load();
  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3 p-2">
      <Button class="self-start" disabled={loading() || posting()} onPress={() => void load()}><Text>Refresh task activity</Text></Button>
      <If when={loading()}><Text class="text-muted-foreground">Loading task activity…</Text></If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={activity()}>{(data) => <View class="gap-3">
        <If when={data().journal}>{(journal) => <View class="gap-1 border-b border-border pb-2">
          <Text class="font-semibold text-foreground">Exit journal</Text>
          <Text class="text-muted-foreground">{journal().agent_id}</Text>
          <Text class="text-foreground">{journal().summary}</Text>
          <If when={journal().confidence !== null}>
            <Text class="text-muted-foreground">Confidence {journal().confidence}%</Text>
          </If>
          <If when={journal().decisions.length > 0}>
            <Text class="font-semibold text-foreground">Decisions</Text>
            <Text class="text-foreground">{journal().decisions.join("\n")}</Text>
          </If>
          <If when={journal().next_steps.length > 0}>
            <Text class="font-semibold text-foreground">Next steps</Text>
            <Text class="text-foreground">{journal().next_steps.join("\n")}</Text>
          </If>
          <If when={journal().artifacts_ref.length > 0}>
            <Text class="font-semibold text-foreground">Artifact references</Text>
            <Text class="text-foreground">{journal().artifacts_ref.join("\n")}</Text>
          </If>
        </View>}</If>
        <Text class="font-semibold text-foreground">Runs</Text>
        <If when={data().runs.length === 0}><Text class="text-muted-foreground">No runs.</Text></If>
        <Each of={data().runs} key={(run) => run.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().agent_id} · {row().status.replaceAll("_", " ")}</Text>
          <If when={row().summary}><Text class="text-muted-foreground">{row().summary}</Text></If>
          <If when={row().error}><Text class="text-destructive">{row().error}</Text></If>
        </View>}</Each>
        <Text class="font-semibold text-foreground">Comments</Text>
        <If when={data().comments.length === 0}><Text class="text-muted-foreground">No comments.</Text></If>
        <Each of={data().comments} key={(comment) => comment.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-muted-foreground">{row().author}</Text>
          <Text class="text-foreground">{row().body}</Text>
        </View>}</Each>
        <Input accessibilityLabel="Task comment" placeholder="Write a comment" multiline
          value={draft()} onChange={({ value }) => draft.set(value)} disabled={posting()} />
        <Button class="self-start" disabled={posting() || postError() || !draft().trim()} onPress={() => void postComment()}>
          <Text>{posting() ? "Posting…" : "Post comment"}</Text>
        </Button>
        <If when={postError()}><Text class="text-destructive">Unable to confirm the comment. Refresh task activity before posting again.</Text></If>
        <Text class="font-semibold text-foreground">Recent events</Text>
        <If when={data().events.length === 0}><Text class="text-muted-foreground">No events.</Text></If>
        <Each of={data().events} key={(event) => event.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().event_type.replaceAll("_", " ")} · {row().agent_id}</Text>
          <Text class="text-muted-foreground">{row().timestamp}</Text>
        </View>}</Each>
      </View>}</If>
    </View>
  </Scroll>;
}
