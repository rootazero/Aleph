import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CARD, PANEL_DIVIDER, PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { DashboardSection, PanelRoute, PanelSdk } from "../shell/sdk";
import { AgentTrace } from "./AgentTrace";
import { Extensions } from "./Extensions";
import { DashboardMetrics } from "./DashboardMetrics";
import { MemoryExport } from "./MemoryExport";
import { GatewayLogs } from "./GatewayLogs";
import { Runtimes } from "./Runtimes";
import { readScheduledJobs, readScheduledRuns, ScheduledJobs, scheduledJobError, type ScheduledRun } from "./ScheduledJobs";
import { SessionWakeups } from "./SessionWakeups";
import { Heartbeat } from "./Heartbeat";
import { Subagents } from "./Subagents";
import { UsageMetrics } from "./UsageMetrics";

type Health = { status?: string };
type ScheduledTrend = { id: string; name: string; runs: ScheduledRun[] | null };

function activityColor(status: string): string {
  switch (status.toLowerCase()) {
    case "success":
    case "ok":
    case "completed": return "bg-primary";
    case "failed":
    case "error": return "bg-destructive";
    default: return "bg-muted-foreground";
  }
}

function translatedRunStatus(status: string): string {
  switch (status.toLowerCase()) {
    case "success":
    case "ok":
    case "completed": return "成功";
    case "failed":
    case "error": return "失败";
    case "skipped": return "已跳过";
    default: return status;
  }
}

