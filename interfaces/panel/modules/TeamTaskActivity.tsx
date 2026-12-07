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
type Activity = { runs: Run[]; comments: Comment[]; events: TaskEvent[]; journal: Journal | null; task: TaskDetails | null };

function validTaskTime(value: number) {
  return Number.isSafeInteger(value) && value >= 0 && value <= 8_640_000_000_000;
}

function formatTaskTime(seconds: number) {
  return new Date(seconds * 1000).toLocaleString();
}

export function TeamTaskActivity(props: { sdk: PanelSdk; teamId: string; taskId: string; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
      // The native host has a bounded RPC queue shared with other Panel reads.
      const [details, record] = await Promise.all([
        props.sdk.invoke("teams.task.get", address).catch((failure) => {
          if (failure instanceof RpcError && failure.code === -32601) return { task: null };
          throw failure;
        }) as Promise<{ task: TaskDetails | null }>,
        props.sdk.invoke("teams.task.journal.get", address).catch((failure) => {
          if (failure instanceof RpcError && failure.code === -32601) return { journal: null };
          throw failure;
        }) as Promise<{ journal: Journal | null }>,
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
        error.set(t("This task is no longer available.", "此任务已不可用。"));
      } else {
        error.set(t("Unable to read task activity.", "无法读取任务活动。"));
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
        error.set(t("This task is no longer available.", "此任务已不可用。"));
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
      <Button class="self-start" disabled={loading() || posting()} onPress={() => void load()}><Text>{t("Refresh task activity", "刷新任务活动")}</Text></Button>
      <If when={loading()}><Text class="text-muted-foreground">{t("Loading task activity…", "正在加载任务活动…")}</Text></If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={activity()}>{(data) => <View class="gap-3">
        <If when={data().task}>{(task) => <View class="gap-1 border-b border-border pb-2">
          <If when={task().description}><Text class="text-foreground">{task().description}</Text></If>
          <Text class="text-muted-foreground">{t("Owner", "负责人")} · {task().owner ?? t("Unassigned", "未分配")}</Text>
          <Text class="text-muted-foreground">{t("Priority", "优先级")} · {task().priority}</Text>
          <Text class="text-muted-foreground">{t("Created", "创建时间")} · {formatTaskTime(task().created_at)}</Text>
          <If when={task().started_at !== null}><Text class="text-muted-foreground">{t("Started", "开始时间")} · {formatTaskTime(task().started_at ?? 0)}</Text></If>
          <If when={task().completed_at !== null}><Text class="text-muted-foreground">{t("Completed", "完成时间")} · {formatTaskTime(task().completed_at ?? 0)}</Text></If>
          <If when={task().dependency_count > 0}><Text class="text-muted-foreground">{t("Dependencies", "依赖")} · {task().dependency_count}</Text></If>
          <If when={task().result}>
            <Text class="font-semibold text-foreground">{t("Result", "结果")}</Text>
            <Text class="text-foreground">{task().result}</Text>
          </If>
        </View>}</If>
        <If when={data().journal}>{(journal) => <View class="gap-1 border-b border-border pb-2">
          <Text class="font-semibold text-foreground">{t("Exit journal", "退出日志")}</Text>
          <Text class="text-muted-foreground">{journal().agent_id}</Text>
          <Text class="text-foreground">{journal().summary}</Text>
          <If when={journal().confidence !== null}>
            <Text class="text-muted-foreground">{t("Confidence", "置信度")} {journal().confidence}%</Text>
          </If>
          <If when={journal().decisions.length > 0}>
            <Text class="font-semibold text-foreground">{t("Decisions", "决策")}</Text>
            <Text class="text-foreground">{journal().decisions.join("\n")}</Text>
          </If>
          <If when={journal().next_steps.length > 0}>
            <Text class="font-semibold text-foreground">{t("Next steps", "后续步骤")}</Text>
            <Text class="text-foreground">{journal().next_steps.join("\n")}</Text>
          </If>
          <If when={journal().artifacts_ref.length > 0}>
            <Text class="font-semibold text-foreground">{t("Artifact references", "产物引用")}</Text>
            <Text class="text-foreground">{journal().artifacts_ref.join("\n")}</Text>
          </If>
        </View>}</If>
        <Text class="font-semibold text-foreground">{t("Runs", "运行记录")}</Text>
        <If when={data().runs.length === 0}><Text class="text-muted-foreground">{t("No runs.", "暂无运行记录。")}</Text></If>
        <Each of={data().runs} key={(run) => run.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().agent_id} · {row().status.replaceAll("_", " ")}</Text>
          <If when={row().summary}><Text class="text-muted-foreground">{row().summary}</Text></If>
          <If when={row().error}><Text class="text-destructive">{row().error}</Text></If>
        </View>}</Each>
        <Text class="font-semibold text-foreground">{t("Comments", "评论")}</Text>
        <If when={data().comments.length === 0}><Text class="text-muted-foreground">{t("No comments.", "暂无评论。")}</Text></If>
        <Each of={data().comments} key={(comment) => comment.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-muted-foreground">{row().author}</Text>
          <Text class="text-foreground">{row().body}</Text>
        </View>}</Each>
        <Input accessibilityLabel={t("Task comment", "任务评论")} placeholder={t("Write a comment", "撰写评论")} multiline
          value={draft()} onChange={({ value }) => draft.set(value)} disabled={posting()} />
        <Button class="self-start" disabled={posting() || postError() || !draft().trim()} onPress={() => void postComment()}>
          <Text>{posting() ? t("Posting…", "正在发布…") : t("Post comment", "发布评论")}</Text>
        </Button>
        <If when={postError()}><Text class="text-destructive">{t("Unable to confirm the comment. Refresh task activity before posting again.", "无法确认评论已发布。请刷新任务活动后再试。")}</Text></If>
        <Text class="font-semibold text-foreground">{t("Recent events", "最近事件")}</Text>
        <If when={data().events.length === 0}><Text class="text-muted-foreground">{t("No events.", "暂无事件。")}</Text></If>
        <Each of={data().events} key={(event) => event.id}>{(row) => <View class="gap-1 border-b border-border pb-2">
          <Text class="text-foreground">{row().event_type.replaceAll("_", " ")} · {row().agent_id}</Text>
          <Text class="text-muted-foreground">{row().timestamp}</Text>
        </View>}</Each>
      </View>}</If>
    </View>
  </Scroll>;
}
