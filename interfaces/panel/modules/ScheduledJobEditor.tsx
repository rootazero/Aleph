import { type Translator, messageSignal, MessageError } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { PanelAction, PanelCheck, PanelDatePicker, PanelInput, PanelRadio, PanelRadioGroup, PanelRow, PanelSelect, PanelStatus } from "../ui";
import type { FailureAlert, FailureAlertTarget, Job, Schedule } from "./ScheduledJobs";

const SCHEDULES = [
  { kind: "cron", label: (t: Translator) => t("tasks.panel.cron_expression") },
  { kind: "every", label: (t: Translator) => t("tasks.panel.interval") },
  { kind: "at", label: (t: Translator) => t("tasks.panel.one_time") },
] as const;

type ScheduleKind = Schedule["kind"];
type Fields = Partial<Pick<Job, "name" | "agent_id" | "prompt" | "enabled" | "tags" | "session_target" | "schedule_kind" | "failure_alert">>;

function sameFailureAlert(first: FailureAlert | null, second: FailureAlert | null): boolean {
  if (!first || !second) return first === second;
  if (first.after !== second.after || first.cooldown_ms !== second.cooldown_ms) return false;
  const saved = first.target;
  const expected = second.target;
  if (saved.kind === "Gateway" && expected.kind === "Gateway") {
    return saved.channel === expected.channel && saved.chat_id === expected.chat_id &&
      (saved.format ?? null) === (expected.format ?? null);
  }
  if (saved.kind === "Webhook" && expected.kind === "Webhook") {
    const headers = Object.entries(saved.headers ?? {});
    return saved.url === expected.url && (saved.method ?? null) === (expected.method ?? null) &&
      headers.length === Object.keys(expected.headers ?? {}).length &&
      headers.every(([name, value]) => Object.hasOwn(expected.headers ?? {}, name) && expected.headers?.[name] === value);
  }
  if (saved.kind === "Memory" && expected.kind === "Memory") {
    return (saved.importance ?? null) === (expected.importance ?? null) &&
      JSON.stringify(saved.tags ?? []) === JSON.stringify(expected.tags ?? []);
  }
  return false;
}

function milliseconds(t: Translator, value: string, minimum: number): number {
  const number = Number(value);
  if (!/^-?\d+$/.test(value) || !Number.isSafeInteger(number) || number < minimum) {
    throw new MessageError(t, { key: "tasks.panel.use_whole_milliseconds_for_the_interval_anchor_or_stagger", args: undefined });
  }
  return number;
}

function timestamp(t: Translator, value: string): number {
  const match = /^(\d{4}-\d\d-\d\dT\d\d:\d\d)(?::(\d\d)(\.\d{1,3})?)?(Z|([+-])(\d\d):(\d\d))$/.exec(value);
  if (match) {
    const date = Date.parse(value);
    const hours = Number(match[6] ?? 0);
    const minutes = Number(match[7] ?? 0);
    const offset = (hours * 60 + minutes) * 60000 * (match[5] === "-" ? -1 : 1);
    if (Number.isFinite(date) && hours < 24 && minutes < 60 &&
        new Date(date + offset).toISOString().startsWith(`${match[1]}:${match[2] ?? "00"}.`)) return date;
  }
  throw new MessageError(t, { key: "tasks.panel.enter_a_date_and_time_with_a_zone_such_as", args: undefined });
}

function scheduleValue(schedule: Schedule | null | undefined): string {
  switch (schedule?.kind) {
    case "cron": return schedule.expr;
    case "every": return String(schedule.every_ms);
    case "at": return Number.isFinite(new Date(schedule.at).getTime()) ? new Date(schedule.at).toISOString() : "";
    default: return "";
  }
}

function sameSchedule(first: Schedule | null, second: Schedule | null): boolean {
  if (!first || !second) return first === second;
  if (first.kind === "cron" && second.kind === "cron") {
    return first.expr === second.expr && (first.tz ?? null) === (second.tz ?? null) &&
      (first.stagger_ms ?? null) === (second.stagger_ms ?? null);
  }
  if (first.kind === "every" && second.kind === "every") {
    return first.every_ms === second.every_ms && (first.anchor_ms ?? null) === (second.anchor_ms ?? null);
  }
  return first.kind === "at" && second.kind === "at" && first.at === second.at &&
    (first.delete_after_run ?? false) === (second.delete_after_run ?? false);
}

export type ScheduledJobDraft = { name: string; prompt: string; schedule: Schedule };

