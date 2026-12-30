import { messageSignal, type Translator } from "../../i18n";
import { cleanup, effect, Scroll, signal, Text, untracked, View, type ViewRef } from "nsh";
import { PanelAction, PanelInput, PanelSelect, PanelStatus, touchLayout } from "../../ui";
import { HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { taskStatusLabel } from "../teamTasks";

import type { RecoveryView } from "./Recovery";
import { readActivity, type Activity, type Question, type Target } from "./readActivity";

type AnswerPayload = { message: string; request_id: string; reply_choice_index?: number; expected_revision?: number };

export function RunActivity(props: {
  sdk: PanelSdk; session: string; team?: Target; receipt?: string; t: Translator; revision: number;
  projectId?: string | null; recovery?: RecoveryView | null; agentRevision?(): number | undefined; onAnswered(): void;
  onOpenTask(runId: string, taskId: string, team?: Target, trigger?: ViewRef): void;
}) {
  const { sdk } = props;
  const { t } = props;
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
      const snapshot = await readActivity(async (method, params) => {
        for (let attempt = 0; ; attempt++) {
          if (!current()) throw new Error("activity refresh superseded");
          try {
            return await sdk.invokeOnConnection(method, params);
          } catch (error) {
            if (attempt >= 2 || !(error instanceof RpcError) || error.code !== HOST_UNAVAILABLE ||
                error.message !== "the ordinary RPC queue is full") throw error;
            await new Promise(resolve => setTimeout(resolve, attempt === 0 ? 64 : 256));
          }
        }
      },
        props.session, props.team, current, error => error instanceof RpcError && error.code === -32601
          ? "missing" : transient(error) ? "transient" : "denied");
      if (!snapshot || !current()) return;
      const { teams, next, failed, unread, teamsUnknown } = snapshot;
      targets = teams;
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
  const activityIdentity = () => {
    const { state, subject } = sdk.connection();
    return [sdk.connectionScope(), state, subject, props.session, props.projectId, props.team?.id] as const;
  };
  let identity: ReturnType<typeof activityIdentity> | undefined;
  effect(() => {
    const next = activityIdentity();
    props.revision;
    untracked(() => {
      // Reset before issuing the first read, regardless of effect scheduling order.
      if (!identity || next.some((value, index) => value !== identity?.[index])) {
        identity = next;
        ++epoch;
        retries.clear();
        ++read;
        uncertain = undefined;
        targets = [];
        rows.set([]);
        busy.set(false);
        failure.set("");
        cancel.set("");
        unavailable.set(false);
      }
      void refresh();
    });
  });
  const off = sdk.on("team.", ({ topic }) => {
    if (topic === "team.changed" || topic === `team.${props.team?.id}.system` || topic.startsWith(`team.${props.team?.id}.task.`)) {
      if (topic === "team.changed") rows.set([]);
      void refresh();
    }
  });
  let terminalRefresh: ReturnType<typeof setTimeout> | undefined;
  const stream = sdk.on("stream.", ({ topic }) => {
    if (props.team || (topic !== "stream.run_complete" && topic !== "stream.run_error") || terminalRefresh !== undefined) return;
    terminalRefresh = setTimeout(() => {
      terminalRefresh = undefined;
      void refresh();
    }, 1000);
  });
  const connection = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void refresh();
  });
  cleanup(() => { disposed = true; clearTimeout(terminalRefresh); off(); stream(); connection(); });

  function answerForm(question: () => Question, row: Activity, task: string) {
    const run = row.run_id!;
    const key = answerKey(row, task);
    const draft = signal("");
    const composing = signal(false);
    const sending = signal(false);
    const answered = signal(false);
    const error = messageSignal(t);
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
      const revision = props.team || props.projectId ? undefined : props.agentRevision?.();
      const payload = retry() ?? {
        request_id: newIdempotencyKey(),
        ...(revision === undefined ? {} : { expected_revision: revision }),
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
          error.set({ key: "chat.panel.run_answer_declined_check_the_question_and_try", args: undefined });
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
        <PanelInput accessibilityLabel={label(t("chat.panel.run_answer"))} value={draft()} disabled={sending()}
          placeholder={t("chat.panel.run_your_answer")} onChange={({ value }) => draft.set(value)}
          onCompositionChange={({ composing: active }) => composing.set(active)} submitBehavior="submit"
          onSubmit={() => void submit(draft())} />
        <PanelAction class="self-start" disabled={sending() || composing() || !draft().trim()} label={t("chat.panel.run_send_answer")}
          accessibilityLabel={label(t("chat.panel.run_send_answer"))} onPress={() => void submit(draft())} />
      </View>}>
        <View class="flex-row flex-wrap gap-1"><Each of={question().choices}>{(choice, index) =>
          <PanelAction disabled={sending()} accessibilityLabel={label(choice())} label={choice()} onPress={() => void submit(choice(), index())} />
        }</Each></View>
      </If>}>{pending => <View class="gap-1">
        <PanelStatus error message={t("chat.panel.run_answer_unconfirmed_check_progress_or_retry_the")} />
        <Text>{pending().message}</Text>
        <PanelAction class="self-start" disabled={sending()} label={t("chat.panel.run_retry_answer")} onPress={() => void submit(pending().message)} />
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
    if (Array.isArray(value)) return value.map(([id, seconds, retries]) => `${id} · ${seconds}s · ${t("chat.panel.run_retries")} ${retries}`).join("\n");
    const rounds = row.swarm?.rounds_left ?? value?.rounds;
    const dispatches = row.swarm?.dispatches_left ?? value?.dispatches;
    return rounds == null || dispatches == null ? "" : t("chat.panel.run_remaining", {
      rounds: t("chat.panel.run_rounds_count", { count: rounds }),
      dispatches: t("chat.panel.run_dispatch_count", { count: dispatches }),
    });
  };
  const state = (row: Activity) => {
    const status = row.swarm?.state;
    if (!status) return "";
    const labels: Record<string, string> = {
      budget: t("chat.panel.run_waiting_for_budget"), ready: t("chat.panel.run_ready"),
      deciding: t("chat.panel.run_planning"), waiting: t("chat.panel.run_waiting"), partial: t("chat.panel.run_partial_result"),
    };
    return ` · ${labels[status] ?? taskStatusLabel(status, props.t)}`;
  };
  return <If when={rows().length > 0 || unavailable() || !!failure()}>
    <Scroll class={`${touchLayout() ? (props.team ? "max-h-64" : "max-h-52") : "max-h-56"} shrink-0 border-t border-border`}>
      <View class="gap-1 py-1">
        <If when={!!failure()}><PanelStatus error message={failure()} /></If>
        <If when={unavailable()}><PanelStatus error message={t("chat.panel.run_some_runs_could_not_be_loaded")} /></If>
        <PanelAction tone="quiet" class="self-start" disabled={busy()} onPress={() => { failure.set(""); void refresh(); }} label={t("chat.panel.run_refresh_progress")} />
        <Each of={rows()} key={row => JSON.stringify([row.kind, row.session, row.team_id, row.pending_id ?? row.run_id])}>{(row) => {
          const target = () => targets.find(team => team.id === row().team_id);
          const kind = () => row().kind === "workflow" ? t("chat.panel.run_workflow") : t("chat.panel.run_swarm");
          const paused = () => row().can_resume === true;
          const failed = () => row().swarm?.state === "failed" || row().steps.some(step => step.status === "failed");
          const finished = () => row().swarm ? ["completed", "partial", "cancelled"].includes(row().swarm!.state) : row().steps.length > 0 && row().steps.every(step => ["completed", "cancelled", "skipped"].includes(step.status));
          return <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm font-semibold text-foreground">{kind()} · {row().name || row().goal} · {row().run_id || t("chat.panel.run_preview")}</Text>
            <Text class="text-xs text-muted-foreground">{target() ? t("chat.panel.run_shared_with_name", { name: String(target()!.name) }) : t("chat.panel.run_private_conversation")}{state(row())}</Text>
            <If when={row().pending_id ? row().preview : null}>{(preview) => <View class="gap-1">
              <Text class="text-sm text-foreground">{preview().destination === "team_chat"
                ? t("chat.panel.run_results_return_to_this_team_chat") : t("chat.panel.run_results_return_to_this_conversation")}</Text>
              <If when={preview().actors.length > 0}><Text>{t("chat.panel.run_assigned")} · {preview().actors.join(", ")}</Text></If>
              <If when={preview().composition.length > 0}><Text>{t("chat.panel.run_calls")} · {preview().composition.join(", ")}</Text></If>
              <If when={preview().reviews.length > 0}><Text>{t("chat.panel.run_review")} · {preview().reviews.map(item => item === "workflow_proposal" ? t("chat.panel.run_workflow_proposal") : item).join(", ")}</Text></If>
              <Text>{preview().completion === "summary" ? t("chat.panel.run_completion_final_summary") : t("chat.panel.run_completion_all_steps_settled")}</Text>
            </View>}</If>
            <If when={row().request?.input}>{(input) => <Text class="text-sm text-foreground">{input()}</Text>}</If>
            <If when={parameters(row())}><Text class="text-sm text-foreground">{parameters(row())}</Text></If>
            <If when={budget(row())}><Text class="text-xs text-muted-foreground">{budget(row())}</Text></If>
            <If when={row().swarm?.reason}>{(reason) => <Text class="text-sm text-foreground">{reason()}</Text>}</If>
            <If when={row().swarm?.feedback}>{(feedback) => <Text class="text-sm text-foreground">{feedback()}</Text>}</If>
            <If when={row().swarm?.state === "approval" && !!row().proposal?.token ? row().proposal : null}>{(proposal) => <View class="gap-1">
              <Text class="font-semibold text-foreground">{proposal().step} · {proposal().name}</Text>
              <Text>{proposal().input}</Text>
              <If when={proposal().budget}>{(limits) => <Text>{limits().rounds} {t("chat.panel.run_rounds")} · {limits().dispatches} {t("chat.panel.run_dispatches")}</Text>}</If>
              <View class="flex-row flex-wrap gap-1">
                <PanelAction disabled={busy()} label={t("chat.panel.run_approve_proposal")} onPress={() => void write(row(), "approve", { token: proposal().token })} />
                <PanelAction disabled={busy()} label={t("chat.panel.run_decline_proposal")} onPress={() => void write(row(), "decline", { token: proposal().token })} />
              </View>
            </View>}</If>
            <Each of={row().steps} key={step => `${step.task_id}:${step.review_id ?? ""}`}>{(step) => {
              let trigger: ViewRef | undefined;
              const dependencies = () => props.recovery?.tasks.find(task => task.task_id === step().task_id)?.dependencies.join(", ");
              const evidence = signal({ kind: "", source: "", value: "" });
              const review = (approve: boolean) => write(row(), approve ? "approve_step" : "reject_step", {
                task_id: step().task_id, review_id: step().review_id,
                ...(approve && step().require_grounding ? { grounding: evidence() } : {}),
              });
              return <View class="gap-1">
                <Text class="text-sm text-foreground">{step().step_id} · {step().subject} · {step().owner || t("chat.panel.run_unassigned")} · {taskStatusLabel(step().status, props.t)}</Text>
                <If when={dependencies()}>{ids => <Text class="text-sm text-muted-foreground">{props.t.locale() === "zh-Hans" ? `依赖 ${ids()}` : `Depends on ${ids()}`}</Text>}</If>
                <If when={row().kind === "workflow" && row().run_id && !row().parent_run && step().status === "paused" &&
                  step().owner === "__clarify__" && step().clarification?.room === !!props.team ? step().clarification : null}>{question => answerForm(question, row(), step().task_id)}</If>
                <If when={step().result}>{(result) => <Text class="text-sm text-foreground">{result()}</Text>}</If>
                <If when={!row().team_id && step().status === "waiting_review" && step().review_id}>
                  <If when={step().require_grounding}>
                    <PanelSelect label={t("chat.panel.run_evidence_type")} placeholder={t("chat.panel.run_select_evidence_type")}
                      value={evidence().kind || null} disabled={busy()} items={[
                        { value: "exit_code", title: t("chat.panel.run_exit_code") }, { value: "numeric", title: t("chat.panel.run_numeric_measurement") },
                        { value: "line_count", title: t("chat.panel.run_line_count") },
                      ]} onChange={kind => evidence.update(previous => ({ ...previous, kind: kind ?? "" }))} />
                    <PanelInput accessibilityLabel={t("chat.panel.run_evidence_source")} placeholder={t("chat.panel.run_command_or_data_source")}
                      value={evidence().source} onChange={({ value }) => evidence.update(previous => ({ ...previous, source: value }))} />
                    <PanelInput accessibilityLabel={t("chat.panel.run_measured_result")} placeholder={t("chat.panel.run_measured_result")}
                      value={evidence().value} onChange={({ value }) => evidence.update(previous => ({ ...previous, value }))} />
                  </If>
                  <View class="flex-row flex-wrap gap-1">
                    <PanelAction disabled={busy()} label={t("chat.panel.run_approve_step")} onPress={() => void review(true)} />
                    <PanelAction disabled={busy()} label={t("chat.panel.run_reject_step")} onPress={() => void review(false)} />
                  </View>
                </If>
                <If when={target()}><PanelAction tone="quiet" class="self-start" ref={node => { trigger = node; }}
                  accessibilityLabel={`${t("chat.panel.run_view_task")} ${row().run_id} ${step().task_id}`} label={t("chat.panel.run_view_task")}
                  onPress={() => props.onOpenTask(row().run_id!, step().task_id, target(), trigger)} /></If>
              </View>;
            }}</Each>
            <If when={row().swarm?.summary}>{(summary) => <Text class="text-sm text-foreground">{summary()}</Text>}</If>
            <View class="flex-row flex-wrap gap-1">
              <If when={row().pending_id}>
                <PanelAction disabled={busy()} label={t("chat.panel.run_confirm")} onPress={() => void write(row(), "accept")} />
                <PanelAction disabled={busy()} label={t("chat.panel.run_decline")} onPress={() => void write(row(), "decline")} />
              </If>
              <If when={row().run_id && !finished()}>
                <If when={row().swarm?.state === "budget"}>
                  <PanelAction disabled={busy()} label={t("chat.panel.run_add_1_round_and_1_dispatch")} onPress={() => void write(row(), "budget", { decision: { Increase: { rounds: 1, dispatches: 1 } } })} />
                  <If when={row().parent_run}><PanelAction disabled={busy()} label={t("chat.panel.run_cancel_step")} onPress={() => void write(row(), "budget", { decision: "Cancel" })} /></If>
                  <PanelAction disabled={busy()} label={t("chat.panel.run_finish")} onPress={() => void write(row(), "budget", { decision: "Finish" })} />
                </If>
                <If when={!row().parent_run}>
                  <If when={paused() || failed() || row().can_pause}>
                    <PanelAction disabled={busy()} label={paused() ? t("chat.panel.run_resume") : failed() ? t("chat.panel.run_retry_failed") : t("chat.panel.run_pause")}
                      onPress={() => void write(row(), paused() ? "resume" : failed() ? "retry_failed" : "pause")} />
                  </If>
                  <PanelAction disabled={busy()} label={cancel() === row().run_id ? t("chat.panel.run_confirm_cancel_run_id", { run_id: String(row().run_id) }) : t("chat.panel.run_cancel_kind", { kind: String(kind()) })}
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
