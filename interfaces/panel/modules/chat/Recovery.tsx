import { Scroll, signal, Text, View, type JSX } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelCheck, PanelStatus } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";

type Binding = { model_provider?: string | null; model?: string | null; session_mode?: string | null; think_level?: string | null };
type RecoveryRun = Binding & { run_id: string; exec_tier?: string | null; memory_mode?: string | null };
type RecoveryRevision = {
  visibility: string; session: string; task: string; child: string; queue: string; process: string;
  members: { task_id: string; head: string; visibility: string }[];
};
const sources = ["task", "child", "queue", "process"] as const;
function position(value: string) {
  return typeof value === "string" && /^(0|[1-9][0-9]{0,19})$/.test(value) &&
    (value.length < 20 || value <= "18446744073709551615");
}
function validRevision(r: RecoveryRevision) {
  return !!r && position(r.visibility) && position(r.session) &&
    sources.every(k => position(r[k]) || r[k] === "unavailable") && Array.isArray(r.members) &&
    r.members.every(m => typeof m?.task_id === "string" && position(m.head) && position(m.visibility));
}
function sameRevision(a: RecoveryRevision, b: RecoveryRevision) {
  return validRevision(a) && a.visibility === b.visibility && a.session === b.session &&
    sources.every(k => a[k] === b[k]) && a.members.length === b.members.length &&
    a.members.every((m, i) => m.task_id === b.members[i].task_id && m.head === b.members[i].head &&
      m.visibility === b.members[i].visibility);
}
function older(incoming: RecoveryView, current: RecoveryView) {
  const a = incoming.revision, b = current.revision;
  const less = (x: string, y: string) => x.length === y.length ? x < y : x.length < y.length;
  if (a.visibility !== b.visibility) return less(a.visibility, b.visibility);
  if (less(a.session, b.session) || sources.some(k => position(a[k]) && position(b[k]) && less(a[k], b[k]))) return true;
  const taskAdvanced = position(a.task) && position(b.task) && less(b.task, a.task);
  const previous = new Map(b.members.map(m => [m.task_id, m] as const));
  return a.members.some(member => {
    const prior = previous.get(member.task_id);
    if (!prior) return false;
    const regressed = member.visibility === prior.visibility ? less(member.head, prior.head) : less(member.visibility, prior.visibility);
    if (!regressed || !taskAdvanced) return regressed;
    // A committed reassignment can start a new run in a different member session.
    const run = incoming.tasks.find(t => t.task_id === member.task_id)?.run?.run_id;
    const oldRun = current.tasks.find(t => t.task_id === member.task_id)?.run?.run_id;
    return !run || !oldRun || run === oldRun;
  });
}
export type RecoveryView = {
  incarnation: string; revision: RecoveryRevision; history_complete: boolean; authority_complete: boolean; protocol_ready: boolean;
  actions: string[]; reason: string | null;
  lag: { source: string; covered: number; pending: number; oldest_at_ms: number | null; error_code: string | null }[];
  run: RecoveryRun | null;
  children: (Binding & { request_id: string; phase: string; parent_run_id?: string | null; timeout_secs?: number | null; binding_pending?: boolean })[];
  tasks: { task_id: string; status: string; dependencies: string[]; run?: RecoveryRun | null; run_status?: string | null }[];
};
type Owner = { subject: string | null; connection: object; workspace: number; key: string | null; selection: number };
function same(a: Owner | null, b: Owner | null) {
  return !!a && !!b && a.subject === b.subject && a.connection === b.connection && a.workspace === b.workspace &&
    a.key === b.key && a.selection === b.selection;
}

// Revisions are ordered only within one incarnation. A retired incarnation may
// never replace its successor, even if a subsequent read returns cached data.
export function recoveryReads(owner: () => Owner | null) {
  const accepted = signal<{ scope: Owner; view: RecoveryView } | null>(null);
  let latest: Owner | null = null;
  const retired = new Set<string>();
  function clear() { latest = null; accepted.set(null); retired.clear(); }
  function begin() {
    const scope = owner();
    if (!same(scope, latest)) clear();
    latest = scope && { ...scope };
    return latest;
  }
  function current(ticket: Owner | null) { return ticket === latest && same(ticket, owner()); }
  function view() {
    const entry = accepted();
    return entry && same(entry.scope, owner()) ? entry.view : null;
  }
  function accept(ticket: Owner | null, value?: RecoveryView | null): "stale" | "history-only" | "accepted" {
    if (!ticket || !current(ticket)) return "stale";
    if (value?.incarnation && retired.has(value.incarnation)) return "stale";
    if (!value?.incarnation || !validRevision(value.revision) ||
        !Array.isArray(value.actions) || !Array.isArray(value.children) || !Array.isArray(value.tasks) || !Array.isArray(value.lag)) {
      accepted.set(null);
      return "history-only";
    }
    const prior = view();
    if (prior?.incarnation === value.incarnation && older(value, prior)) return "stale";
    if (prior && prior.incarnation !== value.incarnation) retired.add(prior.incarnation);
    accepted.set({ scope: ticket, view: value });
    return "accepted";
  }
  return { begin, current, accept, clear, view };
}