export function ScheduledJobEditor(props: {
  sdk: PanelSdk;
  job: Job | null;
  t: Translator;
  draft?: ScheduledJobDraft;
  // An agent handed over by a landing intent; it is never trusted without Core verification.
  initialAgentId?: string;
  readJobs: () => Promise<Job[]>;
  onCancel: (reload: boolean) => void;
  onRefused: (acknowledged: boolean) => void;
  onSave: (jobs: Job[], saved: Job) => void;
}) {
  const { job, sdk, draft } = props;
  const { t } = props;
  const schedule = job?.schedule_kind ?? draft?.schedule;
  const name = signal(job?.name ?? draft?.name ?? "");
  const initialAgent = props.initialAgentId?.trim() ?? "";
  const agentId = signal(initialAgent ? "" : (job?.agent_id ?? "main"));
  const roster = signal<{ value: string; title: string }[]>([]);
  const prompt = signal(job?.prompt ?? draft?.prompt ?? "");
  const enabled = signal(job?.enabled ?? !!draft);
  const sessionTarget = signal(job?.session_target ?? "isolated");
  const tags = signal(job?.tags?.join(", ") ?? "");
  const kind = signal<ScheduleKind>(schedule?.kind ?? "cron");
  const value = signal(scheduleValue(schedule));
  const timezone = signal(schedule?.kind === "cron" ? schedule.tz ?? job?.timezone ?? "" : "");
  const stagger = signal(schedule?.kind === "cron" && schedule.stagger_ms != null ? String(schedule.stagger_ms) : "");
  const anchor = signal(schedule?.kind === "every" && schedule.anchor_ms != null ? String(schedule.anchor_ms) : "");
  const deleteAfterRun = signal(schedule?.kind === "at" ? schedule.delete_after_run ?? false : true);
  const scheduleEdited = signal(false);
  const originalAlert = job?.failure_alert ?? null;
  const alertEnabled = signal(originalAlert !== null);
  const alertKind = signal<FailureAlertTarget["kind"]>(originalAlert?.target.kind ?? "Gateway");
  const alertThreshold = signal(String(originalAlert?.after ?? 2));
  const alertCooldown = signal(String(originalAlert?.cooldown_ms ?? 3600000));
  const alertChannel = signal(originalAlert?.target.kind === "Gateway" ? originalAlert.target.channel : "");
  const alertConversation = signal(originalAlert?.target.kind === "Gateway" ? originalAlert.target.chat_id : "");
  const alertUrl = signal(originalAlert?.target.kind === "Webhook" ? originalAlert.target.url : "");
  const alertEdited = signal(false);
  const saving = signal(false);
  const uncertain = signal(false);
  const error = messageSignal(t);
  const verifying = signal(initialAgent !== "");
  const locked = () => saving() || uncertain();
  let alive = true;
  cleanup(() => { alive = false; });

  void (async () => {
    try {
      const result = await sdk.invoke("agents.list") as { agents?: { id?: string; name?: string }[] } | null;
      if (!alive || !sdk.active()) return;
      if (!Array.isArray(result?.agents)) throw new Error("Missing Agent roster");
      const choices = result.agents.flatMap((agent) => typeof agent?.id === "string" && agent.id
        ? [{ value: agent.id, title: agent.name ? `${agent.name} · ${agent.id}` : agent.id }]
        : []);
      roster.set(choices);
      if (initialAgent && choices.some(({ value }) => value === initialAgent)) agentId.set(initialAgent);
      else if (initialAgent) error.set({ key: "tasks.panel.agent_id_is_no_longer_in_the_core_roster_enter", args: { id: String(initialAgent) } });
    } catch {
      if (initialAgent && alive && sdk.active()) {
        error.set({ key: "tasks.panel.agent_id_could_not_be_verified_enter_an_agent_id", args: { id: String(initialAgent) } });
      }
    } finally {
      if (alive && sdk.active()) verifying.set(false);
    }
  })();

  function updateSchedule(change: () => void) {
    change();
    scheduleEdited.set(true);
  }

  function pickerValue() {
    try {
      return new Date(timestamp(t, value().trim())).toISOString().slice(0, 19);
    } catch {
      return null;
    }
  }

  function buildSchedule(): Schedule {
    const text = value().trim();
    if (!text) throw new MessageError(t, { key: "tasks.panel.enter_a_schedule", args: undefined });
    switch (kind()) {
      case "cron": return { kind: "cron", expr: text, tz: timezone().trim() || null,
        stagger_ms: stagger().trim() === "" ? null : milliseconds(t, stagger().trim(), 0) };
      case "every": return { kind: "every", every_ms: milliseconds(t, text, 1),
        anchor_ms: anchor().trim() === "" ? null : milliseconds(t, anchor().trim(), Number.MIN_SAFE_INTEGER) };
      case "at": return { kind: "at", at: timestamp(t, text), delete_after_run: deleteAfterRun() };
    }
  }

  function updateAlert(change: () => void) {
    change();
    alertEdited.set(true);
  }

  function buildAlert(): FailureAlert | null {
    if (!alertEnabled()) return null;
    const after = Number(alertThreshold());
    const cooldown = Number(alertCooldown());
    if (!/^\d+$/.test(alertThreshold()) || !Number.isInteger(after) || after < 1 || after > 0xffffffff) {
      throw new MessageError(t, { key: "tasks.panel.enter_a_positive_whole_number_for_the_failure_threshold", args: undefined });
    }
    if (!/^\d+$/.test(alertCooldown()) || !Number.isSafeInteger(cooldown)) {
      throw new MessageError(t, { key: "tasks.panel.enter_the_cooldown_in_whole_milliseconds", args: undefined });
    }
    let target: FailureAlertTarget;
    const previous = originalAlert?.target;
    switch (alertKind()) {
      case "Gateway": {
        const channel = alertChannel().trim();
        const chatId = alertConversation().trim();
        if (!channel || !chatId) throw new MessageError(t, { key: "tasks.panel.enter_the_alert_channel_and_conversation", args: undefined });
        target = { ...(previous?.kind === "Gateway" ? previous : {}), kind: "Gateway", channel, chat_id: chatId };
        break;
      }
      case "Webhook": {
        const url = alertUrl().trim();
        if (!url) throw new MessageError(t, { key: "tasks.panel.enter_the_alert_webhook_url", args: undefined });
        target = { ...(previous?.kind === "Webhook" ? previous : {}), kind: "Webhook", url };
        break;
      }
      case "Memory":
        target = previous?.kind === "Memory" ? previous : { kind: "Memory" };
        break;
    }
    return { after, cooldown_ms: cooldown, target };
  }

  async function save() {
    if (locked() || verifying() || !sdk.active()) return;
    error.set("");
    const fields: Fields = {};
    try {
      if (!name().trim() || !agentId().trim()) throw new MessageError(t, { key: "tasks.panel.enter_a_job_name_and_agent_id", args: undefined });
      if (!job || name() !== job.name) fields.name = name().trim();
      if (!job || agentId() !== job.agent_id) fields.agent_id = agentId().trim();
      if (!job || prompt() !== job.prompt) fields.prompt = prompt();
      if (!job || enabled() !== job.enabled) fields.enabled = enabled();
      if (!job || sessionTarget() !== (job.session_target ?? "isolated")) fields.session_target = sessionTarget();
      if (!job || tags() !== (job.tags?.join(", ") ?? "")) fields.tags = tags().split(",").map((tag) => tag.trim()).filter(Boolean);
      if (!job || scheduleEdited()) fields.schedule_kind = buildSchedule();
      if (alertEdited()) {
        const alert = buildAlert();
        if (!sameFailureAlert(originalAlert, alert)) fields.failure_alert = alert;
      }
    } catch (failure) {
      if (failure instanceof MessageError) error.set(failure.ref);
      else if (failure instanceof Error) error.set(failure.message);
      return;
    }
    if (job && Object.keys(fields).length === 0) {
      error.set({ key: "tasks.panel.change_a_field_before_saving", args: undefined });
      return;
    }
    saving.set(true);
    const current = () => alive && sdk.active();
    let accepted = false;
    try {
      const result = await sdk.invoke(job ? "cron.update" : "cron.create", job ? { job_id: job.id, ...fields } : fields) as { job?: Job } | null;
      if (!current()) return;
      const id = result?.job?.id;
      accepted = !!id && (!job || job.id === id);
      if (!accepted) {
        uncertain.set(true);
        error.set({ key: "tasks.panel.the_save_could_not_be_confirmed_return_to_the_list", args: undefined });
        return;
      }
      const inventory = await props.readJobs();
      if (!current()) return;
      const saved = inventory.find((candidate) => candidate.id === id);
      if (!saved || Object.keys(fields).some((key) => {
            const field = key as keyof Fields;
            if (field === "schedule_kind") return !sameSchedule(saved.schedule_kind, fields.schedule_kind ?? null);
            if (field === "tags") return JSON.stringify(saved.tags ?? []) !== JSON.stringify(fields.tags);
            if (field === "failure_alert") return !sameFailureAlert(saved.failure_alert ?? null, fields.failure_alert ?? null);
            return saved[field] !== fields[field];
          })) {
        uncertain.set(true);
        error.set({ key: "tasks.panel.the_changes_could_not_be_confirmed_return_to_the_list", args: undefined });
        return;
      }
      props.onSave(inventory, saved);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32000) {
        props.onRefused(accepted);
      } else if (!accepted && failure instanceof RpcError && failure.code === -32602) {
        error.set(failure.message);
      } else {
        uncertain.set(true);
        error.set(accepted ? { key: "tasks.panel.the_gateway_accepted_the_save_return_to_the_list_to", args: undefined }
          : { key: "tasks.panel.the_save_could_not_be_confirmed_return_to_the_list", args: undefined });
      }
    } finally {
      if (current()) saving.set(false);
    }
  }

  return <View class="flex-1 gap-3 p-4">
    <Text class="text-sm font-semibold text-foreground">{job ? t("tasks.panel.edit_scheduled_job") : t("tasks.panel.new_scheduled_job")}</Text>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
        <Text class="text-foreground">{t("tasks.panel.job_name")}</Text>
        <PanelInput accessibilityLabel={t("tasks.panel.job_name")} value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
        <Text class="text-foreground">{t("tasks.panel.agent_identifier")}</Text>
        <PanelInput accessibilityLabel={t("tasks.panel.scheduled_job_agent_id")} value={agentId()} onChange={({ value }) => agentId.set(value)} disabled={locked() || verifying()} />
        <If when={roster().length > 0}>
          <PanelSelect label={t("tasks.panel.choose_scheduled_job_agent")} placeholder={t("tasks.panel.choose_an_agent_from_the_core_roster")}
            value={agentId()} items={roster()} disabled={locked() || verifying()}
            onChange={(id) => { if (id) agentId.set(id); }} />
        </If>
        <If when={job}>
          <Text class="text-muted-foreground">{t("tasks.panel.source_channel")} · {job?.source_channel_id || t("tasks.panel.none")}</Text>
        </If>
        <Text class="text-foreground">{t("tasks.panel.prompt")}</Text>
        <PanelInput accessibilityLabel={t("tasks.panel.scheduled_job_prompt")} multiline value={prompt()} onChange={({ value }) => prompt.set(value)} disabled={locked()} />
        <Text class="text-foreground">{t("tasks.panel.schedule")}</Text>
        <PanelRadioGroup label={t("tasks.panel.schedule_kind")} axis={null} class="flex-row flex-wrap gap-2">
          <Each of={SCHEDULES} key={(option) => option.kind}>
            {(option) => <PanelRadio checked={kind() === option().kind} label={option().label(t)} disabled={locked()} choose={() => {
              if (kind() !== option().kind) updateSchedule(() => {
                kind.set(option().kind);
                value.set(option().kind === schedule?.kind ? scheduleValue(schedule) : "");
              });
            }} />}
          </Each>
        </PanelRadioGroup>
        <Text class="text-muted-foreground">{kind() === "cron" ? t("tasks.panel.six_field_cron_expression_including_seconds")
          : kind() === "every" ? t("tasks.panel.interval_in_milliseconds") : t("tasks.panel.date_and_time_with_a_zone_such_as_2030_01")}</Text>
        <PanelInput accessibilityLabel={t("tasks.panel.schedule_value")} value={value()} onChange={({ value: next }) => updateSchedule(() => value.set(next))} disabled={locked()} />
        <If when={kind() === "cron"}>
          <Text class="text-foreground">{t("tasks.panel.time_zone")}</Text>
          <PanelInput accessibilityLabel={t("tasks.panel.cron_time_zone")} placeholder={t("tasks.panel.utc")} value={timezone()} onChange={({ value }) => updateSchedule(() => timezone.set(value))} disabled={locked()} />
          <Text class="text-foreground">{t("tasks.panel.stagger_in_milliseconds")}</Text>
          <PanelInput accessibilityLabel={t("tasks.panel.cron_stagger")} value={stagger()} onChange={({ value }) => updateSchedule(() => stagger.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "every"}>
          <Text class="text-foreground">{t("tasks.panel.anchor_timestamp_in_epoch_milliseconds")}</Text>
          <PanelInput accessibilityLabel={t("tasks.panel.interval_anchor")} value={anchor()} onChange={({ value }) => updateSchedule(() => anchor.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "at"}>
          <PanelDatePicker disabled={locked()} value={pickerValue()} timePrecision="second" hourCycle="h23"
            accessibilityLabel={t("tasks.panel.choose_one_time_date_and_time_utc")}
            timeAccessibilityLabel={t("tasks.panel.one_time_run_time_utc")}
            timeLabel={<Text>{t("tasks.panel.utc")}</Text>}
            caption={t("tasks.panel.time_utc", { time: String(pickerValue()?.replace("T", " ") ?? t("tasks.panel.choose_date_and_time")) })}
            onChange={({ value: next }) => {
              if (typeof next === "string" && next.includes("T")) updateSchedule(() => value.set(`${next}Z`));
            }} />
          <PanelCheck label={t("tasks.panel.delete_after_the_run")} checked={deleteAfterRun()} disabled={locked()}
            change={(checked) => updateSchedule(() => deleteAfterRun.set(checked))} />
        </If>
        <Text class="text-foreground">{t("tasks.panel.session")}</Text>
        <PanelRadioGroup label={t("tasks.panel.scheduled_job_session")} axis={null} class="flex-row flex-wrap gap-2">
          <PanelRadio label={t("tasks.panel.isolated")} checked={sessionTarget() === "isolated"} disabled={locked()} choose={() => sessionTarget.set("isolated")} />
          <PanelRadio label={t("tasks.panel.main")} checked={sessionTarget() === "main"} disabled={locked()} choose={() => sessionTarget.set("main")} />
        </PanelRadioGroup>
        <Text class="text-foreground">{t("tasks.panel.tags_separated_by_commas")}</Text>
        <PanelInput accessibilityLabel={t("tasks.panel.scheduled_job_tags")} value={tags()} onChange={({ value }) => tags.set(value)} disabled={locked()} />
        <PanelCheck label={t("tasks.panel.enabled")} checked={enabled()} disabled={locked()} change={(checked) => enabled.set(checked)} />
        <PanelCheck label={t("tasks.panel.enable_failure_alert")} checked={alertEnabled()} disabled={locked()}
          change={(checked) => updateAlert(() => alertEnabled.set(checked))} />
        <If when={alertEnabled()}>
          <Text class="text-foreground">{t("tasks.panel.consecutive_failures")}</Text>
          <PanelInput accessibilityLabel={t("tasks.panel.failure_threshold")} value={alertThreshold()} disabled={locked()}
            onChange={({ value }) => updateAlert(() => alertThreshold.set(value))} />
          <Text class="text-foreground">{t("tasks.panel.cooldown_in_milliseconds")}</Text>
          <PanelInput accessibilityLabel={t("tasks.panel.failure_alert_cooldown")} value={alertCooldown()} disabled={locked()}
            onChange={({ value }) => updateAlert(() => alertCooldown.set(value))} />
          <PanelRadioGroup label={t("tasks.panel.failure_alert_target")} axis={null} class="flex-row flex-wrap gap-2">
            <Each of={["Gateway", "Webhook", "Memory"] as const} key={(target) => target}>
              {(target) => <PanelRadio label={target()} accessibilityLabel={t("tasks.panel.alert_via_target", { target: String(target()) })} checked={alertKind() === target()}
                disabled={locked()} choose={() => updateAlert(() => alertKind.set(target()))} />}
            </Each>
          </PanelRadioGroup>
          <If when={alertKind() === "Gateway"}>
            <Text class="text-foreground">{t("tasks.panel.channel")}</Text>
            <PanelInput accessibilityLabel={t("tasks.panel.failure_alert_channel")} value={alertChannel()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertChannel.set(value))} />
            <Text class="text-foreground">{t("tasks.panel.conversation")}</Text>
            <PanelInput accessibilityLabel={t("tasks.panel.failure_alert_conversation")} value={alertConversation()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertConversation.set(value))} />
          </If>
          <If when={alertKind() === "Webhook"}>
            <Text class="text-foreground">{t("tasks.panel.webhook_url")}</Text>
            <PanelInput accessibilityLabel={t("tasks.panel.failure_alert_webhook_url")} value={alertUrl()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertUrl.set(value))} />
          </If>
        </If>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        <PanelRow>
          <PanelAction onPress={() => props.onCancel(uncertain())} disabled={saving()} label={t("tasks.panel.return_to_scheduled_jobs")} />
          <PanelAction tone="primary" onPress={() => void save()} disabled={locked() || verifying()}
            label={job ? t("tasks.panel.save_job_changes") : t("tasks.panel.create_scheduled_job")} />
        </PanelRow>
      </View>
    </Scroll>
  </View>;
}
