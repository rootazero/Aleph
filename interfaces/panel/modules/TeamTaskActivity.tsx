import { messageSignal, type Translator } from "../i18n";
import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import { PanelAction, PanelInput, PanelStatus } from "../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";
import { formatTeamTaskTime, teamTaskTimestamp, type TeamTaskJournal } from "./teamTasks";

type Run = {
  id: string; agent_id: string; status: string; summary?: string | null; error?: string | null;
  started_at?: number; ended_at?: number | null;
};
type Comment = { id: string; author: string; body: string; created_at?: number };
type TaskEvent = { id: string; event_type: string; agent_id: string; timestamp: string };
type TaskDetails = {
  id: string;
  team_id: string;
  owner: string | null;
  priority: string;
  description: string;
  result: string | null;
  dependency_count: number;
  created_at: number;
  started_at: number | null;
  completed_at: number | null;
};
type Activity = { runs: Run[]; comments: Comment[]; events: TaskEvent[]; journal: TeamTaskJournal | null; task: TaskDetails | null };

function validTaskTime(value: number) {
  return typeof value === "number" && teamTaskTimestamp(value) !== undefined;
}

function runDuration(run: Run, t: Translator): string | undefined {
  const start = teamTaskTimestamp(run.started_at);
  const end = teamTaskTimestamp(run.ended_at);
  if (start === undefined || end === undefined || end < start) return undefined;
  const seconds = (end - start) / 1000;
  const parts = [];
  if (seconds >= 3600) parts.push(`${Math.floor(seconds / 3600)} ${t("teams.panel.task_activity_h")}`);
  if (seconds >= 60) parts.push(`${Math.floor(seconds / 60) % 60} ${t("teams.panel.task_activity_min")}`);
  parts.push(`${seconds % 60} ${t("teams.panel.task_activity_s")}`);
  return parts.join(" ");
}

export function TeamTaskJournalView(props: { journal: TeamTaskJournal; t: Translator }) {
  const journal = () => props.journal;
  return <View class="gap-1 border-b border-border pb-2">
    <Text class="font-semibold text-foreground">{props.t("teams.panel.task_activity_exit_journal")}</Text>
    <If when={journal().agent_id}><Text class="text-muted-foreground">{journal().agent_id}</Text></If>
    <If when={formatTeamTaskTime(journal().created_at, props.t)}>{(time) =>
      <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_recorded")} · {time()}</Text>
    }</If>
    <Text class="text-foreground">{journal().summary}</Text>
    <If when={typeof journal().confidence === "number"}>
      <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_confidence")} {journal().confidence}%</Text>
    </If>
    <Each of={[[props.t("teams.panel.task_activity_decisions"), journal().decisions], [props.t("teams.panel.task_activity_next_steps"), journal().next_steps],
      [props.t("teams.panel.task_activity_artifact_references"), journal().artifacts_ref]] as const} key={([label]) => label}>{(section) =>
      <If when={section()[1]?.length}>
        <Text class="font-semibold text-foreground">{section()[0]}</Text>
        <Text class="text-foreground">{section()[1]?.join("\n")}</Text>
      </If>
    }</Each>
  </View>;
}