type Evidence = { facts: unknown[]; sources: string[]; inferences: string[]; conflicts: string[]; missing: string[]; next_steps: string[] };
type Rescue = { digest: string; evidence: Evidence };
type Action = { kind: "inspect" | "stop" | "continue" } | { kind: "rescue"; workspace: boolean; analyze: boolean } | { kind: "create" };
type RecoverySdk = Pick<PanelSdk, "active" | "connectionScope" | "workspaceGeneration" | "connection" | "invoke">;
export function recoveryControls(sdk: RecoverySdk, selection: () => { key: string | null; selection: number },
  reload: () => Promise<void>, stop: () => Promise<void>, navigate: (key: string) => boolean, translate: Translator) {
  const owner = () => sdk.active() && sdk.connection().state === "connected" ? {
    ...selection(), subject: sdk.connection().subject, workspace: sdk.workspaceGeneration(), connection: sdk.connectionScope(),
  } : null;
  const reads = recoveryReads(owner);
  const pending = signal<Owner | null>(null);
  const feedback = signal<{ scope: Owner; incarnation: string; message: string } | null>(null);
  const rescue = signal<{ view: RecoveryView; workspace: boolean; result: Rescue } | null>(null);
  const busy = () => same(pending(), owner());
  const message = () => {
    const item = feedback();
    return item && same(item.scope, owner()) && reads.view()?.incarnation === item.incarnation ? item.message : null;
  };
  const evidence = () => {
    const item = rescue();
    return item && reads.view() === item.view ? item.result.evidence : null;
  };
  const t = (en: string, zh: string) => translate.locale() === "zh-Hans" ? zh : en;
  function reset() { reads.clear(); pending.set(null); feedback.set(null); rescue.set(null); }
  async function act(action: Action, displayed: RecoveryView) {
    const scope = owner();
    if (!scope?.key || busy() || reads.view() !== displayed || !displayed.actions.includes(action.kind === "create" ? "rescue" : action.kind)) return;
    const source = { session_key: scope.key, incarnation: displayed.incarnation, revision: displayed.revision };
    const prior = rescue();
    if (action.kind === "create" && prior?.view !== displayed) return;
    pending.set(scope);
    rescue.set(null);
    feedback.set(null);
    const current = () => pending() === scope && same(scope, owner());
    const notify = (text: string) => { if (current()) feedback.set({ scope, incarnation: displayed.incarnation, message: text }); };
    try {
      if (action.kind === "inspect") { await reload(); return; }
      if (action.kind === "stop") { await stop(); if (current()) await reload(); return; }
      if (action.kind === "continue") {
        // The spend ceiling or authorization may change without a new log revision.
        await reload();
        const fresh = reads.view();
        if (!current() || !fresh || fresh === displayed || fresh.incarnation !== source.incarnation ||
            !sameRevision(fresh.revision, source.revision) || !fresh.actions.includes("continue")) {
          if (fresh?.incarnation === source.incarnation && fresh.reason === "workspace_feedback_requires_resubmission") {
            notify(translate("notifications.resume_workspace_feedback"));
            return;
          }
          notify(t("Review the latest recovery state before continuing.", "请核对最新恢复状态后再继续。"));
          return;
        }
        const result = await sdk.invoke("agent.resume", source) as { status: string; session_key?: string; refused?: { reason: string }[] };
        if (!current()) return;
        if (result.session_key && result.session_key !== source.session_key) throw new Error();
        notify(result.status === "effect_confirmed" ? t("Receipt confirmed. The run is still open.", "已确认原操作回执，整轮仍未完成。") :
          result.status === "resumed" ? t("Continuation requested.", "已请求接续。") :
          result.refused?.[0]?.reason === "workspace_feedback_requires_resubmission" ? translate("notifications.resume_workspace_feedback") :
          `${t("Recovery result", "接续结果")} · ${result.refused?.[0]?.reason ?? result.status}`);
        await reload();
      } else if (action.kind === "rescue") {
        const result = await sdk.invoke("agent.rescue", { ...source, workspace: action.workspace, analyze: action.analyze }) as Rescue;
        if (!current() || reads.view() !== displayed) return;
        const e = result?.evidence;
        if (!result?.digest || !e || ![e.facts, e.sources, e.inferences, e.conflicts, e.missing, e.next_steps].every(Array.isArray) ||
            e.sources.length !== e.facts.length) throw new Error();
        rescue.set({ view: displayed, workspace: action.workspace, result });
      } else if (action.kind === "create" && prior) {
        const result = await sdk.invoke("agent.rescue.create", { ...source, workspace: prior.workspace, confirm_digest: prior.result.digest }) as
          { session_key: string; source: typeof source & { digest: string } };
        if (!current() || reads.view() !== displayed) return;
        const bound = result.source;
        if (!result.session_key || bound?.session_key !== source.session_key || bound.incarnation !== source.incarnation ||
          !sameRevision(bound.revision, source.revision) || bound.digest !== prior.result.digest) throw new Error();
        if (!navigate(result.session_key)) {
          notify(t(`Conversation created. Open ${result.session_key} from Sessions.`, `会话已创建，请从会话列表打开 ${result.session_key}。`));
        }
      }
    } catch {
      if (!current()) return;
      notify(t("Unable to verify the result. Check history before retrying.", "无法确认结果，请先检查历史。"));
      await reload();
    } finally { if (pending() === scope) pending.set(null); }
  }
  return { ...reads, act, reset, busy, message, evidence };
}

