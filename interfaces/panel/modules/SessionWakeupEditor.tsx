import { type Translator, messageSignal, MessageError } from "../i18n";
// Editor for one session wakeup.
//
// The Panel sends a typed trigger and the chosen owned session; the Gateway
// owns validation, authorization and every derived value, so the Panel never
// decides whether a trigger is legal. A refused request is reported as such
// instead of being retried with a different guess.
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { PanelAction, PanelField, PanelHeading, PanelInput, PanelRadio, PanelRadioGroup, PanelStatus } from "../ui";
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
  { kind: "fixed", label: (t: Translator) => t("wakeups.panel.fixed_interval") },
  { kind: "adaptive", label: (t: Translator) => t("wakeups.panel.adaptive") },
  { kind: "calendar", label: (t: Translator) => t("wakeups.panel.calendar") },
  { kind: "event", label: (t: Translator) => t("wakeups.panel.event") },
] as const;

export function SessionWakeupEditor(props: {
  t: Translator;
  sdk: PanelSdk;
  row: WakeupRow | null;
  sessions: WakeupSession[];
  readRows: () => Promise<WakeupRow[]>;
  onCancel: (reload: boolean) => void;
  onRefused: (acknowledged: boolean) => void;
  onSave: (rows: WakeupRow[]) => void;
}) {
  const { row: existing, sdk, t } = props;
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
  const error = messageSignal(t);
  const locked = () => saving() || uncertain();
  let alive = true;
  cleanup(() => { alive = false; });

  function buildTrigger(): WakeupTrigger {
    switch (kind()) {
      case "fixed":
        return { kind: "fixed", interval_ms: parseInterval(t, interval()) };
      case "adaptive":
        return { kind: "adaptive" };
      case "calendar": {
        const expression = cron().trim();
        if (!expression) throw new MessageError(t, { key: "wakeups.panel.enter_a_calendar_expression", args: undefined });
        const zone = timezone().trim();
        if (!zone) throw new MessageError(t, { key: "wakeups.panel.enter_a_time_zone", args: undefined });
        return { kind: "calendar", cron: expression, tz: zone };
      }
      case "event": {
        const id = eventId().trim();
        if (!id) throw new MessageError(t, { key: "wakeups.panel.enter_the_coordination_task_id", args: undefined });
        return { kind: "event", source: "task_settlement", id };
      }
    }
  }

  async function save() {
    if (locked() || !sdk.active()) return;
    error.set("");
    let request: Record<string, unknown>;
    let triggerKind: string;
    try {
      const target = session().trim();
      if (!target) throw new MessageError(t, { key: "wakeups.panel.select_the_session_this_wakeup_belongs_to", args: undefined });
      const text = prompt().trim();
      if (!text) throw new MessageError(t, { key: "wakeups.panel.enter_the_prompt_the_session_should_receive", args: undefined });
      const nextTrigger = linkedTrigger ? null : buildTrigger();
      triggerKind = String(nextTrigger?.kind ?? trigger?.kind);
      request = {
        action: existing ? "update" : "start",
        session: target,
        prompt: text,
      };
      if (nextTrigger) request.trigger = nextTrigger;
      const timeout = positiveInteger(t, timeoutMinutes(), { key: "wakeups.panel.enter_the_timeout_as_a_whole_number", args: undefined });
      if (timeout != null) request.timeout_minutes = timeout;
      const iterations = positiveInteger(t, maxIterations(), { key: "wakeups.panel.enter_the_iteration_limit_as_a_whole_number", args: undefined });
      if (iterations != null) request.max_iterations = iterations;
      const budget = positiveInteger(t, tokenBudget(), { key: "wakeups.panel.enter_the_token_budget_as_a_whole_number", args: undefined });
      if (budget != null) request.token_budget = budget;
    } catch (failure) {
      if (failure instanceof Error) error.set(failure instanceof MessageError ? failure.ref : failure.message);
      return;
    }
    saving.set(true);
    const current = () => alive && sdk.active();
    let accepted = false;
    try {
      const result = await sdk.invoke("loop.wakeup.manage", { ...request, idempotency_key: newIdempotencyKey() }) as ManageReply | null;
      if (!current()) return;
      if (result?.success !== true) {
        error.set(result?.message || { key: "wakeups.panel.the_gateway_refused_the_request", args: undefined });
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
        error.set({ key: "wakeups.panel.the_changes_could_not_be_confirmed_return_to_the_list", args: undefined });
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
        error.set(accepted ? { key: "wakeups.panel.the_gateway_accepted_the_save_return_to_the_list_to", args: undefined }
          : { key: "wakeups.panel.the_save_could_not_be_confirmed_return_to_the_list", args: undefined });
      }
    } finally {
      if (current()) saving.set(false);
    }
  }

  const sessionLabels = computed(() => wakeupSessionLabels(props.sessions));
  const sessionLabel = (entry: WakeupSession) => sessionLabels().get(entry.key) ?? entry.key;

  return <View class="flex-1 gap-3 p-4">
    <PanelHeading level={2}>{existing ? t("wakeups.panel.edit_session_wakeup") : t("wakeups.panel.new_session_wakeup")}</PanelHeading>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
        <Text class="text-sm font-medium text-foreground">{t("wakeups.panel.target_session")}</Text>
        <If when={!existing}>
          <If when={props.sessions.length === 0}>
            <PanelStatus message={t("wakeups.panel.no_sessions_are_available_for_a_wakeup")} />
          </If>
          <PanelRadioGroup label={t("wakeups.panel.wakeup_session")}>
            <Each of={props.sessions} key={(entry) => entry.key}>
              {(entry) => <PanelRadio label={sessionLabel(entry())} accessibilityLabel={t("wakeups.panel.wakeup_session_name", { name: String(sessionLabel(entry())) })}
                checked={session() === entry().key} disabled={locked()} choose={() => session.set(entry().key)} />}
            </Each>
          </PanelRadioGroup>
        </If>
        <If when={existing}>
          <Text class="text-sm text-foreground">{sessionIdOf(existing) || t("wakeups.panel.unknown_session")}</Text>
        </If>
        <PanelField label={t("wakeups.panel.prompt")}>
          <PanelInput accessibilityLabel={t("wakeups.panel.session_wakeup_prompt")} multiline value={prompt()} disabled={locked()}
            onChange={({ value }) => prompt.set(value)} />
        </PanelField>
        <Text class="text-sm font-medium text-foreground">{t("wakeups.panel.trigger")}</Text>
        <If when={linkedTrigger}><Text class="text-sm text-foreground">{triggerLabel(t, trigger)}</Text></If>
        <If when={!linkedTrigger}>
        <PanelRadioGroup label={t("wakeups.panel.wakeup_trigger_kind")} axis="horizontal">
          <Each of={TRIGGERS} key={(option) => option.kind}>
            {(option) => <PanelRadio label={option().label(t)} checked={kind() === option().kind} disabled={locked()}
              choose={() => kind.set(option().kind)} />}
          </Each>
        </PanelRadioGroup>
        <If when={kind() === "fixed"}>
          <PanelField label={t("wakeups.panel.interval")} help={t("wakeups.panel.interval_such_as_30s_5m_or_2h")}>
            <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_interval")} value={interval()} disabled={locked()}
              onChange={({ value }) => interval.set(value)} />
          </PanelField>
        </If>
        <If when={kind() === "calendar"}>
          <PanelField label={t("wakeups.panel.calendar_expression")}>
            <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_calendar_expression")} value={cron()} disabled={locked()}
              onChange={({ value }) => cron.set(value)} />
          </PanelField>
          <PanelField label={t("wakeups.panel.time_zone")} help={t("wakeups.panel.time_zone_such_as_europe_berlin")}>
            <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_calendar_time_zone")} value={timezone()} disabled={locked()}
              onChange={({ value }) => timezone.set(value)} />
          </PanelField>
        </If>
        <If when={kind() === "event"}>
          <PanelField label={t("wakeups.panel.coordination_task_id")} help={t("wakeups.panel.wake_when_a_coordination_task_settles")}>
            <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_event_id")} value={eventId()} disabled={locked()}
              onChange={({ value }) => eventId.set(value)} />
          </PanelField>
        </If>
        </If>
        <PanelField label={t("wakeups.panel.timeout_in_minutes")}>
          <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_timeout_minutes")} value={timeoutMinutes()} disabled={locked()}
            onChange={({ value }) => timeoutMinutes.set(value)} />
        </PanelField>
        <PanelField label={t("wakeups.panel.iteration_limit")}>
          <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_iteration_limit")} value={maxIterations()} disabled={locked()}
            onChange={({ value }) => maxIterations.set(value)} />
        </PanelField>
        <PanelField label={t("wakeups.panel.token_budget")}>
          <PanelInput accessibilityLabel={t("wakeups.panel.wakeup_token_budget")} value={tokenBudget()} disabled={locked()}
            onChange={({ value }) => tokenBudget.set(value)} />
        </PanelField>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction tone="quiet" label={t("wakeups.panel.return_to_session_wakeups")}
            onPress={() => props.onCancel(uncertain())} disabled={saving()} />
          <PanelAction tone="primary" label={existing ? t("wakeups.panel.save_session_wakeup") : t("wakeups.panel.create_session_wakeup")}
            busy={saving()} onPress={() => void save()} disabled={locked()} />
        </View>
      </View>
    </Scroll>
  </View>;
}
