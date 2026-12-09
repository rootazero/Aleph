// Editor for one session wakeup.
//
// The Panel sends a typed trigger and the chosen owned session; the Gateway
// owns validation, authorization and every derived value, so the Panel never
// decides whether a trigger is legal. A refused request is reported as such
// instead of being retried with a different guess.
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { Radio, RadioGroup } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { PanelAction, PanelField, PanelHeading, PanelInput, PanelStatus } from "../ui";
import { newIdempotencyKey } from "./chatIdempotency";
import {
  durationInput,
  instanceIdOf,
  type ManageReply,
  parseInterval,
  positiveInteger,
  sessionIdOf,
  triggerKindOf,
  triggerLabel,
  type TriggerKind,
  type WakeupRow,
  wakeupSessionLabels,
  type WakeupSession,
  type WakeupTrigger,
} from "./sessionWakeupFields";

const TRIGGERS = [
  { kind: "fixed", label: "Fixed interval" },
  { kind: "adaptive", label: "Adaptive" },
  { kind: "calendar", label: "Calendar" },
  { kind: "event", label: "Event" },
] as const;

export function SessionWakeupEditor(props: {
  sdk: PanelSdk;
  row: WakeupRow | null;
  sessions: WakeupSession[];
  readRows: () => Promise<WakeupRow[]>;
  onCancel: (reload: boolean) => void;
  onRefused: (acknowledged: boolean) => void;
  onSave: (rows: WakeupRow[]) => void;
}) {
  const { row: existing, sdk } = props;
  const trigger: WakeupTrigger | null = existing?.trigger ?? null;
  const cadence = existing?.cadence && typeof existing.cadence === "object"
    ? existing.cadence as { interval_ms?: unknown }
    : null;
  const kind = signal<TriggerKind>(existing ? triggerKindOf(existing) : "fixed");
  const session = signal(sessionIdOf(existing));
  const prompt = signal(existing?.prompt ?? "");
  const interval = signal(
    trigger?.interval_ms != null ? durationInput(trigger.interval_ms)
      : typeof cadence?.interval_ms === "number" ? durationInput(cadence.interval_ms) : "5m");
  const cron = signal(trigger?.cron ?? "");
  const timezone = signal(trigger?.tz ?? "");
  const eventId = signal(typeof trigger?.id === "string" ? trigger.id : "");
  const linkedTrigger = trigger?.kind === "workflow" || trigger?.kind === "process";
  const timeoutMinutes = signal(existing?.timeout_minutes != null ? String(existing.timeout_minutes) : "");
  const maxIterations = signal(existing?.max_iterations != null ? String(existing.max_iterations) : "");
  const tokenBudget = signal(existing?.token_budget != null ? String(existing.token_budget) : "");
  const saving = signal(false);
  const uncertain = signal(false);
  const error = signal<string | null>(null);
  const locked = () => saving() || uncertain();
  let alive = true;
  cleanup(() => { alive = false; });

  function buildTrigger(): WakeupTrigger {
    switch (kind()) {
      case "fixed":
        return { kind: "fixed", interval_ms: parseInterval(interval()) };
      case "adaptive":
        return { kind: "adaptive" };
      case "calendar": {
        const expression = cron().trim();
        if (!expression) throw new Error("Enter a calendar expression.");
        const zone = timezone().trim();
        if (!zone) throw new Error("Enter a time zone.");
        return { kind: "calendar", cron: expression, tz: zone };
      }
      case "event": {
        const id = eventId().trim();
        if (!id) throw new Error("Enter the coordination task ID.");
        return { kind: "event", source: "task_settlement", id };
      }
    }
  }

  async function save() {
    if (locked() || !sdk.active()) return;
    error.set(null);
    let request: Record<string, unknown>;
    let triggerKind: string;
    try {
      const target = session().trim();
      if (!target) throw new Error("Select the session this wakeup belongs to.");
      const text = prompt().trim();
      if (!text) throw new Error("Enter the prompt the session should receive.");
      const nextTrigger = linkedTrigger ? null : buildTrigger();
      triggerKind = String(nextTrigger?.kind ?? trigger?.kind);
      request = {
        action: existing ? "update" : "start",
        session: target,
        prompt: text,
      };
      if (nextTrigger) request.trigger = nextTrigger;
      const timeout = positiveInteger(timeoutMinutes(), "the timeout");
      if (timeout != null) request.timeout_minutes = timeout;
      const iterations = positiveInteger(maxIterations(), "the iteration limit");
      if (iterations != null) request.max_iterations = iterations;
      const budget = positiveInteger(tokenBudget(), "the token budget");
      if (budget != null) request.token_budget = budget;
    } catch (failure) {
      if (failure instanceof Error) error.set(failure.message);
      return;
    }
    saving.set(true);
    const current = () => alive && sdk.active();
    let accepted = false;
    try {
      const result = await sdk.invoke("loop.wakeup.manage", { ...request, idempotency_key: newIdempotencyKey() }) as ManageReply | null;
      if (!current()) return;
      if (result?.success !== true) {
        error.set(result?.message || "The Gateway refused the request.");
        return;
      }
      accepted = true;
      const inventory = await props.readRows();
      if (!current()) return;
      const saved = inventory.find((candidate) => sessionIdOf(candidate) === session().trim() &&
        (instanceIdOf(existing) == null || instanceIdOf(candidate) == null ||
          instanceIdOf(candidate) === instanceIdOf(existing)));
      if (!saved || (saved.prompt != null && saved.prompt.trim() !== prompt().trim()) ||
          (saved.trigger?.kind != null && saved.trigger.kind !== triggerKind)) {
        uncertain.set(true);
        error.set("The changes could not be confirmed. Return to the list and refresh before retrying.");
        return;
      }
      props.onSave(inventory);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32000) {
        props.onRefused(accepted);
      } else if (!accepted && failure instanceof RpcError && failure.code === -32602) {
        error.set(failure.message);
      } else {
        uncertain.set(true);
        error.set(accepted ? "The Gateway accepted the save. Return to the list to refresh the wakeup."
          : "The save could not be confirmed. Return to the list and refresh before retrying.");
      }
    } finally {
      if (current()) saving.set(false);
    }
  }

  const sessionLabels = computed(() => wakeupSessionLabels(props.sessions));
  const sessionLabel = (entry: WakeupSession) => sessionLabels().get(entry.key) ?? entry.key;

  return <View class="flex-1 gap-3 p-4">
    <PanelHeading level={2}>{existing ? "Edit session wakeup" : "New session wakeup"}</PanelHeading>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
        <Text class="text-sm font-medium text-foreground">Target session</Text>
        <If when={!existing}>
          <If when={props.sessions.length === 0}>
            <PanelStatus message="No sessions are available for a wakeup." />
          </If>
          <RadioGroup accessibilityLabel="Wakeup session" class="flex-row flex-wrap gap-2">
            <Each of={props.sessions} key={(entry) => entry.key}>
              {(entry) => <Radio accessibilityLabel={`Wakeup session ${sessionLabel(entry())}`}
                checked={session() === entry().key} disabled={locked()}
                onChange={({ checked }) => { if (checked) session.set(entry().key); }}>
                <Text class="text-sm text-foreground">{sessionLabel(entry())}</Text>
              </Radio>}
            </Each>
          </RadioGroup>
        </If>
        <If when={existing}>
          <Text class="text-sm text-foreground">{sessionIdOf(existing) || "unknown session"}</Text>
        </If>
        <PanelField label="Prompt">
          <PanelInput accessibilityLabel="Session wakeup prompt" multiline value={prompt()} disabled={locked()}
            onChange={({ value }) => prompt.set(value)} />
        </PanelField>
        <Text class="text-sm font-medium text-foreground">Trigger</Text>
        <If when={linkedTrigger}><Text class="text-sm text-foreground">{triggerLabel(trigger)}</Text></If>
        <If when={!linkedTrigger}>
        <RadioGroup accessibilityLabel="Wakeup trigger kind" class="flex-row flex-wrap gap-2">
          <Each of={TRIGGERS} key={(option) => option.kind}>
            {(option) => <Radio accessibilityLabel={option().label} checked={kind() === option().kind} disabled={locked()}
              onChange={({ checked }) => { if (checked) kind.set(option().kind); }}>
              <Text class="text-sm text-foreground">{option().label}</Text>
            </Radio>}
          </Each>
        </RadioGroup>
        <If when={kind() === "fixed"}>
          <PanelField label="Interval" help="Interval such as 30s, 5m, or 2h">
            <PanelInput accessibilityLabel="Wakeup interval" value={interval()} disabled={locked()}
              onChange={({ value }) => interval.set(value)} />
          </PanelField>
        </If>
        <If when={kind() === "calendar"}>
          <PanelField label="Calendar expression">
            <PanelInput accessibilityLabel="Wakeup calendar expression" value={cron()} disabled={locked()}
              onChange={({ value }) => cron.set(value)} />
          </PanelField>
          <PanelField label="Time zone" help="Time zone, such as Europe/Berlin">
            <PanelInput accessibilityLabel="Wakeup calendar time zone" value={timezone()} disabled={locked()}
              onChange={({ value }) => timezone.set(value)} />
          </PanelField>
        </If>
        <If when={kind() === "event"}>
          <PanelField label="Coordination task ID" help="Wake when a coordination task settles">
            <PanelInput accessibilityLabel="Wakeup event id" value={eventId()} disabled={locked()}
              onChange={({ value }) => eventId.set(value)} />
          </PanelField>
        </If>
        </If>
        <PanelField label="Timeout in minutes">
          <PanelInput accessibilityLabel="Wakeup timeout minutes" value={timeoutMinutes()} disabled={locked()}
            onChange={({ value }) => timeoutMinutes.set(value)} />
        </PanelField>
        <PanelField label="Iteration limit">
          <PanelInput accessibilityLabel="Wakeup iteration limit" value={maxIterations()} disabled={locked()}
            onChange={({ value }) => maxIterations.set(value)} />
        </PanelField>
        <PanelField label="Token budget">
          <PanelInput accessibilityLabel="Wakeup token budget" value={tokenBudget()} disabled={locked()}
            onChange={({ value }) => tokenBudget.set(value)} />
        </PanelField>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction tone="quiet" label="Return to session wakeups"
            onPress={() => props.onCancel(uncertain())} disabled={saving()} />
          <PanelAction tone="primary" label={existing ? "Save session wakeup" : "Create session wakeup"}
            busy={saving()} onPress={() => void save()} disabled={locked()} />
        </View>
      </View>
    </Scroll>
  </View>;
}
