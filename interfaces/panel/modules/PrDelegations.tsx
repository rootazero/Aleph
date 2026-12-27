import { cleanup, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { NavigationRow, PanelAction, PanelEmpty, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { watchScheduledChanges } from "./watchScheduledChanges";
import { newIdempotencyKey } from "./chatIdempotency";
import { type WakeupSession } from "./sessionWakeupFields";
import { PrDelegationEditor } from "./PrDelegationEditor";
import {
  deliveries, parseDelegationReply, phases, presetLabel, reasons, samePreset, utc,
  type Control, type DelegationMemory, type DelegationView, type Draft, type Preset, type Preview,
  type Reason, type Terms, type Translate,
} from "./prDelegationFields";

function label(t: Translate, pair: readonly [string, string]) {
  return t(pair[0], pair[1]);
}

type Review = { preview: Preview; expiresAtTick: number; target: { delegation_id: string; control_version: number } | null };
class Refusal extends Error {
  constructor(readonly reason: Reason) { super(reason); }
}

export function PrDelegations(props: {
  sdk: PanelSdk; chinese: () => boolean; memory: DelegationMemory; recentChat: () => string | null;
}) {
  const { sdk, memory } = props;
  const t: Translate = (en, zh) => props.chinese() ? zh : en;
  const rows = signal<DelegationView[] | null>(null);
  const presets = signal<Preset[]>([]);
  const selected = signal<string | null>(null);
  const detail = signal<DelegationView | null>(null);
  const open = signal(false);
  const editor = signal<{ sessions: WakeupSession[]; draft: Draft | null } | null>(null);
  const review = signal<Review | null>(null);
  const busy = signal(false);
  const pending = signal(memory.pendingIds);
  const forgetting = signal<string | null>(null);
  const error = signal("");
  const editing = () => !!editor() || !!review();
  const locked = () => busy() || !!pending().length;
  const active = () => mounted && sdk.active() && sdk.connection().state === "connected";
  const refs = new Map<string, ViewRef>();
  let newButton: ViewRef | undefined;
  let mounted = true;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  function clearReview() {
    clearTimeout(expiry);
    review.set(null);
  }
  cleanup(() => { mounted = false; clearTimeout(expiry); });

  async function request(action: string, fields: Record<string, unknown> = {}) {
    if (!active()) throw new Error("Disposed");
    const result = await sdk.invoke("pr.delegation.manage", { version: 1, action, ...fields });
    if (!active()) throw new Error("Disposed");
    const reply = parseDelegationReply(result);
    if (reply.result === "error") throw new Refusal(reply.reason);
    return reply;
  }
  async function inventory() {
    const result = await request("list", { include_presets: true });
    if (result.result !== "list") throw new Error("Expected inventory");
    const visible = new Set(result.views.map(row => row.delegation_id));
    for (const id of refs.keys()) if (!visible.has(id)) refs.delete(id);
    rows.set(result.views);
    presets.set(result.presets ?? []);
    memory.asOf = result.as_of;
    if (!visible.has(selected() ?? "")) {
      selected.set(null);
      detail.set(null);
    }
  }
  async function readDetail() {
    const id = selected();
    if (!id) return;
    const reply = await request("get", { delegation_id: id });
    if (reply.result !== "detail" || reply.view.delegation_id !== id) throw new Error("Expected selected delegation");
    detail.set(reply.view);
    memory.asOf = reply.view.as_of;
  }
  async function refresh() {
    await inventory();
    await readDetail();
  }
  function hideData() {
    rows.set(null);
    detail.set(null);
    presets.set([]);
    editor.set(null);
    clearReview();
  }
  function message(failure: unknown) {
    if (failure instanceof Refusal) return label(t, reasons[failure.reason]);
    if (failure instanceof RpcError && failure.code === -32000) return label(t, reasons.forbidden);
    if (failure instanceof RpcError && failure.code === -32601) return label(t, reasons.unavailable);
    return t("Could not verify PR delegations. Refresh to check again.", "无法核实 PR 委托，请刷新重查。");
  }
  // Serialize reads and mutations. A burst during either schedules just one more snapshot.
  const flush = watchScheduledChanges(sdk, "pr.delegation.changed", busy, () => void run(async () => {
    const hadDetails = !!detail()?.details;
    await refresh();
    const current = review();
    if (!current || !active()) return;
    if (memory.asOf === null || memory.asOf >= current.preview.expires_at || performance.now() >= current.expiresAtTick) return expire();
    // Events carry no record ID. Compare the refreshed target, not unrelated activity.
    const row = detail();
    const target = current.target;
    const unchanged = target
      ? row?.delegation_id === target.delegation_id && row.control_version === target.control_version &&
        row.available_actions.includes("resume") && (!hadDetails || !!row.details)
      : presets().some(option => samePreset(option, current.preview.terms.draft));
    if (!unchanged) {
      clearReview();
      error.set(t("Data changed. Preview again.", "数据已变化，请重新预览。"));
    }
  }));
  async function run(work: () => Promise<void>) {
    if (busy() || !active()) return;
    busy.set(true);
    error.set("");
    try {
      await work();
    } catch (failure) {
      if (!active()) return;
      hideData();
      error.set(message(failure));
      if (failure instanceof Refusal && failure.reason !== "forbidden") {
        try { await refresh(); } catch { if (active()) hideData(); }
      }
    } finally {
      if (active()) { busy.set(false); flush(); }
    }
  }
  function back() {
    open.set(false);
    const button = editor() ? newButton : refs.get(selected() ?? "");
    requestAnimationFrame(() => { if (active()) button?.focus(); });
  }
  function create() {
    void run(async () => {
      await refresh();
      if (!active()) return;
      const reply = await sdk.invoke("sessions.list", { owned_only: true }) as { sessions?: WakeupSession[] };
      if (!active()) return;
      if (!Array.isArray(reply?.sessions)) throw new Error("Missing sessions");
      editor.set({ sessions: reply.sessions.filter(s => typeof s?.key === "string" && s.key), draft: null });
      open.set(true);
    });
  }
  function expire() {
    clearReview();
    error.set(t("Preview expired. Preview again.", "预览已过期，请重新预览。"));
  }
  function preview(draft: Draft | null) {
    const row = detail();
    void run(async () => {
      await refresh();
      const target = !draft && row ? { delegation_id: row.delegation_id, control_version: row.control_version } : null;
      if (draft) {
        if (!presets().some(option => samePreset(option, draft))) {
          error.set(t("Choose a current preset. The source changed.", "来源已变化，请选择当前可用预置。"));
          return;
        }
      } else if (!target || !detail()?.available_actions.includes("resume") || detail()?.control_version !== target.control_version) {
        error.set(label(t, reasons.conflict));
        return;
      }
      // Core owns wall time. Measure only elapsed time locally, including the preview round trip.
      const asOf = memory.asOf;
      if (asOf === null) throw new Error("Missing server timestamp");
      const started = performance.now();
      const operation_id = newIdempotencyKey();
      const reply = draft ? await request("preview_create", { operation_id, draft })
        : await request("preview_resume", { operation_id, ...target });
      const expected = draft ?? row?.details?.terms.draft;
      if (reply.result !== "preview" || reply.operation_id !== operation_id || !!reply.previous_agent !== !!target ||
        (expected && Object.entries(expected).some(([key, value]) => reply.terms.draft[key as keyof Draft] !== value))) {
        throw new Error("Invalid preview");
      }
      if (draft && editor()) editor.set({ ...editor()!, draft });
      const expiresAtTick = started + Math.min(300000, reply.expires_at - asOf);
      const remaining = expiresAtTick - performance.now();
      if (remaining <= 0) return expire();
      review.set({ preview: reply, target, expiresAtTick });
      expiry = setTimeout(expire, remaining);
    });
  }
  function settle(id: string) {
    memory.pendingIds = memory.pendingIds.filter(other => other !== id);
    pending.set(memory.pendingIds);
    forgetting.set(null);
  }
  function showResult(id: string, view: DelegationView) {
    settle(id);
    // A late receipt only identifies the record. Refresh before exposing its actions.
    selected.set(view.delegation_id);
    open.set(true);
  }
  async function recover(ids = memory.pendingIds) {
    for (const id of ids) {
      if (!active()) return;
      try {
        const reply = await request("lookup", { operation_id: id });
        if (reply.result === "detail") showResult(id, reply.view);
      } catch {
        // A missing operation and a forbidden lookup are indistinguishable in v1.
      }
    }
    if (!active()) return;
    pending.set(memory.pendingIds);
    await refresh();
  }
  function mutate(action: "confirm_create" | "confirm_resume" | "pause" | "revoke", fields: Record<string, unknown>, operation_id: string) {
    if (busy() || (pending().length && action !== "pause" && action !== "revoke")) return;
    void run(async () => {
      clearReview();
      editor.set(null);
      memory.pendingIds = [...memory.pendingIds, operation_id];
      let reply;
      try {
        reply = await request(action, { operation_id, ...fields });
        if (reply.result !== "detail" || (fields.delegation_id && fields.delegation_id !== reply.view.delegation_id)) throw new Error("Unexpected receipt");
      } catch (failure) {
        if (!active()) return;
        if (failure instanceof Refusal || (failure instanceof RpcError && [-32000, -32601].includes(failure.code))) {
          settle(operation_id);
          throw failure;
        }
        return recover([operation_id]);
      }
      showResult(operation_id, reply.view);
      await refresh();
    });
  }
  function confirm() {
    const current = review();
    if (!current || current.expiresAtTick <= performance.now()) return expire();
    mutate(current.target ? "confirm_resume" : "confirm_create", { ...current.target, handle: current.preview.handle }, current.preview.operation_id);
  }
  function control(row: DelegationView, action: Control) {
    if (busy() || (pending().length && action === "resume") || row !== detail() || !row.available_actions.includes(action)) return;
    if (action === "resume") preview(null);
    else mutate(action, { delegation_id: row.delegation_id, control_version: row.control_version }, newIdempotencyKey());
  }
  void run(recover);

  return <ScheduledTaskWorkspace chinese={props.chinese()} detailOpen={open() && (!!detail() || editing())} editing={editing()} onBack={back}
    feedback={<View class="gap-1 px-4">
      <If when={busy()}><PanelStatus message={t("Checking delegations…", "正在核对委托…")} /></If>
      <If when={error()}><PanelStatus error message={error()} /></If>
      <If when={pending()[0]}>{id => <View class="gap-1">
        <PanelStatus error message={t("Operation outcome unknown. Check the original request.", "操作结果未知，请核对原请求。")}/>
        <Text class="text-sm text-muted-foreground">{id()}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={t("Check operation", "核对原操作")} disabled={busy()} onPress={() => void run(() => recover([id()]))} />
          <PanelAction label={t("Stop tracking operation", "停止跟踪操作")} disabled={busy() || !rows()} onPress={() => forgetting.set(id())} />
        </View>
        <If when={forgetting() === id()}>
          <PanelStatus error message={t("This request may still execute. Stopping tracking does not cancel it. A new request may duplicate it.",
            "原操作仍可能执行。停止跟踪不会取消原操作，再次提交可能重复。")}/>
          <View class="flex-row flex-wrap gap-2">
            <PanelAction label={t("Keep tracking", "继续跟踪")} onPress={() => forgetting.set(null)} />
            <PanelAction tone="danger" label={t("I checked the list. Stop tracking", "已核对列表，停止跟踪")} disabled={busy() || !rows()} onPress={() => settle(id())} />
          </View>
        </If>
      </View>}</If>
    </View>}
    list={<View class="gap-2 p-3">
      <Text class="text-sm font-semibold text-foreground">{t("PR delegations", "PR 委托")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={t("Refresh delegations", "刷新委托")} disabled={busy() || editing()} onPress={() => void run(recover)} />
        <PanelAction ref={node => { newButton = node; }} tone="primary" label={t("New PR delegation", "新建 PR 委托")}
          disabled={!rows() || locked() || editing()} onPress={create} />
      </View>
      <If when={rows()?.length === 0}><PanelEmpty text={t("No PR delegations.", "暂无 PR 委托。")} /></If>
      <Each of={rows() ?? []} key={row => row.delegation_id}>{row =>
        <NavigationRow label={`${t("Open PR delegation", "打开 PR 委托")} ${row().delegation_id}`} selected={selected() === row().delegation_id}
          buttonRef={node => { refs.set(row().delegation_id, node); }} disabled={busy() || editing()} onPress={() => void run(async () => {
            selected.set(row().delegation_id);
            detail.set(null);
            await readDetail();
            open.set(true);
          })}>
          <View class="min-w-0 flex-1 gap-1">
            <Text class="text-sm font-medium text-foreground">{title(row())}</Text>
            <Text class="text-sm text-muted-foreground">{label(t, phases[row().phase])} · {label(t, deliveries[row().delivery])}</Text>
          </View>
        </NavigationRow>
      }</Each>
    </View>}
    detail={<View class="min-h-0 flex-1">
      <If when={review()}>{item => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2 p-4">
        <Text class="text-sm font-semibold text-foreground">{t("Review delegation", "核对委托")}</Text>
        <If when={item().preview.previous_agent}>{old =>
          <Text class="text-foreground">{t("Previous agent", "原智能体")} · {old().agent_id} · v{old().revision}</Text>
        }</If>
        <TermsView terms={item().preview.terms} t={t} preview resume={!!item().target}
          session={editor()?.sessions.find(session => session.key === item().preview.terms.draft.session)} />
        <Text class="text-foreground">{t("Preview expires", "预览到期")} · {utc(item().preview.expires_at)}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={t("Cancel preview", "取消预览")} onPress={clearReview} disabled={busy()} />
          <PanelAction tone="primary" label={item().target ? t("Confirm resume", "确认恢复") : t("Confirm creation", "确认创建")}
            onPress={confirm} disabled={locked()} />
        </View>
      </View></Scroll>}</If>
      <If when={review() ? null : editor()}>{form => <PrDelegationEditor t={t} initial={form().draft} sessions={form().sessions} presets={presets()}
        recent={props.recentChat()} preview={preview} locked={locked()} cancel={() => { back(); editor.set(null); error.set(""); }} />}</If>
      <If when={!editing()}><Scroll class="min-h-0 flex-1" scrollbar>
        <If when={detail()} else={<PanelEmpty text={t("Select a PR delegation.", "请选择 PR 委托。")} />}>{row =>
          <Details row={row()} t={t} busy={busy()} pending={!!pending().length} control={control} />
        }</If>
      </Scroll></If>
    </View>} />;
}

function title(row: DelegationView) {
  const draft = row.details?.terms.draft;
  return draft ? `${draft.repository} #${draft.pr} · ${draft.step}` : row.delegation_id;
}
function TermsView(props: { terms: Terms; t: Translate; preview?: boolean; resume?: boolean; session?: WakeupSession }) {
  const { t } = props;
  const terms = () => props.terms;
  const draft = () => terms().draft;
  const sessionName = () => {
    const title = props.session?.label || props.session?.topic;
    const key = draft().session;
    return title && title !== key ? `${title} · ${key}` : key;
  };
  return <View class="gap-1">
    <Text class="text-foreground">{props.resume ? t("New agent", "新智能体") : t("Agent", "智能体")} · {terms().agent.agent_id} · v{terms().agent.revision}</Text>
    <Text class="text-foreground">{t("Session", "会话")} · {sessionName()}</Text>
    <Text class="text-foreground">{draft().repository} #{draft().pr} · {t("First observed failure of", "首次观察到失败步骤")} {draft().step}</Text>
    <Text class="text-foreground">{t("Owner · Scope", "所有者 · 授权范围")} · {terms().owner} · {terms().scope}</Text>
    <Text class="text-foreground">{t("Source · Account · Destination", "来源 · 账户 · 通知位置")} · {presetLabel(draft())}</Text>
    <Text class="text-foreground">{t("Source instance", "来源实例")} · {terms().source_instance}</Text>
    <Text class="text-foreground">{t("Recipient", "接收人")} · {terms().recipient}</Text>
    <If when={props.preview}>
      <Text class="text-foreground">{t("Reads remaining", "剩余读取")} · {terms().reads_remaining} / {draft().read_limit} · {t("Notifications left", "剩余通知")} {terms().notifications_remaining}</Text>
    </If>
    <Text class="text-foreground">{t("Interval", "预计间隔")} · {terms().interval_ms / 1000} {t("s", "秒")}</Text>
    <Text class="text-foreground">{t("Deadline", "截止时间")} · {utc(draft().deadline)}</Text>
    <Text class="text-foreground">{t("Last planned read", "最晚计划读取")} · {utc(terms().last_planned_read)}</Text>
    <Text class="text-sm text-muted-foreground">{t("Only the latest PR head is checked. Failures between reads may be missed. The first read and errors count. Pausing does not extend the deadline. One send attempt, even if delivery is unknown.",
      "仅读取 PR 最新 head，间隔内的失败可能漏报。首次读取和出错均计入预算，暂停不延长期限。最多尝试发送一次，结果未知也不补发。")}</Text>
  </View>;
}

function Details(props: { row: DelegationView; t: Translate; busy: boolean; pending: boolean; control: (row: DelegationView, action: Control) => void }) {
  const { t } = props;
  const row = () => props.row;
  const disabled = (action: Control) => props.busy || (action === "resume" && props.pending) || !row().available_actions.includes(action);
  const reason = (value: Reason | null) => value ? label(t, reasons[value]) : "";
  const failedStep = () => {
    const check = row().details?.observation?.check;
    return check?.status === "failed" ? check.failed_step : null;
  };
  const checks = { pending: ["Pending", "待开始"], running: ["Running", "运行中"], passed: ["Passed", "通过"], failed: ["Failed", "失败"] } as const;
  return <View class="gap-2 p-4">
    <Text class="text-sm font-semibold text-foreground">{title(row())}</Text>
    <Text class="text-foreground">{label(t, phases[row().phase])} · {label(t, deliveries[row().delivery])}</Text>
    <If when={row().reason}><Text class="text-foreground">{t("Reason", "原因")} · {reason(row().reason)}</Text></If>
    <If when={row().details} else={<PanelStatus message={t("Details unavailable", "详情不可用")} />}>{data => <View class="gap-1">
      <Text class="text-foreground">{t("Reads remaining", "剩余读取")} · {data().terms.reads_remaining} / {data().terms.draft.read_limit} · {t("Notifications left", "剩余通知")} {data().terms.notifications_remaining}</Text>
      <Text class="text-foreground">{t("Next read", "下次读取")} · {utc(data().next_read)}</Text>
    </View>}</If>
    <Text class="text-sm text-muted-foreground">{row().delegation_id} · {t("As of", "数据时间")} {utc(row().as_of)}</Text>
    <View class="flex-row flex-wrap gap-2">
      <PanelAction label={t("Pause delegation", "暂停委托")} disabled={disabled("pause")} onPress={() => props.control(row(), "pause")} />
      <PanelAction label={t("Preview resume", "预览恢复")} disabled={disabled("resume")} onPress={() => props.control(row(), "resume")} />
      <PanelAction tone="danger" label={t("Revoke delegation", "撤销委托")} disabled={disabled("revoke")} onPress={() => props.control(row(), "revoke")} />
    </View>
    <If when={row().details}>{data => <View class="gap-2">
      <Text class="text-sm font-semibold text-foreground">{t("Last observation", "最后一次观测")}</Text>
      <If when={data().observation} else={<Text class="text-muted-foreground">{t("No observation yet", "暂无观测")}</Text>}>{obs => <View class="gap-1">
        <Text class="text-foreground">{utc(obs().observed_at)} · {label(t, checks[obs().check.status])}</Text>
        <Text class="text-foreground">head · {obs().head} · {t("Run", "运行")} · {obs().run}</Text>
        <If when={failedStep()}>{step =>
          <Text class="text-foreground">{t("Failed step", "失败步骤")} · {step()}</Text>
        }</If>
      </View>}</If>
      <If when={data().gap}>{gap => <Text class="text-foreground">{t("Gap", "观测缺口")} · {utc(gap().start)} → {gap().end === null ? t("ongoing", "持续中") : utc(gap().end)} · {reason(gap().reason)}</Text>}</If>
      <Text class="text-sm font-semibold text-foreground">{t("Authorization", "授权")}</Text>
      <Text class="text-foreground">{t("Confirmed", "确认时间")} · {utc(data().confirmed_at)}</Text>
      <TermsView t={t} terms={data().terms} />
      <Text class="text-sm font-semibold text-foreground">{t("Attempts", "尝试与结算")} · {data().attempts.length}</Text>
      <Each of={data().attempts} key={attempt => attempt.attempt_id}>{attempt => <View class="gap-1">
        <Text class="text-foreground">{attempt().kind === "read" ? t("Read", "读取") : t("Send", "发送")} · {attempt().attempt_id} · {utc(attempt().admitted_at)}</Text>
        <Text class="text-sm text-muted-foreground">{attempt().settled_at === null ? t("Unsettled", "待结算") : `${t("Settled", "已结算")} · ${utc(attempt().settled_at)}`} {reason(attempt().reason)}</Text>
      </View>}</Each>
    </View>}</If>
  </View>;
}
