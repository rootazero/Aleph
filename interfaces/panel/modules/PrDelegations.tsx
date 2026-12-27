import { type Translator, type MessageRef, messageSignal } from "../i18n";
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
  type Reason, type Terms,
} from "./prDelegationFields";

type Review = { preview: Preview; expiresAtTick: number; target: { delegation_id: string; control_version: number } | null };
class Refusal extends Error {
  constructor(readonly reason: Reason) { super(reason); }
}

export function PrDelegations(props: {
  sdk: PanelSdk; t: Translator; memory: DelegationMemory; recentChat: () => string | null;
}) {
  const { sdk, memory, t } = props;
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
  const error = messageSignal(t);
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
  function message(failure: unknown): MessageRef {
    if (failure instanceof Refusal) return reasons[failure.reason];
    if (failure instanceof RpcError && failure.code === -32000) return reasons.forbidden;
    if (failure instanceof RpcError && failure.code === -32601) return reasons.unavailable;
    return { key: "pr_delegations.panel.verify_failed", args: undefined };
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
      error.set({ key: "pr_delegations.panel.data_changed", args: undefined });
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
    error.set({ key: "pr_delegations.panel.expired_preview", args: undefined });
  }
  function preview(draft: Draft | null) {
    const row = detail();
    void run(async () => {
      await refresh();
      const target = !draft && row ? { delegation_id: row.delegation_id, control_version: row.control_version } : null;
      if (draft) {
        if (!presets().some(option => samePreset(option, draft))) {
          error.set({ key: "pr_delegations.panel.source_changed", args: undefined });
          return;
        }
      } else if (!target || !detail()?.available_actions.includes("resume") || detail()?.control_version !== target.control_version) {
        error.set(reasons.conflict);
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

  return <ScheduledTaskWorkspace t={t} detailOpen={open() && (!!detail() || editing())} editing={editing()} onBack={back}
    feedback={<View class="gap-1 px-4">
      <If when={busy()}><PanelStatus message={t("pr_delegations.panel.checking")} /></If>
      <If when={error()}><PanelStatus error message={error()} /></If>
      <If when={pending()[0]}>{id => <View class="gap-1">
        <PanelStatus error message={t("pr_delegations.panel.unknown_outcome")}/>
        <Text class="text-sm text-muted-foreground">{id()}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={t("pr_delegations.panel.check_operation")} disabled={busy()} onPress={() => void run(() => recover([id()]))} />
          <PanelAction label={t("pr_delegations.panel.stop_tracking")} disabled={busy() || !rows()} onPress={() => forgetting.set(id())} />
        </View>
        <If when={forgetting() === id()}>
          <PanelStatus error message={t("pr_delegations.panel.stop_warning")}/>
          <View class="flex-row flex-wrap gap-2">
            <PanelAction label={t("pr_delegations.panel.keep_tracking")} onPress={() => forgetting.set(null)} />
            <PanelAction tone="danger" label={t("pr_delegations.panel.confirm_stop")} disabled={busy() || !rows()} onPress={() => settle(id())} />
          </View>
        </If>
      </View>}</If>
    </View>}
    list={<View class="gap-2 p-3">
      <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.title")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={t("pr_delegations.panel.refresh")} disabled={busy() || editing()} onPress={() => void run(recover)} />
        <PanelAction ref={node => { newButton = node; }} tone="primary" label={t("pr_delegations.panel.new")}
          disabled={!rows() || locked() || editing()} onPress={create} />
      </View>
      <If when={rows()?.length === 0}><PanelEmpty text={t("pr_delegations.panel.empty")} /></If>
      <Each of={rows() ?? []} key={row => row.delegation_id}>{row =>
        <NavigationRow label={t("pr_delegations.panel.open", { id: row().delegation_id })} selected={selected() === row().delegation_id}
          buttonRef={node => { refs.set(row().delegation_id, node); }} disabled={busy() || editing()} onPress={() => void run(async () => {
            selected.set(row().delegation_id);
            detail.set(null);
            await readDetail();
            open.set(true);
          })}>
          <View class="min-w-0 flex-1 gap-1">
            <Text class="text-sm font-medium text-foreground">{title(row())}</Text>
            <Text class="text-sm text-muted-foreground">{t(phases[row().phase])} · {t(deliveries[row().delivery])}</Text>
          </View>
        </NavigationRow>
      }</Each>
    </View>}
    detail={<View class="min-h-0 flex-1">
      <If when={review()}>{item => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2 p-4">
        <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.review")}</Text>
        <If when={item().preview.previous_agent}>{old =>
          <Text class="text-foreground">{t("pr_delegations.panel.previous_agent", { id: old().agent_id, revision: String(old().revision) })}</Text>
        }</If>
        <TermsView terms={item().preview.terms} t={t} preview resume={!!item().target}
          session={editor()?.sessions.find(session => session.key === item().preview.terms.draft.session)} />
        <Text class="text-foreground">{t("pr_delegations.panel.preview_expires")} · {utc(item().preview.expires_at)}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={t("pr_delegations.panel.cancel_preview")} onPress={clearReview} disabled={busy()} />
          <PanelAction tone="primary" label={item().target ? t("pr_delegations.panel.confirm_resume") : t("pr_delegations.panel.confirm_creation")}
            onPress={confirm} disabled={locked()} />
        </View>
      </View></Scroll>}</If>
      <If when={review() ? null : editor()}>{form => <PrDelegationEditor t={t} initial={form().draft} sessions={form().sessions} presets={presets()}
        recent={props.recentChat()} preview={preview} locked={locked()} cancel={() => { back(); editor.set(null); error.set(""); }} />}</If>
      <If when={!editing()}><Scroll class="min-h-0 flex-1" scrollbar>
        <If when={detail()} else={<PanelEmpty text={t("pr_delegations.panel.select")} />}>{row =>
          <Details row={row()} t={t} busy={busy()} pending={!!pending().length} control={control} />
        }</If>
      </Scroll></If>
    </View>} />;
}

function title(row: DelegationView) {
  const draft = row.details?.terms.draft;
  return draft ? `${draft.repository} #${draft.pr} · ${draft.step}` : row.delegation_id;
}
function TermsView(props: { terms: Terms; t: Translator; preview?: boolean; resume?: boolean; session?: WakeupSession }) {
  const { t } = props;
  const terms = () => props.terms;
  const draft = () => terms().draft;
  const sessionName = () => {
    const title = props.session?.label || props.session?.topic;
    const key = draft().session;
    return title && title !== key ? `${title} · ${key}` : key;
  };
  return <View class="gap-1">
    <Text class="text-foreground">{props.resume
      ? t("pr_delegations.panel.new_agent", { id: terms().agent.agent_id, revision: String(terms().agent.revision) })
      : t("pr_delegations.panel.agent", { id: terms().agent.agent_id, revision: String(terms().agent.revision) })}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.session")} · {sessionName()}</Text>
    <Text class="text-foreground">{draft().repository} #{draft().pr} · {t("pr_delegations.panel.first_failure", { step: draft().step })}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.owner_scope")} · {terms().owner} · {terms().scope}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.source_account_destination")} · {presetLabel(draft())}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.source_instance")} · {terms().source_instance}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.recipient")} · {terms().recipient}</Text>
    <If when={props.preview}>
      <Text class="text-foreground">{t("pr_delegations.panel.reads_remaining")} · {terms().reads_remaining} / {draft().read_limit} · {t("pr_delegations.panel.notifications_left")} {terms().notifications_remaining}</Text>
    </If>
    <Text class="text-foreground">{t("pr_delegations.panel.interval", { seconds: String(terms().interval_ms / 1000) })}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.deadline")} · {utc(draft().deadline)}</Text>
    <Text class="text-foreground">{t("pr_delegations.panel.last_planned_read")} · {utc(terms().last_planned_read)}</Text>
    <Text class="text-sm text-muted-foreground">{t("pr_delegations.panel.conditions")}</Text>
  </View>;
}

function Details(props: { row: DelegationView; t: Translator; busy: boolean; pending: boolean; control: (row: DelegationView, action: Control) => void }) {
  const { t } = props;
  const row = () => props.row;
  const disabled = (action: Control) => props.busy || (action === "resume" && props.pending) || !row().available_actions.includes(action);
  const reason = (value: Reason | null) => value ? t(reasons[value]) : "";
  const failedStep = () => {
    const check = row().details?.observation?.check;
    return check?.status === "failed" ? check.failed_step : null;
  };
  const checks = {
    pending: { key: "pr_delegations.panel.checks.pending", args: undefined },
    running: { key: "pr_delegations.panel.checks.running", args: undefined },
    passed: { key: "pr_delegations.panel.checks.passed", args: undefined },
    failed: { key: "pr_delegations.panel.checks.failed", args: undefined },
  } as const;
  return <View class="gap-2 p-4">
    <Text class="text-sm font-semibold text-foreground">{title(row())}</Text>
    <Text class="text-foreground">{t(phases[row().phase])} · {t(deliveries[row().delivery])}</Text>
    <If when={row().reason}><Text class="text-foreground">{t("pr_delegations.panel.reason")} · {reason(row().reason)}</Text></If>
    <If when={row().details} else={<PanelStatus message={t("pr_delegations.panel.details_unavailable")} />}>{data => <View class="gap-1">
      <Text class="text-foreground">{t("pr_delegations.panel.reads_remaining")} · {data().terms.reads_remaining} / {data().terms.draft.read_limit} · {t("pr_delegations.panel.notifications_left")} {data().terms.notifications_remaining}</Text>
      <Text class="text-foreground">{t("pr_delegations.panel.next_read")} · {utc(data().next_read)}</Text>
    </View>}</If>
    <Text class="text-sm text-muted-foreground">{row().delegation_id} · {t("pr_delegations.panel.as_of")} {utc(row().as_of)}</Text>
    <View class="flex-row flex-wrap gap-2">
      <PanelAction label={t("pr_delegations.panel.pause")} disabled={disabled("pause")} onPress={() => props.control(row(), "pause")} />
      <PanelAction label={t("pr_delegations.panel.preview_resume")} disabled={disabled("resume")} onPress={() => props.control(row(), "resume")} />
      <PanelAction tone="danger" label={t("pr_delegations.panel.revoke")} disabled={disabled("revoke")} onPress={() => props.control(row(), "revoke")} />
    </View>
    <If when={row().details}>{data => <View class="gap-2">
      <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.last_observation")}</Text>
      <If when={data().observation} else={<Text class="text-muted-foreground">{t("pr_delegations.panel.no_observation")}</Text>}>{obs => <View class="gap-1">
        <Text class="text-foreground">{utc(obs().observed_at)} · {t(checks[obs().check.status])}</Text>
        <Text class="text-foreground">{t("pr_delegations.panel.run", { head: obs().head, run: obs().run })}</Text>
        <If when={failedStep()}>{step =>
          <Text class="text-foreground">{t("pr_delegations.panel.failed_step")} · {step()}</Text>
        }</If>
      </View>}</If>
      <If when={data().gap}>{gap => <Text class="text-foreground">{t("pr_delegations.panel.gap")} · {utc(gap().start)} → {gap().end === null ? t("pr_delegations.panel.ongoing") : utc(gap().end)} · {reason(gap().reason)}</Text>}</If>
      <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.authorization")}</Text>
      <Text class="text-foreground">{t("pr_delegations.panel.confirmed")} · {utc(data().confirmed_at)}</Text>
      <TermsView t={t} terms={data().terms} />
      <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.attempts")} · {data().attempts.length}</Text>
      <Each of={data().attempts} key={attempt => attempt.attempt_id}>{attempt => <View class="gap-1">
        <Text class="text-foreground">{attempt().kind === "read" ? t("pr_delegations.panel.read") : t("pr_delegations.panel.send")} · {attempt().attempt_id} · {utc(attempt().admitted_at)}</Text>
        <Text class="text-sm text-muted-foreground">{attempt().settled_at === null ? t("pr_delegations.panel.unsettled") : `${t("pr_delegations.panel.settled")} · ${utc(attempt().settled_at)}`} {reason(attempt().reason)}</Text>
      </View>}</Each>
    </View>}</If>
  </View>;
}
