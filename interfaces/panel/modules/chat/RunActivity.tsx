import { cleanup, effect, Scroll, signal, Text, untracked, View, type ViewRef } from "nsh";
import { PanelAction, PanelInput, PanelSelect, PanelStatus, touchLayout } from "../../ui";
import { HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { taskStatusLabel } from "../teamTasks";

type Kind = "workflow" | "swarm";
type Question = { question: string; choices: string[]; room: boolean };
type AnswerPayload = { message: string; request_id: string; reply_choice_index?: number };
type Step = { clarification?: Question; step_id: string; task_id: string; subject: string; owner?: string; status: string; result?: string; review_id?: string; require_grounding?: boolean };
type Activity = {
  kind: Kind; session: string; parent_run?: string; team_id?: string; pending_id?: string; run_id?: string; request_id: string;
  preview?: { destination: string; completion: string; actors: string[]; reviews: string[]; composition: string[] };
  proposal?: { step: string; name: string; input: string; token: string; budget?: { rounds: number; dispatches: number } };
  controls?: { request_id: string }[];
  can_pause?: boolean; can_resume?: boolean;
  name?: string; goal?: string; request?: { input?: string; args?: Record<string, string>; role_mapping?: Record<string, string> }; steps: Step[];
  budget?: [string, number, number][] | { rounds: number; dispatches: number };
  swarm?: { state: string; reason?: string; feedback?: string; summary?: string; rounds_left: number; dispatches_left: number };
};
type Target = { id: string; name: string };
const kinds: Kind[] = ["workflow", "swarm"];

export function RunActivity(props: {
  sdk: PanelSdk; session: string; team?: Target; receipt?: string; chinese: () => boolean; revision: number;
  projectId?: string | null; onAnswered(): void;
  onOpenTask(runId: string, taskId: string, team?: Target, trigger?: ViewRef): void;
}) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const rows = signal<Activity[]>([]);
  const busy = signal(false);
  const failure = signal("");
  const unavailable = signal(false);
  const cancel = signal("");
  // A failed read unmounts the form. Keep only unconfirmed answers until an authoritative read.
  const retries = new Map<string, { team?: string; payload: AnswerPayload }>();
  const answerKey = (row: Activity, task: string) => JSON.stringify([row.session, row.team_id, row.run_id, task]);
  const accessLost = (error: RpcError) => [-32000, -32008, RESOURCE_NOT_FOUND].includes(error.code);
  const transient = (error: unknown) => !(error instanceof RpcError) ||
    (!accessLost(error) && error.code !== -32601 && error.code !== -32602);
  let targets: Target[] = [];
  let uncertain: { run: string; request: string; action: string } | undefined;
  let epoch = 0;
  let read = 0;
  let disposed = false;
  const address = (id?: string) => ({ ...(props.team ? {} : { session: props.session }), ...(id ? { team_id: id } : {}) });
  async function refresh() {
    const ticket = ++read;
    const scope = sdk.connectionScope();
    const current = () => !disposed && ticket === read && sdk.active() && scope === sdk.connectionScope();
    if (!sdk.active() || sdk.connection().state !== "connected") return;
    try {
      let teams = props.team ? [props.team] : [];
      let failed = false;
      let teamsUnknown = false;
      const unread = new Set<string | undefined>();
      if (!props.team) {
        try {
          teams = (await sdk.invokeOnConnection("teams.list") as { teams: Target[] }).teams;
          if (!Array.isArray(teams)) throw new Error("Missing team snapshot");
        } catch (error) { teams = []; failed = true; teamsUnknown = transient(error); }
      }
      if (!current()) return;
      const groups = props.team ? [props.team.id] : [undefined, ...teams.map(team => team.id)];
      const snapshots: Activity[][] = [];
      // A private conversation may explicitly target a team. Bound RPC concurrency to one target.
      for (const id of groups) {
        if (!current()) return;
        snapshots.push(...await Promise.all(kinds.flatMap(kind => ["pending", "list_runs"].map(async op => {
          try {
            const result = await sdk.invokeOnConnection(`${kind}.${op}`, address(id)) as { pending?: Activity[]; runs?: Activity[] };
            const items = op === "pending" ? result.pending : result.runs;
            if (!Array.isArray(items)) throw new Error("Missing activity snapshot");
            // Core normalizes the session key segments. The original team ID is a separate field.
            return items.filter(row => row.kind === kind && (row.team_id ?? undefined) === id &&
              (props.team ? /^agent:[^:]+:team_chat:[^:]+$/.test(row.session) : row.session === props.session) &&
              (op === "pending" ? !!row.pending_id : !!row.run_id));
          } catch (error) {
            if (kind === "workflow" && op === "list_runs" && transient(error)) unread.add(id);
            // A host without this capability has no activity surface for it.
            if (!(error instanceof RpcError && error.code === -32601)) failed = true;
            return [];
          }
        }))));
      }
      if (!current()) return;
      targets = teams;
      const next = snapshots.flat();
      for (const [key, { team }] of retries) {
        if (unread.has(team) || (team && teamsUnknown)) continue;
        if (!next.some(row => row.kind === "workflow" && row.steps.some(step => step.status === "paused" &&
          step.clarification?.room === !!props.team && answerKey(row, step.task_id) === key))) retries.delete(key);
      }
      const index = props.receipt ? next.findIndex(row => (row.run_id ?? row.pending_id) === props.receipt) : -1;
      if (index > 0) next.unshift(...next.splice(index, 1));
      if (uncertain && next.some(row => row.run_id === uncertain?.run && row.controls?.some(control => control.request_id === uncertain?.request))) {
        uncertain = undefined;
        failure.set("");
      }
      rows.set(next);
      unavailable.set(failed);
    } catch {
      if (current()) { rows.set([]); unavailable.set(true); }
    }
  }
  effect(() => {
    props.session; props.projectId; props.team?.id; sdk.connectionScope(); sdk.connection().state; sdk.connection().subject;
    untracked(() => {
      ++epoch;
      retries.clear();
      ++read;
      uncertain = undefined;
      rows.set([]);
      busy.set(false);
      failure.set("");
      cancel.set("");
      unavailable.set(false);
    });
  });
  effect(() => {
    props.session; props.projectId; props.team?.id; props.revision; sdk.connectionScope(); sdk.connection().state; sdk.connection().subject;
    untracked(() => void refresh());
  });
  const off = sdk.on("team.", ({ topic }) => {
    if (topic === "team.changed" || topic === `team.${props.team?.id}.system` || topic.startsWith(`team.${props.team?.id}.task.`)) {
      if (topic === "team.changed") rows.set([]);
      void refresh();
    }
  });
  const stream = sdk.on("stream.", ({ topic }) => {
    if (!props.team && (topic === "stream.run_complete" || topic === "stream.run_error")) void refresh();
  });
  const connection = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void refresh();
  });
  cleanup(() => { disposed = true; off(); stream(); connection(); });

  function answerForm(question: () => Question, row: Activity, task: string) {
    const run = row.run_id!;
    const key = answerKey(row, task);
    const draft = signal("");
    const composing = signal(false);
    const sending = signal(false);
    const answered = signal(false);
    const error = signal("");
    const retry = signal<AnswerPayload | null>(retries.get(key)?.payload ?? null);
    const label = (text: string) => `${text} ${run} ${task}`;
    const source = props.team ? { team_id: props.team.id } : {
      session_key: props.session, ...(props.projectId ? { project_id: props.projectId } : {}),
    };
    const method = props.team ? "teams.chat.send" : "chat.send";
    const generation = epoch;
    const scope = sdk.connectionScope();
    let mounted = true;
    cleanup(() => { mounted = false; });
    const current = () => mounted && !disposed && generation === epoch && sdk.active() && sdk.connectionScope() === scope;
    async function submit(text: string, choice?: number) {
      if (!current() || sending() || answered() || composing() || !text.trim()) return;
      const payload = retry() ?? {
        request_id: newIdempotencyKey(),
        ...(choice === undefined ? { message: text.trim() } : { message: text, reply_choice_index: choice }),
      };
      retries.set(key, { team: row.team_id ?? undefined, payload });
      sending.set(true);
      error.set("");
      try {
        const result = await sdk.invokeOnConnection(method, {
          ...source, ...payload, reply_to_task_id: task,
        }) as { workflow_answer?: { run_id: string; task_id: string } };
        if (result.workflow_answer?.run_id !== run || result.workflow_answer.task_id !== task) throw new Error("Missing answer receipt");
        if (!current()) return;
        retries.delete(key);
        answered.set(true);
        props.onAnswered();
        void refresh();
      } catch (failure) {
        if (!current()) return;
        // Core may return INVALID_PARAMS while a previous delivery is still unconfirmed.
        if (failure instanceof RpcError && failure.code !== HOST_UNAVAILABLE &&
          !/Chat delivery pending|Cannot verify chat delivery/.test(failure.message)) {
          retries.delete(key);
          retry.set(null);
          if (accessLost(failure)) rows.set([]);
          else if (payload.reply_choice_index === undefined) draft.set(payload.message);
          error.set(t("Answer declined. Check the question and try again.", "回答未被接受，请核对问题后重试。"));
        } else {
          retry.set(payload);
        }
        void refresh();
      } finally {
        if (current()) sending.set(false);
      }
    }
    return <If when={!answered()}><View class="gap-1">
      <Text class="text-sm font-semibold text-foreground">{question().question}</Text>
      <If when={!!error()}><PanelStatus error message={error()} /></If>
      <If when={retry()} else={<If when={question().choices.length > 0} else={<View class="gap-1">
        <PanelInput accessibilityLabel={label(t("Answer", "回答"))} value={draft()} disabled={sending()}
          placeholder={t("Your answer", "输入回答")} onChange={({ value }) => draft.set(value)}
          onCompositionChange={({ composing: active }) => composing.set(active)} submitBehavior="submit"
          onSubmit={() => void submit(draft())} />
        <PanelAction class="self-start" disabled={sending() || composing() || !draft().trim()} label={t("Send answer", "提交回答")}
          accessibilityLabel={label(t("Send answer", "提交回答"))} onPress={() => void submit(draft())} />
      </View>}>
        <View class="flex-row flex-wrap gap-1"><Each of={question().choices}>{(choice, index) =>
          <PanelAction disabled={sending()} accessibilityLabel={label(choice())} label={choice()} onPress={() => void submit(choice(), index())} />
        }</Each></View>
      </If>}>{pending => <View class="gap-1">
        <PanelStatus error message={t("Answer unconfirmed. Check progress or retry the same answer.", "回答尚未确认，请刷新进度或重试原回答。")} />
        <Text>{pending().message}</Text>
        <PanelAction class="self-start" disabled={sending()} label={t("Retry answer", "重试回答")} onPress={() => void submit(pending().message)} />
      </View>}</If>
    </View></If>;
  }

  async function write(row: Activity, action: string, details: Record<string, unknown> = {}) {
    if (busy() || !rows().includes(row) || !sdk.active()) return;
    const generation = epoch;
    const operation = JSON.stringify([action, details]);
    const request = uncertain && uncertain.run === row.run_id && uncertain.action === operation ? uncertain.request : newIdempotencyKey();
    ++read;
    busy.set(true); failure.set(""); cancel.set("");
    try {
      await sdk.invokeOnConnection(`${row.kind}.${row.pending_id ? "confirm" : "control"}`, {
        ...address(row.team_id), ...(row.pending_id ? { pending_id: row.pending_id, accepted: action === "accept" }
          : { run_id: row.run_id, request_id: request, action, ...details }),
      });
    } catch (error) {
      if (!disposed && generation === epoch) {
        if (row.run_id && error instanceof RpcError && error.code === HOST_UNAVAILABLE) {
          uncertain = { run: row.run_id, request, action: operation };
          try {
            const receipt = await sdk.invokeOnConnection(`${row.kind}.status`, { ...address(row.team_id), run_id: row.run_id }) as Activity;
            if (generation === epoch && receipt.run_id === row.run_id && receipt.controls?.some(control => control.request_id === request)) {
              uncertain = undefined;
              return;
            }
          } catch { /* The next snapshot also carries committed control receipts. */ }
        }
        if (!disposed && generation === epoch) failure.set((error as Error).message);
      }
    } finally {
      if (!disposed && generation === epoch) {
        await refresh();
        if (!disposed && generation === epoch) busy.set(false);
      }
    }
  }
  const parameters = (row: Activity) => [
    ...Object.entries(row.request?.args ?? {}).map(([name, value]) => `${name} = ${value}`),
    ...Object.entries(row.request?.role_mapping ?? {}).map(([role, member]) => `${role} → ${member}`),
  ].join("\n");
  const budget = (row: Activity) => {
    const value = row.budget;
    if (Array.isArray(value)) return value.map(([id, seconds, retries]) => `${id} · ${seconds}s · ${t("retries", "重试")} ${retries}`).join("\n");
    const rounds = row.swarm?.rounds_left ?? value?.rounds;
    const dispatches = row.swarm?.dispatches_left ?? value?.dispatches;
    return rounds == null ? "" : t(`${rounds} ${rounds === 1 ? "round" : "rounds"} · ${dispatches} ${dispatches === 1 ? "dispatch" : "dispatches"} left`, `剩余 ${rounds} 轮 · ${dispatches} 次派发`);
  };
  const state = (row: Activity) => {
    const status = row.swarm?.state;
    if (!status) return "";
    const labels: Record<string, string> = {
      budget: t("Waiting for budget", "等待预算决定"), ready: t("Ready", "准备就绪"),
      deciding: t("Planning", "正在分工"), waiting: t("Waiting", "等待中"), partial: t("Partial result", "部分完成"),
    };
    return ` · ${labels[status] ?? taskStatusLabel(status, props.chinese())}`;
  };
  return <If when={rows().length > 0 || unavailable() || !!failure()}>
    <Scroll class={`${touchLayout() ? (props.team ? "max-h-64" : "max-h-52") : "max-h-56"} shrink-0 border-t border-border`}>
      <View class="gap-1 py-1">
        <If when={!!failure()}><PanelStatus error message={failure()} /></If>
        <If when={unavailable()}><PanelStatus error message={t("Some runs could not be loaded", "部分运行无法读取")} /></If>
        <PanelAction tone="quiet" class="self-start" disabled={busy()} onPress={() => { failure.set(""); void refresh(); }} label={t("Refresh progress", "刷新进度")} />
        <Each of={rows()} key={row => JSON.stringify([row.kind, row.session, row.team_id, row.pending_id ?? row.run_id])}>{(row) => {
          const target = () => targets.find(team => team.id === row().team_id);
          const kind = () => row().kind === "workflow" ? t("Workflow", "工作流") : t("Swarm", "动态协作");
          const paused = () => row().can_resume === true;
          const failed = () => row().swarm?.state === "failed" || row().steps.some(step => step.status === "failed");
          const finished = () => row().swarm ? ["completed", "partial", "cancelled"].includes(row().swarm!.state) : row().steps.length > 0 && row().steps.every(step => ["completed", "cancelled", "skipped"].includes(step.status));
          return <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm font-semibold text-foreground">{kind()} · {row().name || row().goal} · {row().run_id || t("Preview", "预览")}</Text>
            <Text class="text-xs text-muted-foreground">{target() ? t(`Shared with ${target()!.name}`, `共享给 ${target()!.name}`) : t("Private conversation", "仅当前私聊")}{state(row())}</Text>
            <If when={row().pending_id ? row().preview : null}>{(preview) => <View class="gap-1">
              <Text class="text-sm text-foreground">{preview().destination === "team_chat"
                ? t("Results return to this team chat", "结果返回本群聊") : t("Results return to this conversation", "结果返回本会话")}</Text>
              <If when={preview().actors.length > 0}><Text>{t("Assigned", "分工")} · {preview().actors.join(", ")}</Text></If>
              <If when={preview().composition.length > 0}><Text>{t("Calls", "组合调用")} · {preview().composition.join(", ")}</Text></If>
              <If when={preview().reviews.length > 0}><Text>{t("Review", "审核点")} · {preview().reviews.map(item => item === "workflow_proposal" ? t("Workflow proposal", "工作流提案") : item).join(", ")}</Text></If>
              <Text>{preview().completion === "summary" ? t("Completion · Final summary", "完成条件 · 最终汇总") : t("Completion · All steps settled", "完成条件 · 全部步骤结算")}</Text>
            </View>}</If>
            <If when={row().request?.input}>{(input) => <Text class="text-sm text-foreground">{input()}</Text>}</If>
            <If when={parameters(row())}><Text class="text-sm text-foreground">{parameters(row())}</Text></If>
            <If when={budget(row())}><Text class="text-xs text-muted-foreground">{budget(row())}</Text></If>
            <If when={row().swarm?.reason}>{(reason) => <Text class="text-sm text-foreground">{reason()}</Text>}</If>
            <If when={row().swarm?.feedback}>{(feedback) => <Text class="text-sm text-foreground">{feedback()}</Text>}</If>
            <If when={row().swarm?.state === "approval" && !!row().proposal?.token ? row().proposal : null}>{(proposal) => <View class="gap-1">
              <Text class="font-semibold text-foreground">{proposal().step} · {proposal().name}</Text>
              <Text>{proposal().input}</Text>
              <If when={proposal().budget}>{(limits) => <Text>{limits().rounds} {t("rounds", "轮")} · {limits().dispatches} {t("dispatches", "次派发")}</Text>}</If>
              <View class="flex-row flex-wrap gap-1">
                <PanelAction disabled={busy()} label={t("Approve proposal", "批准提案")} onPress={() => void write(row(), "approve", { token: proposal().token })} />
                <PanelAction disabled={busy()} label={t("Decline proposal", "拒绝提案")} onPress={() => void write(row(), "decline", { token: proposal().token })} />
              </View>
            </View>}</If>
            <Each of={row().steps} key={step => `${step.task_id}:${step.review_id ?? ""}`}>{(step) => {
              let trigger: ViewRef | undefined;
              const evidence = signal({ kind: "", source: "", value: "" });
              const review = (approve: boolean) => write(row(), approve ? "approve_step" : "reject_step", {
                task_id: step().task_id, review_id: step().review_id,
                ...(approve && step().require_grounding ? { grounding: evidence() } : {}),
              });
              return <View class="gap-1">
                <Text class="text-sm text-foreground">{step().step_id} · {step().subject} · {step().owner || t("Unassigned", "待分配")} · {taskStatusLabel(step().status, props.chinese())}</Text>
                <If when={row().kind === "workflow" && row().run_id && !row().parent_run && step().status === "paused" &&
                  step().owner === "__clarify__" && step().clarification?.room === !!props.team ? step().clarification : null}>{question => answerForm(question, row(), step().task_id)}</If>
                <If when={step().result}>{(result) => <Text class="text-sm text-foreground">{result()}</Text>}</If>
                <If when={!row().team_id && step().status === "waiting_review" && step().review_id}>
                  <If when={step().require_grounding}>
                    <PanelSelect label={t("Evidence type", "证据类型")} placeholder={t("Select evidence type", "选择证据类型")}
                      value={evidence().kind || null} disabled={busy()} items={[
                        { value: "exit_code", title: t("Exit code", "退出码") }, { value: "numeric", title: t("Numeric measurement", "数值测量") },
                        { value: "line_count", title: t("Line count", "行数") },
                      ]} onChange={kind => evidence.update(previous => ({ ...previous, kind: kind ?? "" }))} />
                    <PanelInput accessibilityLabel={t("Evidence source", "证据来源")} placeholder={t("Command or data source", "命令或数据来源")}
                      value={evidence().source} onChange={({ value }) => evidence.update(previous => ({ ...previous, source: value }))} />
                    <PanelInput accessibilityLabel={t("Measured result", "实测结果")} placeholder={t("Measured result", "实测结果")}
                      value={evidence().value} onChange={({ value }) => evidence.update(previous => ({ ...previous, value }))} />
                  </If>
                  <View class="flex-row flex-wrap gap-1">
                    <PanelAction disabled={busy()} label={t("Approve step", "批准步骤")} onPress={() => void review(true)} />
                    <PanelAction disabled={busy()} label={t("Reject step", "拒绝步骤")} onPress={() => void review(false)} />
                  </View>
                </If>
                <If when={target()}><PanelAction tone="quiet" class="self-start" ref={node => { trigger = node; }}
                  accessibilityLabel={`${t("View task", "查看任务")} ${row().run_id} ${step().task_id}`} label={t("View task", "查看任务")}
                  onPress={() => props.onOpenTask(row().run_id!, step().task_id, target(), trigger)} /></If>
              </View>;
            }}</Each>
            <If when={row().swarm?.summary}>{(summary) => <Text class="text-sm text-foreground">{summary()}</Text>}</If>
            <View class="flex-row flex-wrap gap-1">
              <If when={row().pending_id}>
                <PanelAction disabled={busy()} label={t("Confirm", "确认启动")} onPress={() => void write(row(), "accept")} />
                <PanelAction disabled={busy()} label={t("Decline", "拒绝")} onPress={() => void write(row(), "decline")} />
              </If>
              <If when={row().run_id && !finished()}>
                <If when={row().swarm?.state === "budget"}>
                  <PanelAction disabled={busy()} label={t("Add 1 round and 1 dispatch", "增加一轮和一次派发")} onPress={() => void write(row(), "budget", { decision: { Increase: { rounds: 1, dispatches: 1 } } })} />
                  <If when={row().parent_run}><PanelAction disabled={busy()} label={t("Cancel step", "取消步骤")} onPress={() => void write(row(), "budget", { decision: "Cancel" })} /></If>
                  <PanelAction disabled={busy()} label={t("Finish", "结束并汇总")} onPress={() => void write(row(), "budget", { decision: "Finish" })} />
                </If>
                <If when={!row().parent_run}>
                  <If when={paused() || failed() || row().can_pause}>
                    <PanelAction disabled={busy()} label={paused() ? t("Resume", "恢复") : failed() ? t("Retry failed", "重试失败步骤") : t("Pause", "暂停")}
                      onPress={() => void write(row(), paused() ? "resume" : failed() ? "retry_failed" : "pause")} />
                  </If>
                  <PanelAction disabled={busy()} label={cancel() === row().run_id ? t(`Confirm cancel ${row().run_id}`, `确认取消 ${row().run_id}`) : t(`Cancel ${kind()}`, `取消${kind()}`)}
                    onPress={() => cancel() === row().run_id ? void write(row(), "cancel") : cancel.set(row().run_id!)} />
                </If>
              </If>
            </View>
          </View>;
        }}</Each>
      </View>
    </Scroll>
  </If>;
}
