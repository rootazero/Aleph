import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_CONTROL } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ScheduledJobEditor } from "./ScheduledJobEditor";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { watchScheduledChanges } from "./watchScheduledChanges";

export type Schedule =
  | { kind: "cron"; expr: string; tz?: string | null; stagger_ms?: number | null }
  | { kind: "every"; every_ms: number; anchor_ms?: number | null }
  | { kind: "at"; at: number; delete_after_run?: boolean };

export type Job = {
  id: string;
  name: string;
  agent_id: string;
  source_channel_id?: string | null;
  enabled: boolean;
  parked: boolean;
  schedule_kind: Schedule | null;
  timezone?: string | null;
  prompt: string;
  session_target: string;
  tags?: string[];
  next_run_at?: number | null;
  last_run_at?: number | null;
  running_at_ms?: number | null;
  consecutive_errors?: number | null;
  last_delivery_status?: string | null;
  failure_alert?: FailureAlert | null;
};

export type FailureAlertTarget =
  | { kind: "Gateway"; channel: string; chat_id: string; format?: string | null }
  | { kind: "Webhook"; url: string; method?: string | null; headers?: Record<string, string> | null }
  | { kind: "Memory"; tags?: string[]; importance?: number | null };

export type FailureAlert = {
  after: number;
  cooldown_ms: number;
  target: FailureAlertTarget;
};

type JobChange = { kind: "toggle"; enabled: boolean } | { kind: "run" } | { kind: "delete" };

export type ScheduledRun = {
  id: string;
  status: string;
  started_at: number;
  duration_ms?: number | null;
  delivery_status?: string | null;
  error?: string | null;
};

function dateLabel(value: number): string {
  return new Date(value).toLocaleString();
}

export function runMarker(status: string): { symbol: string; color: string; background: string; chinese: string } {
  switch (status.toLowerCase()) {
    case "success": case "ok": case "completed":
      return { symbol: "✓", color: "text-primary", background: "bg-primary", chinese: "成功" };
    case "failed": case "error":
      return { symbol: "×", color: "text-destructive", background: "bg-destructive", chinese: "失败" };
    case "running":
      return { symbol: "◐", color: "text-foreground", background: "bg-foreground", chinese: "运行中" };
    case "skipped": case "missed":
      return { symbol: "–", color: "text-muted-foreground", background: "bg-muted-foreground", chinese: "已跳过" };
    default:
      return { symbol: "?", color: "text-muted-foreground", background: "bg-muted-foreground", chinese: status };
  }
}

function RunTimeline(props: { runs: ScheduledRun[] }) {
  return <View class="flex-row flex-wrap gap-1" accessibilityLabel="Recent run timeline">
    <Each of={props.runs.slice(0, 12).reverse()} key={(run) => run.id}>{(run) => <View class="rounded border border-border px-2 py-1">
      <Text class={runMarker(run().status).color} accessibilityLabel={`${dateLabel(run().started_at)} · ${run().status}`}>
        {runMarker(run().status).symbol}
      </Text>
    </View>}</Each>
  </View>;
}

function scheduleLabel(value: Schedule | null): string {
  if (value?.kind === "cron") return value.expr;
  if (value?.kind === "every") return `Every ${value.every_ms / 1000} seconds`;
  if (value?.kind === "at") return `Once · ${dateLabel(value.at)}`;
  return "Schedule unavailable";
}

function deliveryLabel(status: string): string {
  switch (status) {
    case "delivered":
    case "Delivered": return "Delivered";
    case "not_delivered":
    case "notdelivered":
    case "NotDelivered": return "Not delivered";
    case "not_requested":
    case "notrequested":
    case "NotRequested": return "Not requested";
    default: return status;
  }
}

export async function readScheduledJobs(sdk: PanelSdk): Promise<Job[]> {
  const result = await sdk.invoke("cron.list") as { jobs?: Job[] } | null;
  if (!Array.isArray(result?.jobs)) throw new Error("Missing scheduled job inventory");
  return result.jobs;
}

