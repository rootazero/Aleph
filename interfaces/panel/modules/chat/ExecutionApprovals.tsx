import { type Translator } from "../../i18n";
import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { newIdempotencyKey } from "../chatIdempotency";
import { PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";

const DECISIONS = {
  "allow-once": (t: Translator) => t("approval.panel.allow_once"),
  "allow-session": (t: Translator) => t("approval.panel.allow_for_this_conversation"),
  "allow-always": (t: Translator) => t("approval.panel.always_allow"),
  deny: (t: Translator) => t("approval.panel.deny"),
};

type Decision = keyof typeof DECISIONS;
type Approval = {
  id: string;
  session_key: string;
  command: string;
  reason?: string | null;
  agent_id?: string | null;
  expires_at_ms?: number | null;
  allowed_decisions?: string[];
};
type Entry = Approval & { deadline_ms: number | null };

const NATIVE_STATES = {
  needs_operator: (t: Translator) => t("approval.panel.waiting_for_the_bound_desktop_operator"),
  awaiting_consent: (t: Translator) => t("approval.panel.waiting_for_the_bound_operator_to_respond_on_the_trusted"),
  verifying: (t: Translator) => t("approval.panel.verifying_the_native_operation"),
  verified: (t: Translator) => t("approval.panel.native_operation_verified"),
  denied: (t: Translator) => t("approval.panel.native_authorization_declined_or_canceled"),
  unavailable: (t: Translator) => t("approval.panel.native_authorization_is_unavailable_on_this_host"),
  unknown: (t: Translator) => t("approval.panel.the_outcome_could_not_be_verified"),
};
const NATIVE_OPERATIONS = { install: (t: Translator) => t("approval.panel.install_package"), github_login: (t: Translator) => t("approval.panel.sign_in_to_github"), unlock: (t: Translator) => t("approval.panel.unlock_credential_use") };
const NATIVE_ORIGINS = { paired_panel: (t: Translator) => t("approval.panel.paired_panel"), channel: (t: Translator) => t("approval.panel.channel"), local_desktop: (t: Translator) => t("approval.panel.local_desktop") };
type NativeStatus = keyof typeof NATIVE_STATES;
type NativeAction = "retry" | "cancel";
type NativeApproval = {
  id: string;
  session_key: string;
  host: string;
  operation: keyof typeof NATIVE_OPERATIONS;
  source: string;
  scope: string;
  origin: keyof typeof NATIVE_ORIGINS;
  status: NativeStatus;
  requester?: string;
  target?: string;
  impact?: string;
};

function hasLabel<T extends object>(labels: T, value: unknown): value is keyof T {
  return typeof value === "string" && Object.hasOwn(labels, value);
}

export function readNativeApprovals(records: unknown, session: string | null | undefined): NativeApproval[] {
  if (session === null || !Array.isArray(records)) return [];
  return records.flatMap((card: unknown) => {
    if (card === null || typeof card !== "object") return [];
    const { id, session_key, host, operation, source, scope, origin, status, requester, target, impact } = card as Record<string, unknown>;
    if (typeof id !== "string" || id.length === 0
      || typeof session_key !== "string" || (session !== undefined && session_key !== session)
      || typeof host !== "string" || typeof source !== "string" || typeof scope !== "string"
      || !hasLabel(NATIVE_STATES, status) || !hasLabel(NATIVE_OPERATIONS, operation)
      || !hasLabel(NATIVE_ORIGINS, origin)) return [];

    // Retain only public display fields. Older Gateways omit the request details.
    return [{
      id, session_key, host, operation, source, scope, origin, status,
      ...(typeof requester === "string" && requester.trim() ? { requester } : {}),
      ...(typeof target === "string" && target.trim() ? { target } : {}),
      ...(typeof impact === "string" && impact.trim() ? { impact } : {}),
    }];
  });
}

export function nativeApprovalActions(status: NativeStatus): NativeAction[] {
  if (status === "needs_operator") return ["retry", "cancel"];
  return status === "awaiting_consent" ? ["cancel"] : [];
}

export function createExecutionApprovals(sdk: PanelSdk, sessionKey?: () => string | null) {
  const entries = signal<Entry[]>([]);
  const nativeEntries = signal<NativeApproval[]>([]);
  const retryKeys = new Map<string, { payload: string; key: string }>();
  const now = signal(Date.now());
  let nativeAvailable = false;
  let fetching = false;
  let pollTicks = 0;
  const clock = setInterval(() => {
    now.set(Date.now());
    if (++pollTicks % 3 === 0 && nativeAvailable && !fetching && writing() === null) void refresh();
  }, 1000);
  const loaded = signal(false);
  const failed = signal(false);
  const writing = signal<string | null>(null);
  const confirming = signal<string | null>(null);
  const denial = signal<{ id: string; reason: string } | null>(null);
  let request = 0;
  let generation = 0;
  let disposed = false;

  const current = (session: string | null | undefined) => !disposed && sdk.active() && sessionKey?.() === session;
  async function refresh() {
    const session = sessionKey?.();
    const ticket = ++request;
    if (session === null || !current(session)) return;
    fetching = true;
    try {
      const result = await sdk.invoke("exec.approvals.pending") as {
        pending?: { record: Approval; remaining_ms: number }[];
        native?: unknown;
        native_available?: boolean;
      } | null;
      if (!current(session) || ticket !== request) return;
      if (!Array.isArray(result?.pending)) throw new Error("Missing pending approvals");
      entries.set(result.pending.flatMap(({ record, remaining_ms }) => {
        if (!record?.id || typeof record.session_key !== "string"
          || (session !== undefined && record.session_key !== session)) return [];
        const deadline_ms = record.expires_at_ms === 0
          ? null : record.expires_at_ms ?? Date.now() + Math.max(0, remaining_ms);
        return [{ ...record, deadline_ms }];
      }));
      nativeAvailable = result.native_available === true;
      nativeEntries.set(readNativeApprovals(result.native, session));
      loaded.set(true);
      failed.set(false);
    } catch {
      if (current(session) && ticket === request) {
        entries.set([]);
        nativeEntries.set([]);
        failed.set(true);
      }
    } finally {
      if (ticket === request) fetching = false;
    }
  }

  function options(approval: Approval): Decision[] {
    const allowed = approval.allowed_decisions ?? ["allow-once", "allow-session", "deny"];
    return (Object.keys(DECISIONS) as Decision[]).filter((decision) => allowed.includes(decision));
  }

  const remainingSeconds = (approval: Entry) => approval.deadline_ms === null
    ? null : Math.max(0, Math.ceil((approval.deadline_ms - now()) / 1000));
  const expired = (approval: Entry, at = now()) => approval.deadline_ms !== null && approval.deadline_ms <= at;

  async function resolve(approval: Entry, decision: Decision, reason?: string) {
    const session = sessionKey?.();
    const selection = generation;
    const stillSelected = () => selection === generation && current(session);
    if (session === null || writing() || expired(approval, Date.now())
      || !stillSelected() || !entries().includes(approval) || !options(approval).includes(decision)) return;
    writing.set(approval.id);
    confirming.set(null);
    denial.set(null);
    const normalizedReason = reason?.trim();
    const payload = JSON.stringify({ id: approval.id, decision, reason: normalizedReason ?? null });
    if (retryKeys.get(approval.id)?.payload !== payload) {
      retryKeys.set(approval.id, { payload, key: newIdempotencyKey() });
    }
    try {
      const result = await sdk.invoke("exec.approval.resolve", {
        id: approval.id,
        decision,
        ...(normalizedReason ? { reason: normalizedReason } : {}),
        idempotency_key: retryKeys.get(approval.id)!.key,
      }) as { ok?: boolean } | null;
      if (!stillSelected()) return;
      if (result?.ok !== true) throw new Error("Resolution rejected");
      entries.set(entries().filter(({ id }) => id !== approval.id));
      retryKeys.delete(approval.id);
      await refresh();
    } catch {
      if (stillSelected()) {
        await refresh();
        if (stillSelected()) failed.set(true);
      }
    } finally {
      if (stillSelected()) writing.set(null);
    }
  }

  async function controlNative(approval: NativeApproval, action: NativeAction) {
    const session = sessionKey?.();
    const selection = generation;
    const stillSelected = () => selection === generation && current(session);
    if (writing() || !stillSelected() || !nativeEntries().includes(approval)
      || !nativeApprovalActions(approval.status).includes(action)) return;
    writing.set(approval.id);
    try {
      const result = await sdk.invoke("exec.native.control", {
        id: approval.id, action, idempotency_key: newIdempotencyKey(),
      }) as { ok?: boolean } | null;
      if (result?.ok !== true) throw new Error("Native control rejected");
      if (stillSelected()) await refresh();
    } catch {
      if (stillSelected()) {
        await refresh();
        if (stillSelected()) failed.set(true);
      }
    } finally {
      if (stillSelected()) writing.set(null);
    }
  }

  effect(() => {
    sessionKey?.();
    untracked(() => {
      ++generation;
      entries.set([]);
      nativeEntries.set([]);
      nativeAvailable = false;
      fetching = false;
      loaded.set(false);
      failed.set(false);
      writing.set(null);
      confirming.set(null);
      denial.set(null);
      void refresh();
    });
  });
  const stopApprovals = sdk.on("approval.", ({ data }) => {
    const session = (data as { session_key?: string } | null)?.session_key;
    if (!session || !sessionKey || session === sessionKey()) void refresh();
  });
  const stopConnection = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void refresh();
  });
  cleanup(() => {
    disposed = true;
    clearInterval(clock);
    retryKeys.clear();
    stopApprovals();
    stopConnection();
  });
  const pendingCount = () => entries().length + nativeEntries().filter((entry) => nativeApprovalActions(entry.status).length > 0).length;
  return { entries, nativeEntries, pendingCount, loaded, failed, writing, confirming, denial, refresh, options,
    resolve, controlNative, remainingSeconds, expired, showEmpty: !sessionKey };
}

