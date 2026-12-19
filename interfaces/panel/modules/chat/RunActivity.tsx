import { cleanup, effect, Scroll, signal, Text, untracked, View, type ViewRef } from "nsh";
import { PanelAction, PanelStatus, touchLayout } from "../../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { taskStatusLabel } from "../teamTasks";

type Kind = "workflow" | "swarm";
type Step = { step_id: string; task_id: string; subject: string; owner?: string; status: string; result?: string };
type Activity = {
  kind: Kind; session: string; parent_run?: string; team_id?: string; pending_id?: string; run_id?: string; request_id: string;
  controls?: { request_id: string }[];
  name?: string; goal?: string; request?: { input?: string; args?: Record<string, string>; role_mapping?: Record<string, string> }; steps: Step[];
  budget?: [string, number, number][] | { rounds: number; dispatches: number };
  swarm?: { state: string; reason?: string; feedback?: string; summary?: string; rounds_left: number; dispatches_left: number };
};
type Target = { id: string; name: string };
const kinds: Kind[] = ["workflow", "swarm"];

export function RunActivity(props: {
  sdk: PanelSdk; session: string; team?: Target; receipt?: string; chinese: () => boolean; revision: number;
  onOpenTask(runId: string, taskId: string, team?: Target, trigger?: ViewRef): void;
}) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const rows = signal<Activity[]>([]);
  const busy = signal(false);
  const failure = signal("");
  const unavailable = signal(false);
  const cancel = signal("");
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
      if (!props.team) {
        try { teams = (await sdk.invokeOnConnection("teams.list") as { teams: Target[] })?.teams ?? []; }
        catch { failed = true; }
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
            // Core normalizes the session key segments. The original team ID is a separate field.
            return (items ?? []).filter(row => row.kind === kind && (row.team_id ?? undefined) === id &&
              (props.team ? /^agent:[^:]+:team_chat:[^:]+$/.test(row.session) : row.session === props.session) &&
              (op === "pending" ? !!row.pending_id : !!row.run_id));
          } catch (error) {
            // A host without this capability has no activity surface for it.
            if (!(error instanceof RpcError && error.code === -32601)) failed = true;
            return [];
          }
        }))));
      }
      if (!current()) return;
      targets = teams;
      const next = snapshots.flat();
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
    props.session; props.team?.id; sdk.connectionScope(); sdk.connection().state; sdk.connection().subject;
    untracked(() => {
      ++epoch;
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
    props.session; props.team?.id; props.revision; sdk.connectionScope(); sdk.connection().state; sdk.connection().subject;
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

  async function write(row: Activity, action: string, decision?: unknown) {
    if (busy() || !rows().includes(row) || !sdk.active()) return;
    const generation = epoch;
    const operation = JSON.stringify([action, decision]);
    const request = uncertain && uncertain.run === row.run_id && uncertain.action === operation ? uncertain.request : newIdempotencyKey();
    ++read;
    busy.set(true); failure.set(""); cancel.set("");
    try {
      await sdk.invokeOnConnection(`${row.kind}.${row.pending_id ? "confirm" : "control"}`, {
        ...address(row.team_id), ...(row.pending_id ? { pending_id: row.pending_id, accepted: action === "accept" }
          : { run_id: row.run_id, request_id: request, action, ...(decision ? { decision } : {}) }),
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
    <Scroll class={touchLayout() ? "max-h-64 shrink-0 border-t border-border" : "max-h-56 shrink-0 border-t border-border"}>
      <View class="gap-1 py-1">
        <If when={!!failure()}><PanelStatus error message={failure()} /></If>
        <If when={unavailable()}><PanelStatus error message={t("Some runs could not be loaded", "部分运行无法读取")} /></If>
        <PanelAction tone="quiet" class="self-start" disabled={busy()} onPress={() => { failure.set(""); void refresh(); }} label={t("Refresh progress", "刷新进度")} />
        <Each of={rows()} key={row => `${row.kind}:${row.pending_id ?? row.run_id}`}>{(row) => {
          const target = () => targets.find(team => team.id === row().team_id);
          const kind = () => row().kind === "workflow" ? t("Workflow", "工作流") : t("Swarm", "动态协作");
          const paused = () => row().swarm?.state === "paused" || row().steps.some(step => step.status === "paused");
          const failed = () => row().swarm?.state === "failed" || row().steps.some(step => step.status === "failed");
          const finished = () => row().swarm ? ["completed", "partial", "cancelled"].includes(row().swarm!.state) : row().steps.length > 0 && row().steps.every(step => ["completed", "cancelled", "skipped"].includes(step.status));
          return <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm font-semibold text-foreground">{kind()} · {row().name || row().goal} · {row().run_id || t("Preview", "预览")}</Text>
            <Text class="text-xs text-muted-foreground">{target() ? t(`Shared with ${target()!.name}`, `共享给 ${target()!.name}`) : t("Private conversation", "仅当前私聊")}{state(row())}</Text>
            <If when={row().request?.input}>{(input) => <Text class="text-sm text-foreground">{input()}</Text>}</If>
            <If when={parameters(row())}><Text class="text-sm text-foreground">{parameters(row())}</Text></If>
            <If when={budget(row())}><Text class="text-xs text-muted-foreground">{budget(row())}</Text></If>
            <If when={row().swarm?.reason}>{(reason) => <Text class="text-sm text-foreground">{reason()}</Text>}</If>
            <If when={row().swarm?.feedback}>{(feedback) => <Text class="text-sm text-foreground">{feedback()}</Text>}</If>
            <Each of={row().steps} key={step => step.task_id}>{(step) => {
              let trigger: ViewRef | undefined;
              return <View class="gap-1">
                <Text class="text-sm text-foreground">{step().step_id} · {step().subject} · {step().owner || t("Unassigned", "待分配")} · {taskStatusLabel(step().status, props.chinese())}</Text>
                <If when={step().result}>{(result) => <Text class="text-sm text-foreground">{result()}</Text>}</If>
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
                  <PanelAction disabled={busy()} label={t("Add 1 round and 1 dispatch", "增加一轮和一次派发")} onPress={() => void write(row(), "budget", { Increase: { rounds: 1, dispatches: 1 } })} />
                  <If when={row().parent_run}><PanelAction disabled={busy()} label={t("Cancel step", "取消步骤")} onPress={() => void write(row(), "budget", "Cancel")} /></If>
                  <PanelAction disabled={busy()} label={t("Finish", "结束并汇总")} onPress={() => void write(row(), "budget", "Finish")} />
                </If>
                <If when={!row().parent_run}>
                  <PanelAction disabled={busy()} label={failed() ? t("Retry failed", "重试失败步骤") : paused() ? t("Resume", "恢复") : t("Pause", "暂停")}
                    onPress={() => void write(row(), failed() ? "retry_failed" : paused() ? "resume" : "pause")} />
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
