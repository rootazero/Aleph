import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CARD, PANEL_CONTROL, PANEL_DIVIDER } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";
import { type Job, readScheduledJobs, readScheduledRuns, runMarker, type ScheduledRun, scheduledJobError } from "./ScheduledJobs";

const JOB_LIMIT = 8;
const RUN_LIMIT = 12;
const CELLS = Array.from({ length: RUN_LIMIT }, (_, index) => index);
type History = { kind: "loading" } | { kind: "ready"; runs: ScheduledRun[] } | { kind: "failed"; error: unknown };
type Trend = { job: Job; history: History };

export function DashboardScheduledActivity(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const statusLabel = (run: ScheduledRun) => props.chinese() ? runMarker(run.status).chinese : run.status;
  const failureLabel = (error: unknown, en: string, zh: string) => scheduledJobError(error, t(en, zh), props.chinese());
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
  return <View class={`${PANEL_CARD} gap-2 p-3`}>
    <Text class="font-semibold text-foreground">{t("Scheduled activity", "定时任务活动")}</Text>
    <If when={failure()}>{(problem) => <Text class="text-destructive">
      {failureLabel(problem().error, "Could not load scheduled activity.", "无法加载定时任务活动。")}
    </Text>}</If>
    <If when={!failure() && rows() === null}>
      <Text class="text-muted-foreground">{t("Loading scheduled activity…", "正在加载定时任务活动…")}</Text>
    </If>
    <If when={rows()?.length === 0}><Text class="text-muted-foreground">{t("No scheduled jobs.", "没有定时任务。")}</Text></If>
    <Each of={rows() ?? []} key={(row) => row.job.id}>{(row) => {
      const title = () => {
        const { name, enabled, parked } = row().job;
        if (parked) return `${name} · ${t("Parked", "已挂起")}`;
        if (enabled === true) return `${name} · ${t("Enabled", "已启用")}`;
        if (enabled === false) return `${name} · ${t("Disabled", "已停用")}`;
        return name;
      };
      const failures = () => row().job.consecutive_errors ?? 0;
      const runs = () => {
        const history = row().history;
        return history.kind === "ready" ? history.runs : [];
      };
      const trendLabel = () => props.chinese()
        ? `${row().job.name}，从旧到新：${runs().map(statusLabel).join("、")}`
        : `${row().job.name}, oldest to newest: ${runs().map(statusLabel).join(", ")}`;
      const historyNotice = () => {
        const history = row().history;
        if (history.kind === "loading") return t("Loading run history…", "正在加载运行历史…");
        if (history.kind === "failed") return failureLabel(history.error, "History unavailable", "运行历史不可用");
        if (!history.runs.length) return t("No recent runs", "近期没有运行记录");
        return null;
      };
      return <View class={`gap-2 border-t ${PANEL_DIVIDER} py-2`}>
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="min-w-0 gap-0.5">
            <Text class="text-sm font-medium text-foreground">{title()}</Text>
            <If when={failures() > 0}>
              <Text class="text-xs text-destructive">{t(`${failures()} consecutive ${failures() === 1 ? "failure" : "failures"}`, `连续失败 ${failures()} 次`)}</Text>
            </If>
          </View>
          <If when={historyNotice()} else={<Button class={PANEL_CONTROL} accessibilityLabel={trendLabel()}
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
          </Button>}>{(message) => <Text class="text-sm text-muted-foreground">{message()}</Text>}</If>
        </View>
        <If when={expanded() === row().job.id}>
          <Each of={runs()} key={(run) => run.id}>{(run) => <View class="flex-row flex-wrap items-baseline gap-2 px-1">
            <Text class={`text-sm ${runMarker(run().status).color}`}>{statusLabel(run())}</Text>
            <Text class="text-sm text-muted-foreground">{new Date(run().started_at).toLocaleString(props.chinese() ? "zh-CN" : "en-US")}</Text>
            <If when={run().duration_ms != null}><Text class="text-sm text-muted-foreground">{run().duration_ms} ms</Text></If>
            <If when={run().error}><Text class="text-sm text-destructive">{run().error}</Text></If>
          </View>}</Each>
        </If>
      </View>;
    }}</Each>
  </View>;
}