function ScheduledActivity(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const trends = signal<ScheduledTrend[] | null>(null);
  const failure = signal<string | null>(null);
  const { sdk } = props;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const current = () => mounted && sdk.active();

  async function load() {
    try {
      const jobs = await readScheduledJobs(sdk);
      const rows: ScheduledTrend[] = [];
      for (const job of jobs.slice(0, 8)) {
        if (!current()) return;
        // Core returns newest first. The right edge of each row shows the latest run.
        const runs = await readScheduledRuns(sdk, job.id).then((history) => history.slice().reverse(), () => null);
        rows.push({ id: job.id, name: job.name, runs });
      }
      if (current()) trends.set(rows);
    } catch (error) {
      if (current()) failure.set(scheduledJobError(error, label("无法加载定时任务活动。", "Could not load scheduled activity.")));
    }
  }

  void load();
  return <View class={`${PANEL_CARD} gap-2 p-3`}>
    <Text class="font-semibold text-foreground">{label("定时任务活动", "Scheduled activity")}</Text>
    <If when={failure()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
    <If when={!failure() && trends() === null}>
      <Text class="text-muted-foreground">{label("正在加载定时任务活动…", "Loading scheduled activity…")}</Text>
    </If>
    <If when={trends()?.length === 0}><Text class="text-muted-foreground">{label("没有定时任务。", "No scheduled jobs.")}</Text></If>
    <Each of={trends() ?? []} key={(row) => row.id}>
      {(row) => <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-sm text-foreground">{row().name}</Text>
        <If when={row().runs === null}><Text class="text-sm text-muted-foreground">{label("运行历史不可用", "History unavailable")}</Text></If>
        <If when={row().runs?.length === 0}><Text class="text-sm text-muted-foreground">{label("近期没有运行记录", "No recent runs")}</Text></If>
        <If when={row().runs?.length}>
          <View class="flex-row items-center gap-0.5" accessible
            accessibilityLabel={props.chinese()
              ? `${row().name}，从旧到新：${row().runs?.map((run) => translatedRunStatus(run.status)).join("、")}`
              : `${row().name}, oldest to newest: ${row().runs?.map((run) => run.status).join(", ")}`}>
            <Each of={row().runs ?? []} key={(run) => run.id}>
              {(run) => <View class={`h-3 w-1.5 rounded-sm ${activityColor(run().status)}`} />}
            </Each>
          </View>
        </If>
      </View>}
    </Each>
  </View>;
}

const recentActivityLabels = new Map([
  ["projects.changed", { zh: "项目已更新", en: "Project updated" }],
  ["cron.job.changed", { zh: "定时任务已更新", en: "Scheduled job updated" }],
  ["loop.wakeup.changed", { zh: "会话唤醒已更新", en: "Session wakeup updated" }],
]);

function RecentActivity(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const entries = signal<{ id: number; label: { zh: string; en: string }; time: string }[]>([]);
  let nextId = 0;
  // Use events already delivered by Core to this connection, without exposing payloads.
  cleanup(props.sdk.on("", (event) => {
    const label = recentActivityLabels.get(event.topic);
    if (!label) return;
    const entry = { id: ++nextId, label, time: new Date().toISOString().slice(11, 19) };
    entries.set([entry, ...entries().slice(0, 7)]);
  }));
  return <View class={`${PANEL_CARD} gap-2 p-3`}>
    <Text class="font-semibold text-foreground">{props.chinese() ? "最近活动" : "Recent activity"}</Text>
    <If when={entries().length === 0}>
      <Text class="text-muted-foreground">{props.chinese() ? "暂无近期活动。" : "No recent activity."}</Text>
    </If>
    <Each of={entries()} key={(entry) => entry.id}>
      {(entry) => <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-sm text-foreground">{props.chinese() ? entry().label.zh : entry().label.en}</Text>
        <Text class="text-sm text-muted-foreground">{entry().time} UTC</Text>
      </View>}
    </Each>
  </View>;
}

function Tasks(props: { sdk: PanelSdk; onClose: () => void; chinese: () => boolean; initialAgentId?: () => string | null }) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const tab = signal<"cron" | "wakeups" | "heartbeat">("cron");
  // The landing agent is consumed here, so a Cron subtab switch cannot restore it.
  let landingAgent = props.initialAgentId?.() ?? null;
  const takeLandingAgent = () => {
    const agent = landingAgent;
    landingAgent = null;
    return agent;
  };
  return (
    <View class="flex-1">
      <View class={`border-b ${PANEL_DIVIDER} px-3`}>
        <PanelTabs label={label("任务", "Tasks")} selected={tab()} select={tab.set} items={[
          { key: "cron", label: label("定时任务", "Cron") },
          { key: "wakeups", label: label("会话唤醒", "Session wakeups"), accessibilityLabel: label("会话唤醒页签", "Session wakeups tab") },
          { key: "heartbeat", label: label("心跳", "Heartbeat") },
        ]} />
      </View>
      <If when={tab() === "cron"}><ScheduledJobs sdk={props.sdk} onClose={props.onClose} initialAgentId={takeLandingAgent} /></If>
      <If when={tab() === "wakeups"}><SessionWakeups sdk={props.sdk} onClose={props.onClose} /></If>
      <If when={tab() === "heartbeat"}><Heartbeat sdk={props.sdk} onClose={props.onClose} /></If>
    </View>
  );
}