export function TeamTaskActivity(props: { sdk: PanelSdk; teamId: string; taskId: string; t: Translator; header?: JSX.Element }) {
  const formatTaskTime = (value: unknown) => formatTeamTaskTime(value, props.t);
  const activity = signal<Activity | null>(null);
  const loading = signal(false);
  const error = messageSignal(props.t);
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
    error.set("");
    postError.set(false);
    loading.set(true);
    const address = { task_id: props.taskId };
    try {
      // The native host has a bounded RPC queue shared with other Panel reads.
      const [details, record] = await Promise.all([
        props.sdk.invoke("teams.task.get", address).catch((failure) => {
          if (failure instanceof RpcError && failure.code === -32601) return { task: null };
          throw failure;
        }) as Promise<{ task: TaskDetails | null }>,
        props.sdk.invoke("teams.task.journal.get", address).catch((failure) => {
          if (failure instanceof RpcError && failure.code === -32601) return { journal: null };
          throw failure;
        }) as Promise<{ journal: TeamTaskJournal | null }>,
      ]);
      if (!current()) return;
      const [runs, comments, events] = await Promise.all([
        props.sdk.invoke("teams.list_task_runs", address) as Promise<{ runs: Run[] }>,
        props.sdk.invoke("teams.list_task_comments", address) as Promise<{ comments: Comment[] }>,
        props.sdk.invoke("teams.list_task_events", { ...address, recent_only: true }) as Promise<{ events: TaskEvent[] }>,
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
      const task = details?.task;
      if (task !== null && (
        task?.id !== props.taskId || task.team_id !== props.teamId ||
        typeof task.priority !== "string" || typeof task.description !== "string" ||
        (task.owner !== null && typeof task.owner !== "string") ||
        (task.result !== null && typeof task.result !== "string") ||
        !Number.isSafeInteger(task.dependency_count) || task.dependency_count < 0 ||
        !validTaskTime(task.created_at) ||
        (task.started_at !== null && !validTaskTime(task.started_at)) ||
        (task.completed_at !== null && !validTaskTime(task.completed_at))
      )) {
        throw new Error("Invalid task details response.");
      }
      activity.set({ runs: runs.runs, comments: comments.comments, events: events.events, journal, task });
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        draft.set("");
        error.set({ key: "teams.panel.task_activity_this_task_is_no_longer_available", args: undefined });
      } else {
        error.set({ key: "teams.panel.task_activity_unable_to_read_task_activity", args: undefined });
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
        error.set({ key: "teams.panel.task_activity_this_task_is_no_longer_available", args: undefined });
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
      {props.header}
      <PanelAction class="self-start" disabled={loading() || posting()} onPress={() => void load()} label={props.t("teams.panel.task_activity_refresh_task_activity")} />
      <If when={loading()}><PanelStatus message={props.t("teams.panel.task_activity_loading_task_activity")} /></If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={activity()}>{(data) => <View class="gap-3">
        <If when={data().task}>{(task) => <View class="gap-1 border-b border-border pb-2">
          <If when={task().description}><Text class="text-foreground">{task().description}</Text></If>
          <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_owner")} · {task().owner ?? props.t("teams.panel.directory_unassigned")}</Text>
          <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_priority")} · {task().priority}</Text>
          <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_created")} · {formatTaskTime(task().created_at)}</Text>
          <If when={task().started_at !== null}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_started")} · {formatTaskTime(task().started_at ?? 0)}</Text></If>
          <If when={task().completed_at !== null}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_completed")} · {formatTaskTime(task().completed_at ?? 0)}</Text></If>
          <If when={task().dependency_count > 0}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_dependencies")} · {task().dependency_count}</Text></If>
          <If when={task().result}>
            <Text class="font-semibold text-foreground">{props.t("teams.panel.task_activity_result")}</Text>
            <Text class="text-foreground">{task().result}</Text>
          </If>
        </View>}</If>
        <If when={data().journal}>{(journal) => <TeamTaskJournalView journal={journal()} t={props.t} />}</If>
        <Text class="font-semibold text-foreground">{props.t("teams.panel.task_activity_runs")}</Text>
        <If when={data().runs.length === 0}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_no_runs")}</Text></If>
        <Each of={data().runs} key={(run) => run.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().agent_id} · {row().status.replaceAll("_", " ")}</Text>
          <If when={formatTaskTime(row().started_at)}>{(time) => <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_started")} · {time()}</Text>}</If>
          <If when={formatTaskTime(row().ended_at)}>{(time) => <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_ended")} · {time()}</Text>}</If>
          <If when={runDuration(row(), props.t)}>{(duration) => <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_duration")} · {duration()}</Text>}</If>
          <If when={row().summary}><Text class="text-muted-foreground">{row().summary}</Text></If>
          <If when={row().error}><Text class="text-destructive">{row().error}</Text></If>
        </View>}</Each>
        <Text class="font-semibold text-foreground">{props.t("teams.panel.task_activity_comments")}</Text>
        <If when={data().comments.length === 0}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_no_comments")}</Text></If>
        <Each of={data().comments} key={(comment) => comment.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-muted-foreground">{row().author}</Text>
          <If when={formatTaskTime(row().created_at)}>{(time) => <Text class="text-muted-foreground">{props.t("teams.panel.task_activity_posted")} · {time()}</Text>}</If>
          <Text class="text-foreground">{row().body}</Text>
        </View>}</Each>
        <PanelInput accessibilityLabel={props.t("teams.panel.task_activity_task_comment")} placeholder={props.t("teams.panel.task_activity_write_a_comment")} multiline
          value={draft()} onChange={({ value }) => draft.set(value)} disabled={posting()} />
        <PanelAction tone="primary" class="self-start" disabled={posting() || postError() || !draft().trim()} onPress={() => void postComment()}
          label={posting() ? props.t("teams.panel.task_activity_posting") : props.t("teams.panel.task_activity_post_comment")} />
        <If when={postError()}><PanelStatus error message={props.t("teams.panel.task_activity_unable_to_confirm_the_comment_refresh_task")} /></If>
        <Text class="font-semibold text-foreground">{props.t("teams.panel.task_activity_recent_events")}</Text>
        <If when={data().events.length === 0}><Text class="text-muted-foreground">{props.t("teams.panel.task_activity_no_events")}</Text></If>
        <Each of={data().events} key={(event) => event.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().event_type.replaceAll("_", " ")} · {row().agent_id}</Text>
          <If when={formatTaskTime(row().timestamp)}>{(time) => <Text class="text-muted-foreground">{time()}</Text>}</If>
        </View>}</Each>
      </View>}</If>
    </View>
  </Scroll>;
}
