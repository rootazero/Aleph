import { type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PANEL_DIVIDER, PanelAction, PanelEmpty, PanelMeta, PanelSection, PanelStatus } from "../ui";
import type { PanelSdk } from "../shell/sdk";
import { type Job, readScheduledJobs, readScheduledRuns, runMarker, type ScheduledRun, scheduledJobError } from "./ScheduledJobs";

const JOB_LIMIT = 8;
const RUN_LIMIT = 12;
const CELLS = Array.from({ length: RUN_LIMIT }, (_, index) => index);
type History = { kind: "loading" } | { kind: "ready"; runs: ScheduledRun[] } | { kind: "failed"; error: unknown };
type Trend = { job: Job; history: History };

export function DashboardScheduledActivity(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const statusLabel = (run: ScheduledRun) => runMarker(run.status).label(t);
  const rows = signal<Trend[] | null>(null);
  const failure = signal<{ error: unknown } | null>(null);
  const expanded = signal<string | null>(null);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const current = () => mounted && sdk.active();

  async function load() {
    let jobs: Job[];
    try {
      jobs = (await readScheduledJobs(sdk)).slice(0, JOB_LIMIT);
    } catch (error) {
      if (current()) failure.set({ error });
      return;
    }
    if (!current()) return;
    rows.set(jobs.map((job) => ({ job, history: { kind: "loading" } })));
    for (const job of jobs) {
      if (!current()) return;
      const history = await readScheduledRuns(sdk, job.id, RUN_LIMIT).then<History, History>(
        (runs) => ({ kind: "ready", runs: runs.slice(0, RUN_LIMIT).sort((left, right) => left.started_at - right.started_at) }),
        (error) => ({ kind: "failed", error }),
      );
      if (current()) rows.update((entries) => entries?.map((entry) => entry.job.id === job.id ? { job, history } : entry) ?? null);
    }
  }

  void load();
  return <PanelSection>
    <Text class="text-sm font-semibold text-foreground">{t("tasks.panel.scheduled_activity")}</Text>
    <If when={failure()}>{(problem) => <PanelStatus error
      message={t(scheduledJobError(problem().error, { key: "tasks.panel.could_not_load_scheduled_activity", args: undefined }))} />}</If>
    <If when={!failure() && rows() === null}>
      <PanelStatus message={t("tasks.panel.loading_scheduled_activity")} />
    </If>
    <If when={rows()?.length === 0}><PanelEmpty text={t("tasks.panel.no_scheduled_jobs")} /></If>
    <Each of={rows() ?? []} key={(row) => row.job.id}>{(row) => {
      const title = () => {
        const { name, enabled, parked } = row().job;
        if (parked) return `${name} · ${t("tasks.panel.parked")}`;
        if (enabled === true) return `${name} · ${t("tasks.panel.enabled")}`;
        if (enabled === false) return `${name} · ${t("tasks.panel.disabled")}`;
        return name;
      };
      const failures = () => row().job.consecutive_errors ?? 0;
      const runs = () => {
        const history = row().history;
        return history.kind === "ready" ? history.runs : [];
      };
      const trendLabel = () => t("tasks.panel.name_oldest_to_newest_runs", { name: String(row().job.name), runs: String(runs().map(statusLabel).join(t("tasks.panel.separator"))) });
      const historyNotice = () => {
        const history = row().history;
        if (history.kind === "loading") return t("tasks.panel.loading_run_history");
        if (history.kind === "failed") return t(scheduledJobError(history.error, { key: "tasks.panel.history_unavailable", args: undefined }));
        if (!history.runs.length) return t("tasks.panel.no_recent_runs");
        return null;
      };
      return <View class={`gap-2 border-t ${PANEL_DIVIDER} py-2`}>
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="min-w-0 gap-0.5">
            <Text class="text-sm font-medium text-foreground">{title()}</Text>
            <If when={failures() > 0}>
              <Text class="text-xs text-destructive">{t("tasks.panel.consecutive_failure_count", { count: failures() })}</Text>
            </If>
          </View>
          <If when={historyNotice()} else={<PanelAction tone="quiet" accessibilityLabel={trendLabel()}
            onPress={() => expanded.set(expanded() === row().job.id ? null : row().job.id)}>
            <View class="flex-row items-center gap-0.5" accessibilityElementsHidden>
              <Each of={CELLS} key={(cell) => cell}>{(cell) => {
                const run = () => runs()[cell() - (RUN_LIMIT - runs().length)];
                const background = () => {
                  const entry = run();
                  return entry ? runMarker(entry.status).background : "bg-muted";
                };
                return <View class={`h-3 w-1.5 rounded-sm ${background()}`} />;
              }}</Each>
            </View>
          </PanelAction>}>{(message) => <PanelStatus message={message()} />}</If>
        </View>
        <If when={expanded() === row().job.id}>
          <Each of={runs()} key={(run) => run.id}>{(run) => <View class="flex-row flex-wrap items-baseline gap-2 px-1">
            <Text class={`text-sm ${runMarker(run().status).color}`}>{statusLabel(run())}</Text>
            <PanelMeta numeric>{new Date(run().started_at).toLocaleString(t.locale())}</PanelMeta>
            <If when={run().duration_ms != null}><Text class="text-sm tabular-nums text-muted-foreground">{t("tasks.panel.duration_ms", { duration: String(run().duration_ms) })}</Text></If>
            <If when={run().error}><Text class="text-sm text-destructive">{run().error}</Text></If>
          </View>}</Each>
        </If>
      </View>;
    }}</Each>
  </PanelSection>;
}
