import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Checkbox, DatePicker, Radio, RadioGroup } from "nsh/base";
import { PanelInput } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
import { type PanelSdk, RpcError } from "../shell/sdk";
import type { FailureAlert, FailureAlertTarget, Job, Schedule } from "./ScheduledJobs";

const SCHEDULES = [
  { kind: "cron", label: "Cron expression", chinese: "Cron 表达式" },
  { kind: "every", label: "Interval", chinese: "固定间隔" },
  { kind: "at", label: "One time", chinese: "一次性" },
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

function milliseconds(value: string, minimum: number): number {
  const number = Number(value);
  if (!/^-?\d+$/.test(value) || !Number.isSafeInteger(number) || number < minimum) {
    throw new Error("Use whole milliseconds for the interval, anchor, or stagger.");
  }
  return number;
}

function timestamp(value: string): number {
  const match = /^(\d{4}-\d\d-\d\dT\d\d:\d\d)(?::(\d\d)(\.\d{1,3})?)?(Z|([+-])(\d\d):(\d\d))$/.exec(value);
  if (match) {
    const date = Date.parse(value);
    const hours = Number(match[6] ?? 0);
    const minutes = Number(match[7] ?? 0);
    const offset = (hours * 60 + minutes) * 60000 * (match[5] === "-" ? -1 : 1);
    if (Number.isFinite(date) && hours < 24 && minutes < 60 &&
        new Date(date + offset).toISOString().startsWith(`${match[1]}:${match[2] ?? "00"}.`)) return date;
  }
  throw new Error("Enter a date and time with a zone, such as 2030-01-12T09:30:00Z.");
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
  chinese?: () => boolean;
  draft?: ScheduledJobDraft;
  // An agent handed over by a landing intent; it is never trusted without Core verification.
  initialAgentId?: string;
  readJobs: () => Promise<Job[]>;
  onCancel: (reload: boolean) => void;
  onRefused: (acknowledged: boolean) => void;
  onSave: (jobs: Job[], saved: Job) => void;
}) {
  const { job, sdk, draft } = props;
  const t = (english: string, chinese: string) => props.chinese?.() ? chinese : english;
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
  const error = signal<string | null>(null);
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
      else if (initialAgent) error.set(`Agent ${initialAgent} is no longer in the Core roster. Enter an Agent ID.`);
    } catch {
      if (initialAgent && alive && sdk.active()) {
        error.set(`Agent ${initialAgent} could not be verified. Enter an Agent ID.`);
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
      return new Date(timestamp(value().trim())).toISOString().slice(0, 19);
    } catch {
      return null;
    }
  }

  function buildSchedule(): Schedule {
    const text = value().trim();
    if (!text) throw new Error("Enter a schedule.");
    switch (kind()) {
      case "cron": return { kind: "cron", expr: text, tz: timezone().trim() || null,
        stagger_ms: stagger().trim() === "" ? null : milliseconds(stagger().trim(), 0) };
      case "every": return { kind: "every", every_ms: milliseconds(text, 1),
        anchor_ms: anchor().trim() === "" ? null : milliseconds(anchor().trim(), Number.MIN_SAFE_INTEGER) };
      case "at": return { kind: "at", at: timestamp(text), delete_after_run: deleteAfterRun() };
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
      throw new Error("Enter a positive whole number for the failure threshold.");
    }
    if (!/^\d+$/.test(alertCooldown()) || !Number.isSafeInteger(cooldown)) {
      throw new Error("Enter the cooldown in whole milliseconds.");
    }
    let target: FailureAlertTarget;
    const previous = originalAlert?.target;
    switch (alertKind()) {
      case "Gateway": {
        const channel = alertChannel().trim();
        const chatId = alertConversation().trim();
        if (!channel || !chatId) throw new Error("Enter the alert channel and conversation.");
        target = { ...(previous?.kind === "Gateway" ? previous : {}), kind: "Gateway", channel, chat_id: chatId };
        break;
      }
      case "Webhook": {
        const url = alertUrl().trim();
        if (!url) throw new Error("Enter the alert webhook URL.");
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
    error.set(null);
    const fields: Fields = {};
    try {
      if (!name().trim() || !agentId().trim()) throw new Error("Enter a job name and Agent ID.");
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
      if (failure instanceof Error) error.set(failure.message);
      return;
    }
    if (job && Object.keys(fields).length === 0) {
      error.set("Change a field before saving.");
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
        error.set("The save could not be confirmed. Return to the list and refresh before retrying.");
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
        error.set("The changes could not be confirmed. Return to the list and refresh before retrying.");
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
        error.set(accepted ? "The Gateway accepted the save. Return to the list to refresh the job."
          : "The save could not be confirmed. Return to the list and refresh before retrying.");
      }
    } finally {
      if (current()) saving.set(false);
    }
  }

  return <View class="flex-1 gap-3 p-4">
    <Text class="font-semibold text-foreground">{job ? t("Edit scheduled job", "编辑计划任务") : t("New scheduled job", "新建计划任务")}</Text>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
        <Text class="text-foreground">{t("Job name", "任务名称")}</Text>
        <PanelInput accessibilityLabel={t("Job name", "任务名称")} value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
        <Text class="text-foreground">Agent ID</Text>
        <PanelInput accessibilityLabel={t("Scheduled job Agent ID", "计划任务 Agent ID")} value={agentId()} onChange={({ value }) => agentId.set(value)} disabled={locked() || verifying()} />
        <If when={roster().length > 0}>
          <SettingsSelect label={t("Choose scheduled job Agent", "选择计划任务 Agent")} placeholder={t("Choose an Agent from the Core roster", "从 Core 列表选择 Agent")}
            value={agentId()} items={roster()} disabled={locked() || verifying()}
            onChange={(id) => { if (id) agentId.set(id); }} />
        </If>
        <If when={job}>
          <Text class="text-muted-foreground">{t("Source channel", "来源频道")} · {job?.source_channel_id || t("None", "无")}</Text>
        </If>
        <Text class="text-foreground">{t("Prompt", "提示词")}</Text>
        <PanelInput accessibilityLabel={t("Scheduled job prompt", "计划任务提示词")} multiline value={prompt()} onChange={({ value }) => prompt.set(value)} disabled={locked()} />
        <Text class="text-foreground">{t("Schedule", "调度计划")}</Text>
        <RadioGroup accessibilityLabel={t("Schedule kind", "调度类型")} class="flex-row flex-wrap gap-2">
          <Each of={SCHEDULES} key={(option) => option.kind}>
            {(option) => <Radio checked={kind() === option().kind} accessibilityLabel={t(option().label, option().chinese)} disabled={locked()} onChange={({ checked }) => {
              if (checked && kind() !== option().kind) updateSchedule(() => {
                kind.set(option().kind);
                value.set(option().kind === schedule?.kind ? scheduleValue(schedule) : "");
              });
            }}><Text>{t(option().label, option().chinese)}</Text></Radio>}
          </Each>
        </RadioGroup>
        <Text class="text-muted-foreground">{kind() === "cron" ? t("Six-field cron expression, including seconds", "六字段 Cron 表达式，包含秒")
          : kind() === "every" ? t("Interval in milliseconds", "间隔（毫秒）") : t("Date and time with a zone, such as 2030-01-12T09:30:00Z", "带时区的日期与时间，例如 2030-01-12T09:30:00Z")}</Text>
        <PanelInput accessibilityLabel={t("Schedule value", "调度值")} value={value()} onChange={({ value: next }) => updateSchedule(() => value.set(next))} disabled={locked()} />
        <If when={kind() === "cron"}>
          <Text class="text-foreground">{t("Time zone", "时区")}</Text>
          <PanelInput accessibilityLabel={t("Cron time zone", "Cron 时区")} placeholder="UTC" value={timezone()} onChange={({ value }) => updateSchedule(() => timezone.set(value))} disabled={locked()} />
          <Text class="text-foreground">Stagger in milliseconds</Text>
          <PanelInput accessibilityLabel="Cron stagger" value={stagger()} onChange={({ value }) => updateSchedule(() => stagger.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "every"}>
          <Text class="text-foreground">Anchor timestamp in epoch milliseconds</Text>
          <PanelInput accessibilityLabel="Interval anchor" value={anchor()} onChange={({ value }) => updateSchedule(() => anchor.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "at"}>
          <DatePicker disabled={locked()} value={pickerValue()} timePrecision="second" hourCycle="h23"
            accessibilityLabel={t("Choose one-time date and time (UTC)", "选择一次性任务的日期与时间（UTC）")}
            timeAccessibilityLabel={t("One-time run time (UTC)", "一次性任务运行时间（UTC）")}
            onChange={({ value: next }) => {
              if (typeof next === "string" && next.includes("T")) updateSchedule(() => value.set(`${next}Z`));
            }}
            popupClass="rounded-lg border border-border bg-popover p-3 text-popover-foreground shadow-md"
            headerClass="flex-row items-center justify-between" rowClass="flex-row justify-between"
            itemClass="h-8 min-w-8 items-center justify-center rounded-md text-sm selected:bg-primary selected:text-primary-foreground disabled:opacity-50"
            timeClass="mt-2 flex-row items-center gap-2" timeLabel={<Text>UTC</Text>}
            timeFieldClass="flex-row rounded-md border border-input px-2 py-1" segmentClass="text-sm tabular-nums focus:bg-accent"
            trigger={<View class="rounded-md border border-input px-3 py-2"><Text>
              {pickerValue()?.replace("T", " ") ?? t("Choose date and time", "选择日期与时间")} UTC
            </Text></View>} />
          <Checkbox checked={deleteAfterRun()} onChange={({ checked }) => updateSchedule(() => deleteAfterRun.set(checked))} disabled={locked()}>
            <Text>Delete after the run</Text>
          </Checkbox>
        </If>
        <Text class="text-foreground">Session</Text>
        <RadioGroup accessibilityLabel="Scheduled job session" class="flex-row flex-wrap gap-2">
          <Radio checked={sessionTarget() === "isolated"} onChange={({ checked }) => { if (checked) sessionTarget.set("isolated"); }} disabled={locked()}><Text>Isolated</Text></Radio>
          <Radio checked={sessionTarget() === "main"} onChange={({ checked }) => { if (checked) sessionTarget.set("main"); }} disabled={locked()}><Text>Main</Text></Radio>
        </RadioGroup>
        <Text class="text-foreground">Tags, separated by commas</Text>
        <PanelInput accessibilityLabel="Scheduled job tags" value={tags()} onChange={({ value }) => tags.set(value)} disabled={locked()} />
        <Checkbox checked={enabled()} onChange={({ checked }) => enabled.set(checked)} disabled={locked()}><Text>Enabled</Text></Checkbox>
        <Checkbox accessibilityLabel="Enable failure alert" checked={alertEnabled()} disabled={locked()}
          onChange={({ checked }) => updateAlert(() => alertEnabled.set(checked))}><Text>Enable failure alert</Text></Checkbox>
        <If when={alertEnabled()}>
          <Text class="text-foreground">Consecutive failures</Text>
          <PanelInput accessibilityLabel="Failure threshold" value={alertThreshold()} disabled={locked()}
            onChange={({ value }) => updateAlert(() => alertThreshold.set(value))} />
          <Text class="text-foreground">Cooldown in milliseconds</Text>
          <PanelInput accessibilityLabel="Failure alert cooldown" value={alertCooldown()} disabled={locked()}
            onChange={({ value }) => updateAlert(() => alertCooldown.set(value))} />
          <RadioGroup accessibilityLabel="Failure alert target" class="flex-row flex-wrap gap-2">
            <Each of={["Gateway", "Webhook", "Memory"] as const} key={(target) => target}>
              {(target) => <Radio accessibilityLabel={`Alert via ${target()}`} checked={alertKind() === target()} disabled={locked()}
                onChange={({ checked }) => { if (checked) updateAlert(() => alertKind.set(target())); }}><Text>{target()}</Text></Radio>}
            </Each>
          </RadioGroup>
          <If when={alertKind() === "Gateway"}>
            <Text class="text-foreground">Channel</Text>
            <PanelInput accessibilityLabel="Failure alert channel" value={alertChannel()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertChannel.set(value))} />
            <Text class="text-foreground">Conversation</Text>
            <PanelInput accessibilityLabel="Failure alert conversation" value={alertConversation()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertConversation.set(value))} />
          </If>
          <If when={alertKind() === "Webhook"}>
            <Text class="text-foreground">Webhook URL</Text>
            <PanelInput accessibilityLabel="Failure alert webhook URL" value={alertUrl()} disabled={locked()}
              onChange={({ value }) => updateAlert(() => alertUrl.set(value))} />
          </If>
        </If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={() => props.onCancel(uncertain())} disabled={saving()}><Text>{t("Return to scheduled jobs", "返回计划任务")}</Text></Button>
          <Button onPress={() => void save()} disabled={locked() || verifying()}><Text>{job ? t("Save job changes", "保存任务变更") : t("Create scheduled job", "创建计划任务")}</Text></Button>
        </View>
      </View>
    </Scroll>
  </View>;
}