export function recoveryStatus(view: RecoveryView, generating: boolean, chinese: boolean) {
  if (generating || view.actions.includes("stop")) return chinese ? "生成中" : "Generating";
  if (view.reason || !view.history_complete || !view.authority_complete || !view.protocol_ready) return chinese ? "待核实" : "Needs verification";
  if (view.lag.some(row => row.pending || row.error_code)) return chinese ? "副本滞后" : "Replica behind";
  return chinese ? "已保存" : "Saved";
}

type RecoveryProps = {
  view: RecoveryView; sessionKey: string; onAction: (action: Action, displayed: RecoveryView) => Promise<void>;
  translate: Translator; generating: boolean; busy: boolean; message: string | null; evidence: Evidence | null;
};
export function Recovery(props: RecoveryProps): JSX.Element {
  const expanded = signal(false);
  const workspace = signal(false);
  const analyze = signal(false);
  const usesChinese = () => props.translate.locale() === "zh-Hans";
  const t = (en: string, zh: string) => usesChinese() ? zh : en;
  const allowed = (kind: string) => props.view.actions.includes(kind);
  const act = (action: Action) => { void props.onAction(action, props.view); };
  const binding = (row: Binding & { binding_pending?: boolean }) => {
    if (row.binding_pending) return t("Model binding pending", "模型绑定待确认");
    if (!row.model_provider || !row.model) return t("Model binding unavailable", "无法核实模型绑定");
    return `${t("Confirmed", "已确认")} · ${row.model_provider} / ${row.model}`;
  };
  const settings = (row: Binding) => [row.session_mode && `${t("Mode", "模式")} ${row.session_mode}`,
    row.think_level && `${t("Effort", "推理强度")} ${row.think_level}`].filter(Boolean).join(" · ");
  const renderRun = (value: RecoveryRun | null) => <If when={value}>{run => <View class="gap-1">
        <Text class="text-sm font-semibold">{run().run_id}</Text>
        <Text class="text-sm">{binding(run())}</Text>
        <Text class="text-xs">{[settings(run()), run().exec_tier && `${t("Tier", "权限级别")} ${run().exec_tier}`, run().memory_mode && `${t("Memory", "记忆")} ${run().memory_mode}`].filter(Boolean).join(" · ")}</Text>
      </View>}</If>;
  const reason = () => {
    switch (props.view.reason) {
      case "workspace_feedback_requires_resubmission": return props.translate("notifications.resume_workspace_feedback");
      case "budget_exhausted": return t("Budget exhausted or unavailable", "额度已耗尽或无法核实");
      case "seed_confirmation_required": return t("Confirm the original model and settings before resubmitting this input", "请核对原模型及设置后重新提交该输入");
      case "model_unavailable": return t("Original model unavailable", "原模型不可用");
      case "unverified": return t("Verify the previous operation before continuing", "请先核实原操作的结果");
      default: return props.view.reason;
    }
  };
  return <View class="gap-1">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="text-xs text-muted-foreground">{[recoveryStatus(props.view, props.generating, usesChinese()), reason(), allowed("continue") && !props.generating && t("Continuation available", "可接续")].filter(Boolean).join(" · ")}</Text>
      <If when={allowed("inspect")}><PanelAction tone="quiet" disabled={props.busy} label={expanded() ? t("Hide recovery", "收起恢复依据") : t("Inspect recovery", "查看恢复依据")}
        onPress={() => { expanded.set(!expanded()); if (expanded()) act({ kind: "inspect" }); }} /></If>
      <If when={allowed("stop") && props.generating}><PanelAction label={t("Stop recovery", "停止接续")} disabled={props.busy} onPress={() => act({ kind: "stop" })} /></If>
    </View>
    <If when={props.message}>{message => <PanelStatus message={message()} />}</If>
    <If when={expanded()}><Scroll class="max-h-64" scrollbar><View class="gap-2">
      <Text class="text-xs text-muted-foreground">{`${props.sessionKey} · ${props.view.incarnation} · ${props.view.revision.visibility}/${props.view.revision.session}`}</Text>
      {renderRun(props.view.run)}
      <If when={allowed("continue") && !props.generating}><PanelAction label={t("Continue interrupted run", "继续中断的运行")} disabled={props.busy} onPress={() => act({ kind: "continue" })} /></If>
      <Each of={props.view.tasks}>{task => <View class="gap-1">
        <Text class="text-sm">{[task().task_id, task().status, task().run_status,
        task().dependencies.length ? `${t("Depends on", "依赖")} ${task().dependencies.join(", ")}` : null].filter(Boolean).join(" · ")}</Text>
        <If when={task().run} else={<Text class="text-xs">{t("No verified run binding", "未找到可核实的运行绑定")}</Text>}>{run => renderRun(run())}</If>
      </View>}</Each>
      <Each of={props.view.children}>{child => <View class="gap-1">
        <Text class="text-sm font-semibold">{[child().request_id, child().phase, child().parent_run_id].filter(Boolean).join(" · ")}</Text>
        <Text class="text-sm">{binding(child())}</Text>
        <Text class="text-xs">{[settings(child()), child().timeout_secs != null ? `${child().timeout_secs}s` : null].filter(Boolean).join(" · ")}</Text>
      </View>}</Each>
      <Each of={props.view.lag}>{row => <Text class="text-xs text-muted-foreground">{[row().source, `${t("Covered", "已覆盖")} ${row().covered}`, `${t("Pending", "待覆盖")} ${row().pending}`,
        row().oldest_at_ms != null ? `${t("Oldest pending", "最早未覆盖")} ${new Date(row().oldest_at_ms!).toISOString()}` : null, row().error_code].filter(Boolean).join(" · ")}</Text>}</Each>
      <If when={allowed("rescue")}>
        <PanelCheck label={t("Inspect authorized workspace", "检查获准的工作区")} checked={workspace()} disabled={props.busy || !!props.evidence} change={value => workspace.set(value)} />
        <PanelCheck label={t("Send redacted evidence to the default model for analysis", "向默认模型发送脱敏证据进行分析")} checked={analyze()} disabled={props.busy || !!props.evidence} change={value => analyze.set(value)} />
        <PanelAction label={t("Read rescue evidence", "只读搜救")} disabled={props.busy} onPress={() => act({ kind: "rescue", workspace: workspace(), analyze: analyze() })} />
        <If when={props.evidence}>{e => <View class="gap-1">
          <Each of={e().facts}>{(fact, index) => <Text class="text-sm">{`${e().sources[index()]} · ${JSON.stringify(fact())}`}</Text>}</Each>
          <Each of={[[t("Unverified inferences", "未核实推断"), e().inferences], [t("Conflicts", "冲突"), e().conflicts], [t("Missing", "缺失"), e().missing], [t("Next steps", "建议下一步"), e().next_steps]] as [string, string[]][]}>{group =>
            <If when={group()[1].length > 0}><Text class="text-xs font-semibold">{group()[0]}</Text><Each of={group()[1]}>{line => <Text class="text-sm">{line()}</Text>}</Each></If>}
          </Each>
          <PanelAction label={t("Confirm evidence and create conversation", "确认证据并新建接续会话")} disabled={props.busy} onPress={() => act({ kind: "create" })} />
        </View>}</If>
      </If>
    </View></Scroll></If>
  </View>;
}