export function ExecutionApprovalList(props: { t: Translator; state: ReturnType<typeof createExecutionApprovals>; showEmpty?: boolean }) {
  const { entries, nativeEntries, loaded, failed, writing, confirming, denial, refresh, options, resolve,
    controlNative, remainingSeconds, expired, showEmpty } = props.state;
  cleanup(() => { confirming.set(null); denial.set(null); });
  return (
    <View class="gap-1">
      <If when={(props.showEmpty ?? showEmpty) && !failed() && entries().length === 0 && nativeEntries().length === 0}>
        <PanelStatus message={loaded() ? props.t("approval.panel.no_execution_approvals_waiting") : props.t("approval.panel.loading_execution_approvals")} />
      </If>
      <If when={failed()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus error message={props.t("approval.panel.could_not_confirm_execution_approvals")} />
          <PanelAction onPress={() => void refresh()} label={props.t("approval.panel.refresh_approvals")} />
        </View>
      </If>
      <Each of={nativeEntries()} key={(entry) => entry.id}>
        {(entry) => (
          <PanelSection title={props.t("approval.panel.shell_authorization_request")}>
            <Text class="whitespace-normal text-base text-foreground">{NATIVE_OPERATIONS[entry().operation](props.t)}</Text>
            <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.host_value", { value: String(entry().host) })}</Text>
            <If when={entry().requester}>
              <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.requester_value", { value: String(entry().requester) })}</Text>
            </If>
            <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.source_value", { value: String(entry().source) })}</Text>
            <If when={entry().target}>
              <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.target_value", { value: String(entry().target) })}</Text>
            </If>
            <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.scope_value", { value: String(entry().scope) })}</Text>
            <If when={entry().impact}>
              <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.impact_value", { value: String(entry().impact) })}</Text>
            </If>
            <Text class="whitespace-normal text-sm text-muted-foreground">{props.t("approval.panel.requested_via_value", { value: String(NATIVE_ORIGINS[entry().origin](props.t)) })}</Text>
            <PanelStatus message={NATIVE_STATES[entry().status](props.t)} />
            <If when={entry().status === "needs_operator"}>
              <Text class="whitespace-normal text-sm text-muted-foreground">
                {props.t("approval.panel.ask_the_operator_to_open_the_trusted_desktop_on_the")}
              </Text>
            </If>
            <View class="flex-row flex-wrap gap-2">
              <Each of={nativeApprovalActions(entry().status)}>
                {(action) => <PanelAction disabled={writing() !== null} onPress={() => void controlNative(entry(), action())}
                  label={action() === "retry" ? props.t("approval.panel.retry_desktop_handoff") : props.t("approval.panel.cancel_native_authorization")} />}
              </Each>
            </View>
          </PanelSection>
        )}
      </Each>
      <Each of={entries()} key={(entry) => entry.id}>
        {(entry) => (
          <PanelSection title={props.t("approval.panel.execution_approval")}>
            <Text class="text-xs text-muted-foreground">{props.t("approval.panel.session_value", { value: String(entry().session_key) })}</Text>
            <Text class="whitespace-normal text-base text-foreground">{entry().command}</Text>
            <If when={entry().agent_id}><Text class="text-sm text-foreground">{props.t("approval.panel.agent_value", { value: String(entry().agent_id) })}</Text></If>
            <Text class="text-sm text-muted-foreground">{remainingSeconds(entry()) === null ? props.t("approval.panel.no_deadline")
              : remainingSeconds(entry())! > 0
                ? props.t("approval.panel.expires_in", { seconds: remainingSeconds(entry())! })
                : props.t("approval.panel.this_approval_has_expired_refresh_before_deciding")}</Text>
            <If when={entry().reason}><Text class="whitespace-normal text-sm text-foreground">{entry().reason}</Text></If>
            <If when={confirming() === entry().id}>
              <Text class="whitespace-normal text-sm text-foreground">{props.t("approval.panel.this_grants_persistent_approval_for_the_requested_action")}</Text>
              <View class="flex-row flex-wrap gap-2">
                <PanelAction onPress={() => confirming.set(null)} label={props.t("common.cancel")} />
                <PanelAction tone="primary" disabled={expired(entry())} onPress={() => void resolve(entry(), "allow-always")}
                  label={props.t("approval.panel.confirm_always_allow")} />
              </View>
            </If>
            <If when={denial()?.id === entry().id}>
              <PanelInput accessibilityLabel={props.t("approval.panel.reason_for_denial")} placeholder={props.t("approval.panel.reason_for_denial_optional")}
                value={denial()?.reason ?? ""} onChange={({ value }) => denial.set({ id: entry().id, reason: value })} />
              <View class="flex-row flex-wrap gap-2">
                <PanelAction onPress={() => denial.set(null)} label={props.t("common.cancel")} />
                <PanelAction tone="danger" disabled={expired(entry())} onPress={() => void resolve(entry(), "deny", denial()?.reason)}
                  label={props.t("approval.panel.confirm_denial")} />
              </View>
            </If>
            <If when={confirming() !== entry().id && denial()?.id !== entry().id}>
              <View class="flex-row flex-wrap gap-2">
                <Each of={options(entry())}>
                  {(decision) => (
                    <PanelAction disabled={writing() !== null || expired(entry())} onPress={() => {
                      if (decision() === "allow-always") confirming.set(entry().id);
                      else if (decision() === "deny") denial.set({ id: entry().id, reason: "" });
                      else void resolve(entry(), decision());
                    }} label={DECISIONS[decision()](props.t)} />
                  )}
                </Each>
              </View>
            </If>
          </PanelSection>
        )}
      </Each>
    </View>
  );
}
