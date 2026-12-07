import { cleanup, effect, horizontalSizeClass, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow, PANEL_NAVIGATION, PaneFrame } from "../shell/PanelChrome";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { LocalRestartButton, type LocalRestart } from "../shell/localRestart";
import { PANEL_CARD, PANEL_CONTROL, PANEL_DIVIDER, PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { Density } from "../shell/prefs";
import { readDashboardSection, type DashboardSection, type PanelRoute, type PanelSdk } from "../shell/sdk";
import { AgentTrace } from "./AgentTrace";
import { DashboardActivity } from "./DashboardActivity";
import { DashboardMetrics } from "./DashboardMetrics";
import { Extensions } from "./Extensions";
import { GatewayLogs } from "./GatewayLogs";
import { Heartbeat } from "./Heartbeat";
import { MemoryExport } from "./MemoryExport";
import { Runtimes } from "./Runtimes";
import { readScheduledJobs, readScheduledRuns, ScheduledJobs, scheduledJobError, type ScheduledRun } from "./ScheduledJobs";
import { SessionWakeups } from "./SessionWakeups";
import { Subagents } from "./Subagents";
import { UsageMetrics } from "./UsageMetrics";

const SECTIONS = [
  { key: "overview", en: "Overview", zh: "概览", action: "Open overview home" },
  { key: "trace", en: "Agent Trace", zh: "Agent 追踪", action: "Open Agent Trace" },
  { key: "subagents", en: "Subagents", zh: "子 Agent", action: "Open subagents" },
  { key: "jobs", en: "Scheduled Tasks", zh: "计划任务", action: "Open scheduled jobs" },
  { key: "logs", en: "Server Logs", zh: "服务日志", action: "Open Gateway logs" },
  { key: "runtimes", en: "Runtimes", zh: "运行时", action: "Open runtimes" },
  { key: "usage", en: "Usage", zh: "用量", action: "Open usage" },
] as const;

function Tasks(props: { sdk: PanelSdk; chinese: () => boolean; initialAgentId: () => string | null }) {
  const tab = signal<"cron" | "wakeups" | "heartbeat">("cron");
  // Consume the landing agent once, including across Cron subtab remounts.
  let landingAgent = props.initialAgentId();
  const takeLandingAgent = () => {
    const agent = landingAgent;
    landingAgent = null;
    return agent;
  };
  return (
    <View class="min-h-0 flex-1">
      <View class={`border-b ${PANEL_DIVIDER} px-3`}>
        <PanelTabs label={props.chinese() ? "计划任务" : "Tasks"} selected={tab()} select={tab.set} items={[
          { key: "cron", label: "Cron" },
          { key: "wakeups", label: props.chinese() ? "会话唤醒" : "Session wakeups", accessibilityLabel: "Session wakeups tab" },
          { key: "heartbeat", label: "Heartbeat" },
        ]} />
      </View>
      <If when={tab() === "cron"}><ScheduledJobs sdk={props.sdk} initialAgentId={takeLandingAgent} /></If>
      <If when={tab() === "wakeups"}><SessionWakeups sdk={props.sdk} /></If>
      <If when={tab() === "heartbeat"}><Heartbeat sdk={props.sdk} /></If>
    </View>
  );
}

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

function OverviewHome(props: {
  sdk: PanelSdk; chinese: () => boolean; open: (next: DashboardSection) => void;
  restart: LocalRestart; reconnect: () => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;

  return (
    <Scroll class="flex-1" scrollbar>
      <View class={PANEL_PAGE_BODY}>
        <DashboardMetrics sdk={props.sdk} chinese={props.chinese}
          afterInitialRead={() => <ScheduledActivity sdk={props.sdk} chinese={props.chinese} />} />
        <DashboardActivity sdk={props.sdk} chinese={props.chinese} openLogs={() => props.open("logs")} />
        <View class="flex-row flex-wrap items-start gap-2">
          <If when={platform.os === "web"}>
            <Button class={PANEL_CONTROL} onPress={props.reconnect}><Text>{t("Reconnect Gateway", "重新连接 Gateway")}</Text></Button>
          </If>
          <LocalRestartButton restart={props.restart} chinese={props.chinese} />
          <MemoryExport sdk={props.sdk} chinese={props.chinese} />
          <Button class={PANEL_CONTROL} onPress={() => props.open("heartbeat")}><Text>{t("Open Heartbeat", "打开 Heartbeat")}</Text></Button>
          <Button class={PANEL_CONTROL} onPress={() => props.open("extensions")}><Text>{t("Open Extensions", "打开扩展")}</Text></Button>
        </View>
      </View>
    </Scroll>
  );
}

export function Overview(props: {
  sdk: PanelSdk;
  route?: () => PanelRoute | null;
  setSidebarContent?: SetWorkbenchSidebarContent;
  chinese: () => boolean;
  density: () => Density;
  traceAlertCount: () => number;
  clearTraceAlerts: () => void;
  restart: LocalRestart;
  reconnect: () => void;
}) {
  const { sdk } = props;
  const readRoute = (): DashboardSection => {
    const route = props.route?.();
    return route && "section" in route ? route.section : "dashboard";
  };
  const landing = sdk.intent();
  const landingSection = readDashboardSection(landing?.section);
  const landingAgent = signal(typeof landing?.agent_id === "string" ? landing.agent_id : null);
  const initialRoute = readRoute();
  const section = signal<DashboardSection>(landingSection ?? initialRoute);
  const compact = () => horizontalSizeClass() === "compact";
  const menu = () => compact() && section() === "dashboard";
  const page = () => section() === "dashboard" && !compact() ? "overview" : section();
  const activeLandingAgent = () => section() === landingSection ? landingAgent() : null;
  const open = (next: DashboardSection) => {
    landingAgent.set(null);
    section.set(next);
    sdk.navigateSection(next);
  };
  if (props.route) {
    let firstRead = true;
    effect(() => {
      const next = readRoute();
      const openingLanding = firstRead && landingSection !== undefined && next === initialRoute;
      firstRead = false;
      if (openingLanding) return;
      if (next !== landingSection) landingAgent.set(null);
      section.set(next);
    });
  }
  effect(() => { if (page() === "trace") props.clearTraceAlerts(); });

  const navigation = (workbench: boolean) => (
    <View role="navigation" accessibilityLabel={props.chinese() ? "概览导航" : "Overview navigation"}
      class={`min-h-0 ${workbench ? "flex-1" : `${PANEL_NAVIGATION} ${compact() ? "w-full" : "w-52"}`}`}>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-1 p-3">
          <Text class="px-2 pb-2 font-semibold text-sidebar-foreground">{props.chinese() ? "概览" : "Dashboard"}</Text>
          <Each of={SECTIONS} key={(item) => item.key}>
            {(item) => <NavigationRow label={props.chinese() ? item().zh : item().action}
              density={props.density()} selected={page() === item().key} onPress={() => open(item().key)}>
              <Text class="min-w-0 flex-1 truncate text-sm text-sidebar-foreground">{props.chinese() ? item().zh : item().en}</Text>
              <If when={item().key === "trace" && props.traceAlertCount() > 0}>
                <Text class="text-xs font-semibold text-destructive">{props.traceAlertCount()}</Text>
              </If>
            </NavigationRow>}
          </Each>
        </View>
      </Scroll>
      <View class={workbench ? "px-1" : `gap-1 border-t ${PANEL_DIVIDER} px-3 py-2`}>
        <If when={!workbench}>
          <Text class="text-sm text-sidebar-foreground">{props.chinese() ? "已连接" : "Connected"}</Text>
        </If>
        <Text class="truncate text-xs text-muted-foreground">{sdk.connection().endpoint}</Text>
      </View>
    </View>
  );
  const extensionSidebar = signal<(() => JSX.Element) | null>(null);
  const setExtensionSidebar: SetWorkbenchSidebarContent = (render) => extensionSidebar.set(render);
  effect(() => {
    const publish = props.setSidebarContent;
    if (!publish || compact()) return;
    publish(() => <If when={page() === "extensions"} else={navigation(true)}>
      <If when={extensionSidebar()}>{(render) => render()()}</If>
    </If>);
    return () => publish(null);
  });

  return (
    <View class="min-h-0 flex-1 flex-row">
      <If when={page() !== "extensions" && (compact() ? menu() : !props.setSidebarContent)}>{() => navigation(false)}</If>
      <If when={!menu()}>
        <PaneFrame role="page">
          <If when={compact()}>
            <View class={`shrink-0 border-b ${PANEL_DIVIDER} px-3 py-1`}>
              <Button class={PANEL_CONTROL} onPress={() => open("dashboard")}>
                <Text>{props.chinese() ? "返回概览菜单" : "Back to Overview"}</Text>
              </Button>
            </View>
          </If>
          <If when={page() === "overview"}><OverviewHome sdk={sdk} chinese={props.chinese} open={open}
            restart={props.restart} reconnect={props.reconnect} /></If>
          <If when={page() === "runtimes"}><Runtimes sdk={sdk} /></If>
          <If when={page() === "jobs" || page() === "tasks"}><Tasks sdk={sdk} chinese={props.chinese} initialAgentId={activeLandingAgent} /></If>
          <If when={page() === "heartbeat"}><Heartbeat sdk={sdk} /></If>
          <If when={page() === "trace"}><AgentTrace sdk={sdk} contextAgentId={activeLandingAgent() ?? undefined} /></If>
          <If when={page() === "extensions"}><Extensions sdk={sdk} chinese={props.chinese}
            setSidebarContent={props.setSidebarContent ? setExtensionSidebar : undefined}
            backToChat={() => { sdk.navigate("aleph:chat"); }} /></If>
          <If when={page() === "usage"}><UsageMetrics sdk={sdk} /></If>
          <If when={page() === "logs"}><GatewayLogs sdk={sdk} /></If>
          <If when={page() === "subagents"}><Subagents sdk={sdk} /></If>
        </PaneFrame>
      </If>
    </View>
  );
}