export function Overview(props: { sdk: PanelSdk; route?: () => PanelRoute | null; chinese: () => boolean }) {
  const { sdk } = props;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const health = signal<Health | null>(null);
  const latency = signal<number | null>(null);
  const unreachable = signal(false);
  const gatewayStatus = () => {
    const status = health()?.status;
    if (status) return status === "healthy" ? label("正常", status) : status;
    return unreachable() ? label("无法连接", "unreachable") : label("正在检查…", "checking…");
  };
  const route = props.route?.();
  // A landing intent is read even when a route accessor exists, and it wins over
  // the route the workspace was already on.
  const landing = sdk.intent();
  const sections: DashboardSection[] = ["overview", "runtimes", "jobs", "usage", "logs", "subagents", "heartbeat", "trace", "tasks", "extensions"];
  const landingSection = typeof landing?.section === "string" && sections.includes(landing.section as DashboardSection)
    ? landing.section as DashboardSection : null;
  const landingAgent = signal(typeof landing?.agent_id === "string" ? landing.agent_id : null);
  const requested = landingSection ?? (route && "section" in route ? route.section : null);
  const initialSection = sections.includes(requested as DashboardSection) ? requested as DashboardSection : "overview";
  const section = signal<DashboardSection>(initialSection);
  // The landing agent belongs to the section that asked for it, and to no other.
  const activeLandingAgent = () => section() === landingSection ? landingAgent() : null;
  const openSection = (next: DashboardSection) => {
    section.set(next);
    // The landing agent only belongs to the workspace that was asked for.
    landingAgent.set(null);
    sdk.navigateSection(next);
  };
  const closeSection = () => openSection("overview");
  let routeApplied = landingSection === null;
  effect(() => {
    if (!props.route) return;
    const current = props.route();
    const next = current && "section" in current ? current.section : "overview";
    if (!routeApplied) {
      // The requested section is applied before the old route can overwrite it.
      routeApplied = true;
      return;
    }
    // A browser history change is an exit too: the agent never reaches another section.
    if (next !== landingSection) landingAgent.set(null);
    section.set(next);
  });
  let read = 0;
  cleanup(() => { read += 1; });

  async function refresh() {
    const request = ++read;
    const started = Date.now();
    try {
      const result = await sdk.invoke("health") as Health;
      if (request !== read || !sdk.active()) return;
      health.set(result);
      latency.set(Date.now() - started);
      unreachable.set(false);
    } catch {
      if (request !== read || !sdk.active()) return;
      health.set(null);
      latency.set(null);
      unreachable.set(true);
    }
  }

  const unsubscribe = sdk.subscribe((state) => {
    if (state.state === "connected") void refresh();
  });
  cleanup(unsubscribe);
  void refresh();

  return (
    <View class="flex-1">
      <If when={section() === "overview"}>
        <Scroll class="flex-1" scrollbar>
          <View class={PANEL_PAGE_BODY}>
            <View class="gap-1">
              <Text class="text-foreground">{label("网关：", "Gateway: ")}{gatewayStatus()}</Text>
              <Text class="text-muted-foreground">{sdk.connection().endpoint}</Text>
              <If when={latency() !== null}><Text class="text-muted-foreground">{label("网关往返延时", "Gateway round trip")} · {latency()} ms</Text></If>
            </View>
            <DashboardMetrics sdk={sdk} chinese={props.chinese}
              afterInitialRead={() => <ScheduledActivity sdk={sdk} chinese={props.chinese} />} />
            <RecentActivity sdk={sdk} chinese={props.chinese} />
            <MemoryExport sdk={sdk} chinese={props.chinese} />
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => openSection("runtimes")}><Text>{label("打开运行时", "Open runtimes")}</Text></Button>
              <Button onPress={() => openSection("jobs")}><Text>{label("打开定时任务", "Open scheduled jobs")}</Text></Button>
              <Button onPress={() => openSection("heartbeat")}><Text>{label("打开心跳", "Open Heartbeat")}</Text></Button>
              <Button onPress={() => openSection("trace")}><Text>{label("打开智能体追踪", "Open Agent Trace")}</Text></Button>
              <Button onPress={() => openSection("extensions")}><Text>{label("打开扩展", "Open Extensions")}</Text></Button>
              <Button onPress={() => openSection("usage")}><Text>{label("打开用量", "Open usage")}</Text></Button>
              <Button onPress={() => openSection("logs")}><Text>{label("打开网关日志", "Open Gateway logs")}</Text></Button>
              <Button onPress={() => openSection("subagents")}><Text>{label("打开子智能体", "Open subagents")}</Text></Button>
            </View>
          </View>
        </Scroll>
      </If>
      <If when={section() === "runtimes"}><Runtimes sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "jobs"}><Tasks sdk={sdk} onClose={closeSection} chinese={props.chinese} initialAgentId={activeLandingAgent} /></If>
      <If when={section() === "tasks"}><Tasks sdk={sdk} onClose={closeSection} chinese={props.chinese} /></If>
      <If when={section() === "heartbeat"}><Heartbeat sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "trace"}><AgentTrace sdk={sdk} onClose={closeSection} contextAgentId={activeLandingAgent() ?? undefined} /></If>
      <If when={section() === "extensions"}><Extensions sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "usage"}><UsageMetrics sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "logs"}><GatewayLogs sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "subagents"}><Subagents sdk={sdk} onClose={closeSection} /></If>
    </View>
  );
}
