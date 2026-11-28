import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Checkbox, Input, Radio, RadioGroup } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";
import type { Job, Schedule } from "./ScheduledJobs";

const SCHEDULES = [
  { kind: "cron", label: "Cron expression" },
  { kind: "every", label: "Interval" },
  { kind: "at", label: "One time" },
] as const;

type ScheduleKind = Schedule["kind"];
type Fields = Partial<Pick<Job, "name" | "agent_id" | "prompt" | "enabled" | "tags" | "session_target" | "schedule_kind">>;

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

export function ScheduledJobEditor(props: {
  sdk: PanelSdk;
  job: Job | null;
  readJobs: () => Promise<Job[]>;
  onCancel: (reload: boolean) => void;
  onRefused: () => void;
  onSave: (jobs: Job[]) => void;
}) {
  const { job, sdk } = props;
  const schedule = job?.schedule_kind;
  const name = signal(job?.name ?? "");
  const agentId = signal(job?.agent_id ?? "main");
  const prompt = signal(job?.prompt ?? "");
  const enabled = signal(job?.enabled ?? false);
  const sessionTarget = signal(job?.session_target ?? "isolated");
  const tags = signal(job?.tags?.join(", ") ?? "");
  const kind = signal<ScheduleKind>(schedule?.kind ?? "cron");
  const value = signal(scheduleValue(schedule));
  const timezone = signal(schedule?.kind === "cron" ? schedule.tz ?? job?.timezone ?? "" : "");
  const stagger = signal(schedule?.kind === "cron" && schedule.stagger_ms != null ? String(schedule.stagger_ms) : "");
  const anchor = signal(schedule?.kind === "every" && schedule.anchor_ms != null ? String(schedule.anchor_ms) : "");
  const deleteAfterRun = signal(schedule?.kind === "at" ? schedule.delete_after_run ?? false : true);
  const scheduleEdited = signal(false);
  const saving = signal(false);
  const uncertain = signal(false);
  const error = signal<string | null>(null);
  const locked = () => saving() || uncertain();
  let alive = true;
  cleanup(() => { alive = false; });

  function updateSchedule(change: () => void) {
    change();
    scheduleEdited.set(true);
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

  async function save() {
    if (locked() || !sdk.active()) return;
    error.set(null);
    const fields: Fields = {};
    try {
      if (!name().trim() || !agentId().trim()) throw new Error("Enter a job name and Agent ID.");
      if (!job || name() !== job.name) fields.name = name().trim();
      if (!job || agentId() !== job.agent_id) fields.agent_id = agentId().trim();
      if (!job || prompt() !== job.prompt) fields.prompt = prompt();
      if (!job || enabled() !== job.enabled) fields.enabled = enabled();
      if (!job || sessionTarget() !== job.session_target) fields.session_target = sessionTarget();
      if (!job || tags() !== (job.tags?.join(", ") ?? "")) fields.tags = tags().split(",").map((tag) => tag.trim()).filter(Boolean);
      if (!job || scheduleEdited()) fields.schedule_kind = buildSchedule();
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
      accepted = true;
      const id = result?.job?.id;
      const inventory = await props.readJobs();
      if (!current()) return;
      const saved = inventory.find((candidate) => candidate.id === id);
      if (!id || (job && id !== job.id) || !saved ||
          Object.keys(fields).some((key) => {
            const field = key as keyof Fields;
            if (field === "schedule_kind") return !sameSchedule(saved.schedule_kind, fields.schedule_kind ?? null);
            if (field === "tags") return JSON.stringify(saved.tags ?? []) !== JSON.stringify(fields.tags);
            return saved[field] !== fields[field];
          })) {
        uncertain.set(true);
        error.set("The changes could not be confirmed. Return to the list and refresh before retrying.");
        return;
      }
      props.onSave(inventory);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === -32000) {
        props.onRefused();
      } else if (!accepted && failure instanceof RpcError && failure.code === -32602) {
        error.set(failure.message);
      } else {
        uncertain.set(true);
        error.set("The save could not be confirmed. Return to the list and refresh before retrying.");
      }
    } finally {
      if (current()) saving.set(false);
    }
  }

  return <View class="flex-1 gap-3 p-4">
    <Text class="font-semibold text-foreground">{job ? "Edit scheduled job" : "New scheduled job"}</Text>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
        <Text class="text-foreground">Job name</Text>
        <Input accessibilityLabel="Job name" value={name()} onChange={({ value }) => name.set(value)} disabled={locked()} />
        <Text class="text-foreground">Agent ID</Text>
        <Input accessibilityLabel="Scheduled job Agent ID" value={agentId()} onChange={({ value }) => agentId.set(value)} disabled={locked()} />
        <Text class="text-foreground">Prompt</Text>
        <Input accessibilityLabel="Scheduled job prompt" multiline value={prompt()} onChange={({ value }) => prompt.set(value)} disabled={locked()} />
        <Text class="text-foreground">Schedule</Text>
        <RadioGroup accessibilityLabel="Schedule kind" class="flex-row flex-wrap gap-2">
          <Each of={SCHEDULES} key={(option) => option.kind}>
            {(option) => <Radio checked={kind() === option().kind} accessibilityLabel={option().label} disabled={locked()} onChange={({ checked }) => {
              if (checked && kind() !== option().kind) updateSchedule(() => {
                kind.set(option().kind);
                value.set(option().kind === schedule?.kind ? scheduleValue(schedule) : "");
              });
            }}><Text>{option().label}</Text></Radio>}
          </Each>
        </RadioGroup>
        <Text class="text-muted-foreground">{kind() === "cron" ? "Six-field cron expression, including seconds"
          : kind() === "every" ? "Interval in milliseconds" : "Date and time with a zone, such as 2030-01-12T09:30:00Z"}</Text>
        <Input accessibilityLabel="Schedule value" value={value()} onChange={({ value: next }) => updateSchedule(() => value.set(next))} disabled={locked()} />
        <If when={kind() === "cron"}>
          <Text class="text-foreground">Time zone</Text>
          <Input accessibilityLabel="Cron time zone" value={timezone()} onChange={({ value }) => updateSchedule(() => timezone.set(value))} disabled={locked()} />
          <Text class="text-foreground">Stagger in milliseconds</Text>
          <Input accessibilityLabel="Cron stagger" value={stagger()} onChange={({ value }) => updateSchedule(() => stagger.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "every"}>
          <Text class="text-foreground">Anchor timestamp in epoch milliseconds</Text>
          <Input accessibilityLabel="Interval anchor" value={anchor()} onChange={({ value }) => updateSchedule(() => anchor.set(value))} disabled={locked()} />
        </If>
        <If when={kind() === "at"}>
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
        <Input accessibilityLabel="Scheduled job tags" value={tags()} onChange={({ value }) => tags.set(value)} disabled={locked()} />
        <Checkbox checked={enabled()} onChange={({ checked }) => enabled.set(checked)} disabled={locked()}><Text>Enabled</Text></Checkbox>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={() => props.onCancel(uncertain())} disabled={saving()}><Text>Return to scheduled jobs</Text></Button>
          <Button onPress={() => void save()} disabled={locked()}><Text>{job ? "Save job changes" : "Create scheduled job"}</Text></Button>
        </View>
      </View>
    </Scroll>
  </View>;
}