export async function readScheduledRuns(sdk: PanelSdk, jobId: string, limit = 20): Promise<ScheduledRun[]> {
  const result = await sdk.invoke("cron.runs", { job_id: jobId, limit }) as { runs?: ScheduledRun[] } | null;
  if (!Array.isArray(result?.runs)) throw new Error("Missing scheduled job history");
  return result.runs;
}

export function scheduledJobError(error: unknown, fallback: string, chinese = false): string {
  if (error instanceof RpcError && error.code === -32000) return chinese ? "计划任务需要管理员权限。" : "Scheduled jobs require administrator permission.";
  if (error instanceof RpcError && error.code === -32601) return chinese ? "此 Gateway 不支持计划任务。" : "Scheduled jobs are unavailable on this Gateway.";
  return fallback;
}

export function ScheduledJobs(props: { sdk: PanelSdk; initialAgentId?: () => string | null; chinese?: () => boolean }) {
  const { sdk } = props;
  const jobs = signal<Job[] | null>(null);
  const selected = signal<Job | null>(null);
  const runs = signal<ScheduledRun[] | null>(null);
  const loading = signal(false);
  const inventoryLoading = signal(false);
  const saving = signal(false);
  const editor = signal<{ job: Job | null; initialAgentId?: string } | null>(null);
  // An agent link lands in the new editor itself; later editors start clean.
  const landingAgent = props.initialAgentId?.() ?? null;
  const detailOpen = signal(landingAgent !== null);
  if (landingAgent !== null) editor.set({ job: null, initialAgentId: landingAgent });
  const openNewEditor = () => {
    detailOpen.set(true);
    editor.set({ job: null });
  };
  const confirmingDelete = signal(false);
  const notice = signal<string | null>(null);
  const error = signal<string | null>(null);
  let version = 0;
  cleanup(() => { version += 1; });

  const flushChanges = watchScheduledChanges(sdk, "cron.job.changed",
    () => loading() || saving() || !!editor(), () => void load(selected(), true));

  async function load(job: Job | null, refreshInventory = false) {
    if (saving()) return;
    const request = ++version;
    const current = () => request === version && sdk.active();
    selected.set(job);
    if (!refreshInventory) {
      confirmingDelete.set(false);
      notice.set(null);
      runs.set(null);
    }
    loading.set(true);
    error.set(null);
    let readingInventory = refreshInventory || !job;
    inventoryLoading.set(readingInventory);
    try {
      if (readingInventory) {
        const inventory = await readScheduledJobs(sdk);
        if (!current()) return;
        jobs.set(inventory);
        inventoryLoading.set(false);
        const jobId = job?.id;
        job = inventory.find((row) => row.id === jobId) ?? null;
        selected.set(job);
        if (!job) {
          confirmingDelete.set(false);
          detailOpen.set(false);
          runs.set(null);
        }
      }
      if (job) {
        readingInventory = false;
        const history = await readScheduledRuns(sdk, job.id);
        if (!current()) return;
        runs.set(history);
      }
    } catch (failure) {
      if (!current()) return;
      runs.set(null);
      if (readingInventory || (failure instanceof RpcError && failure.code === -32000)) {
        jobs.set(null);
        selected.set(null);
        confirmingDelete.set(false);
        detailOpen.set(false);
      }
      error.set(scheduledJobError(failure, readingInventory ? "Could not load scheduled jobs." : "Could not load run history."));
    } finally {
      if (current()) {
        loading.set(false);
        inventoryLoading.set(false);
      }
      flushChanges();
    }
  }

  async function changeJob(job: Job, change: JobChange) {
    if (saving() || loading() || !sdk.active() || selected()?.id !== job.id) return;
    const request = ++version;
    const current = () => request === version && sdk.active();
    const params = change.kind === "toggle"
      ? { job_id: job.id, enabled: change.enabled } : { job_id: job.id };
    confirmingDelete.set(false);
    notice.set(null);
    saving.set(true);
    error.set(null);
    let acknowledged = false;
    try {
      const result = await sdk.invoke(`cron.${change.kind}`, params) as {
        job_id?: string;
        enabled?: boolean;
        triggered?: string;
        status?: string;
        deleted?: string;
      } | null;
      if (!current()) return;
      acknowledged = change.kind === "toggle" ? result?.job_id === job.id && result.enabled === change.enabled
        : change.kind === "run" ? result?.triggered === job.id && result.status === "queued"
        : result?.deleted === job.id;
      if (acknowledged) {
        notice.set(change.kind === "run" ? "Run queued. Check Recent runs for its result."
          : change.kind === "delete" ? "Scheduled job deleted."
          : change.enabled ? "Scheduled job enabled." : "Scheduled job disabled.");
      }
      const inventory = await readScheduledJobs(sdk);
      if (!current()) return;
      const updated = inventory.find((row) => row.id === job.id) ?? null;
      jobs.set(inventory);
      selected.set(updated);
      if (!updated) {
        runs.set(null);
        detailOpen.set(false);
      }
      if (!acknowledged || (change.kind === "toggle" && updated?.enabled !== change.enabled) || (change.kind === "delete" && !!updated)) {
        notice.set(null);
        error.set(change.kind === "toggle" ? "The requested job status could not be confirmed."
          : change.kind === "run" ? "The run request could not be confirmed." : "Job deletion could not be confirmed.");
      }
    } catch (failure) {
      if (!current()) return;
      jobs.set(null);
      selected.set(null);
      runs.set(null);
      detailOpen.set(false);
      error.set(scheduledJobError(failure, acknowledged ? "Could not read back the job. Refresh scheduled jobs."
        : "The operation could not be confirmed. Refresh the list before trying again."));
    } finally {
      if (current()) saving.set(false);
      flushChanges();
    }
  }

  void load(null);
  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen()} chinese={props.chinese?.()} editing={!!editor()}
      onBack={() => { confirmingDelete.set(false); detailOpen.set(false); }}
      feedback={<If when={loading() || error() || notice()}><View class="gap-1 px-4 py-2">
        <If when={loading()}><Text class="text-muted-foreground">Checking scheduled jobs…</Text></If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <If when={notice()}><Text class="text-foreground">{notice()}</Text></If>
      </View></If>}
      list={<View class="gap-2 p-3">
        <Text class="font-semibold text-foreground">Scheduled jobs</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} onPress={() => void load(selected(), true)} disabled={loading() || saving() || !!editor()}>
            <Text>Refresh scheduled jobs</Text>
          </Button>
          <If when={jobs() != null}>
            <Button class={PANEL_CONTROL} onPress={openNewEditor} disabled={loading() || saving() || !!editor()}>
              <Text>New scheduled job</Text>
            </Button>
          </If>
        </View>
        <If when={jobs()?.length === 0}><Text class="text-muted-foreground">No scheduled jobs.</Text></If>
        <Each of={jobs() ?? []} key={(job) => job.id}>
          {(job) => <NavigationRow label={`Open scheduled job ${job().name}`} selected={selected()?.id === job().id}
            disabled={inventoryLoading() || saving() || !!editor()} onPress={() => {
              detailOpen.set(true);
              if (selected()?.id !== job().id || error() || runs() === null) void load(job());
            }}>
            <Text class="min-w-0 flex-1 text-sm">{job().name} · {job().parked ? "Parked" : job().enabled ? "Enabled" : "Disabled"}</Text>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<If when={editor()} else={<Scroll class="min-h-0 flex-1" scrollbar>
        <If when={selected()} else={<Text class="p-4 text-muted-foreground">Select a scheduled job.</Text>}>
          {(job) => <View class="gap-2 p-4">
            <Text class="font-semibold text-foreground">{job().name}</Text>
            <Text class="text-foreground">Job status · {job().parked ? "Parked" : job().enabled ? "Enabled" : "Disabled"}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => editor.set({ job: job() })} disabled={loading() || saving() || confirmingDelete()}>
                <Text>Edit scheduled job</Text>
              </Button>
              <Button onPress={() => void changeJob(job(), { kind: "toggle", enabled: !job().enabled })} disabled={loading() || saving() || confirmingDelete()}>
                <Text>{job().enabled ? "Disable scheduled job" : "Enable scheduled job"}</Text>
              </Button>
              <Button onPress={() => void changeJob(job(), { kind: "run" })} disabled={!job().enabled || job().running_at_ms != null || loading() || saving() || confirmingDelete()}>
                <Text>Run scheduled job now</Text>
              </Button>
              <Button onPress={() => confirmingDelete.set(true)} disabled={loading() || saving() || confirmingDelete()}>
                <Text>Delete scheduled job</Text>
              </Button>
            </View>
            <If when={confirmingDelete()}>
              <Text class="text-foreground">Delete {job().name}?</Text>
              <View class="flex-row flex-wrap gap-2">
                <Button onPress={() => confirmingDelete.set(false)}><Text>Cancel deletion</Text></Button>
                <Button onPress={() => void changeJob(job(), { kind: "delete" })}><Text>Confirm job deletion</Text></Button>
              </View>
            </If>
            <Text class="text-foreground">Schedule · {scheduleLabel(job().schedule_kind)} {job().timezone ?? ""}</Text>
            <Text class="text-foreground">Agent · {job().agent_id}</Text>
            <Text class="text-foreground">Session · {job().session_target}</Text>
            <If when={job().next_run_at}>{(value) => <Text class="text-foreground">Next run · {dateLabel(value())}</Text>}</If>
            <If when={job().last_run_at}>{(value) => <Text class="text-foreground">Last run · {dateLabel(value())}</Text>}</If>
            <If when={job().running_at_ms}><Text class="text-foreground">Running</Text></If>
            <If when={(job().consecutive_errors ?? 0) > 0}>
              <Text class="text-destructive">Consecutive failures · {job().consecutive_errors}</Text>
            </If>
            <If when={job().last_delivery_status}>{(status) =>
              <Text class="text-foreground">Last delivery · {deliveryLabel(status())}</Text>}
            </If>
            <If when={job().failure_alert}>{(alert) => <View class="gap-1">
              <Text class="text-foreground">Failure alert · After {alert().after} consecutive {alert().after === 1 ? "failure" : "failures"}</Text>
              <Text class="text-muted-foreground">Cooldown · {alert().cooldown_ms / 1000} seconds</Text>
              <Text class="text-muted-foreground">Alert target · {alert().target.kind}</Text>
            </View>}</If>
            <Text class="text-muted-foreground">{job().prompt}</Text>
            <Text class="font-semibold text-foreground">Recent runs</Text>
            <If when={(runs()?.length ?? 0) > 0}><RunTimeline runs={runs() ?? []} /></If>
            <If when={runs()?.length === 0}><Text class="text-muted-foreground">No recorded runs.</Text></If>
            <Each of={runs() ?? []} key={(run) => run.id}>
              {(run) => <View class="gap-1 rounded-md border border-border p-3">
                <Text class="text-foreground">{dateLabel(run().started_at)} · {run().status}</Text>
                <If when={run().duration_ms != null}><Text class="text-muted-foreground">{run().duration_ms} ms</Text></If>
                <If when={run().delivery_status}>{(status) =>
                  <Text class="text-muted-foreground">Delivery · {deliveryLabel(status())}</Text>}
                </If>
                <If when={run().error}><Text class="text-destructive">{run().error}</Text></If>
              </View>}
            </Each>
          </View>}
        </If>
      </Scroll>}>
        {(view) => <ScheduledJobEditor sdk={sdk} job={view().job} initialAgentId={view().initialAgentId} readJobs={() => readScheduledJobs(sdk)}
          onCancel={(reload) => {
            editor.set(null);
            detailOpen.set(selected() !== null);
            if (reload) {
              jobs.set(null);
              void load(null);
            } else {
              flushChanges();
            }
          }} onRefused={(acknowledged) => {
            if (acknowledged) notice.set("Scheduled job save accepted by the Gateway.");
            jobs.set(null);
            selected.set(null);
            runs.set(null);
            detailOpen.set(false);
            error.set("Scheduled jobs require administrator permission.");
            editor.set(null);
          }} onSave={(inventory) => {
            jobs.set(inventory);
            selected.set(null);
            runs.set(null);
            detailOpen.set(false);
            notice.set(view().job ? "Scheduled job updated." : "Scheduled job created.");
            error.set(null);
            editor.set(null);
            flushChanges();
          }} />}
      </If>} />
  );
}
