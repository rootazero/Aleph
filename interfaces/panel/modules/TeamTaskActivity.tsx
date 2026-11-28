import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";

type Run = { id: string; agent_id: string; status: string; summary?: string | null; error?: string | null };
type Comment = { id: string; author: string; body: string };
type TaskEvent = { id: string; event_type: string; agent_id: string; timestamp: string };
type Activity = { runs: Run[]; comments: Comment[]; events: TaskEvent[] };

export function TeamTaskActivity(props: { sdk: PanelSdk; taskId: string }) {
  const activity = signal<Activity | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => props.sdk.active() && !disposed;

  async function load() {
    if (loading()) return;
    activity.set(null);
    error.set(null);
    loading.set(true);
    const address = { task_id: props.taskId };
    try {
      const [runs, comments, events] = await Promise.all([
        props.sdk.invoke("teams.list_task_runs", address) as Promise<{ runs: Run[] }>,
        props.sdk.invoke("teams.list_task_comments", address) as Promise<{ comments: Comment[] }>,
        props.sdk.invoke("teams.list_task_events", { ...address, recent_only: true }) as Promise<{ events: TaskEvent[] }>,
      ]);
      if (!current()) return;
      if (!Array.isArray(runs?.runs) || !Array.isArray(comments?.comments) || !Array.isArray(events?.events)) {
        throw new Error("Invalid task activity response.");
      }
      activity.set({ runs: runs.runs, comments: comments.comments, events: events.events });
    } catch (failure) {
      if (!current()) return;
      error.set(failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND
        ? "This task is no longer available." : "Unable to read task activity.");
    } finally {
      if (current()) loading.set(false);
    }
  }

  void load();
  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3 p-2">
      <Button class="self-start" disabled={loading()} onPress={() => void load()}><Text>Refresh task activity</Text></Button>
      <If when={loading()}><Text class="text-muted-foreground">Loading task activity…</Text></If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={activity()}>{(data) => <View class="gap-3">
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
