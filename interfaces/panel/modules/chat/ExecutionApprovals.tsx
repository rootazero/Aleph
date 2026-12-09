import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { newIdempotencyKey } from "../chatIdempotency";
import { PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";

const DECISIONS = {
  "allow-once": "Allow once",
  "allow-session": "Allow for this conversation",
  "allow-always": "Always allow",
  deny: "Deny",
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

export function createExecutionApprovals(sdk: PanelSdk, sessionKey?: () => string | null) {
  const entries = signal<Entry[]>([]);
  const retryKeys = new Map<string, { payload: string; key: string }>();
  const now = signal(Date.now());
  const clock = setInterval(() => now.set(Date.now()), 1000);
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
    if (session === null) return;
    try {
      const result = await sdk.invoke("exec.approvals.pending") as {
        pending?: { record: Approval; remaining_ms: number }[];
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
      loaded.set(true);
      failed.set(false);
    } catch {
      if (current(session) && ticket === request) {
        entries.set([]);
        failed.set(true);
      }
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

  effect(() => {
    sessionKey?.();
    untracked(() => {
      ++generation;
      entries.set([]);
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
  return { entries, loaded, failed, writing, confirming, denial, refresh, options, resolve, remainingSeconds, expired, showEmpty: !sessionKey };
}

export function ExecutionApprovalList(props: { state: ReturnType<typeof createExecutionApprovals>; showEmpty?: boolean }) {
  const { entries, loaded, failed, writing, confirming, denial, refresh, options, resolve, remainingSeconds, expired, showEmpty } = props.state;
  cleanup(() => { confirming.set(null); denial.set(null); });
  return (
    <View class="gap-1">
      <If when={(props.showEmpty ?? showEmpty) && !failed() && entries().length === 0}>
        <PanelStatus message={loaded() ? "No execution approvals waiting." : "Loading execution approvals…"} />
      </If>
      <If when={failed()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus error message="Could not confirm execution approvals." />
          <PanelAction onPress={() => void refresh()} label="Refresh approvals" />
        </View>
      </If>
      <Each of={entries()} key={(entry) => entry.id}>
        {(entry) => (
          <PanelSection title="Execution approval">
            <Text class="text-xs text-muted-foreground">Session: {entry().session_key}</Text>
            <Text class="whitespace-normal text-base text-foreground">{entry().command}</Text>
            <If when={entry().agent_id}><Text class="text-sm text-foreground">Agent: {entry().agent_id}</Text></If>
            <Text class="text-sm text-muted-foreground">{remainingSeconds(entry()) === null ? "No deadline."
              : remainingSeconds(entry())! > 0
                ? `Expires in ${remainingSeconds(entry())} seconds.`
                : "This approval has expired. Refresh before deciding."}</Text>
            <If when={entry().reason}><Text class="whitespace-normal text-sm text-foreground">{entry().reason}</Text></If>
            <If when={confirming() === entry().id}>
              <Text class="whitespace-normal text-sm text-foreground">This grants persistent approval for the requested action.</Text>
              <View class="flex-row flex-wrap gap-2">
                <PanelAction onPress={() => confirming.set(null)} label="Cancel" />
                <PanelAction tone="primary" disabled={expired(entry())} onPress={() => void resolve(entry(), "allow-always")}
                  label="Confirm always allow" />
              </View>
            </If>
            <If when={denial()?.id === entry().id}>
              <PanelInput accessibilityLabel="Reason for denial" placeholder="Reason for denial (optional)"
                value={denial()?.reason ?? ""} onChange={({ value }) => denial.set({ id: entry().id, reason: value })} />
              <View class="flex-row flex-wrap gap-2">
                <PanelAction onPress={() => denial.set(null)} label="Cancel" />
                <PanelAction tone="danger" disabled={expired(entry())} onPress={() => void resolve(entry(), "deny", denial()?.reason)}
                  label="Confirm denial" />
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
                    }} label={DECISIONS[decision()]} />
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
