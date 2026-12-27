import { effect, horizontalSizeClass, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import type { FilterFocusRegistration } from "../shell/ListFilter";
import { NavigationRow, PANEL_DIVIDER, PANEL_NAVIGATION, PANEL_PAGE_BODY, PaneFrame, PanelAction, PanelTabs } from "../ui";
import { ConnectionBadge } from "../shell/Sidebar";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { LocalRestartButton, type LocalRestart } from "../shell/localRestart";
import type { Density } from "../shell/prefs";
import { readDashboardSection, type DashboardSection, type PanelRoute, type PanelSdk } from "../shell/sdk";
import { AgentTrace } from "./AgentTrace";
import { DashboardActivity } from "./DashboardActivity";
import { DashboardMetrics } from "./DashboardMetrics";
import { DashboardScheduledActivity } from "./DashboardScheduledActivity";
import { Extensions } from "./Extensions";
import { GatewayLogs } from "./GatewayLogs";
import { Heartbeat } from "./Heartbeat";
import { MemoryExport } from "./MemoryExport";
import { Runtimes } from "./Runtimes";
import { ScheduledJobs } from "./ScheduledJobs";
import { Sessions } from "./Sessions";
import { PrDelegations } from "./PrDelegations";
import type { DelegationMemory } from "./prDelegationFields";
import { SessionWakeups } from "./SessionWakeups";
import { Subagents } from "./Subagents";
import { UsageMetrics } from "./UsageMetrics";

const SECTIONS = [
  { key: "overview", icon: "overview", en: "Overview", zh: "概览", action: "Open overview home" },
  { key: "sessions", icon: "sessions", en: "Sessions", zh: "会话", action: "Open sessions" },
  { key: "trace", icon: "trace", en: "Agent Trace", zh: "Agent 追踪", action: "Open Agent Trace" },
  { key: "subagents", icon: "teams", en: "Subagents", zh: "子 Agent", action: "Open subagents" },
  { key: "jobs", icon: "schedule", en: "Scheduled Tasks", zh: "计划任务", action: "Open scheduled jobs" },
  { key: "logs", icon: "logs", en: "Server Logs", zh: "服务器日志", action: "Open Gateway logs" },
  { key: "runtimes", icon: "runtimes", en: "Runtimes", zh: "运行时", action: "Open runtimes" },
  { key: "usage", icon: "usage", en: "Usage", zh: "用量", action: "Open usage" },
] as const;

function scheduledSection(section: DashboardSection) {
  return section === "jobs" || section === "tasks" || section === "heartbeat";
}

type TaskTab = "cron" | "wakeups" | "heartbeat" | "delegations";
type DelegationAccess = { delegations: () => DelegationMemory | null; recentChat: () => string | null };

function Tasks(props: DelegationAccess & { sdk: PanelSdk; chinese: () => boolean; initialAgentId: () => string | null; entry: () => DashboardSection }) {
  const entryTab = (): TaskTab => props.entry() === "heartbeat" ? "heartbeat" : "cron";
  const tab = signal<TaskTab>(entryTab());
  effect(() => { tab.set(entryTab()); });
  const selected = () => tab() === "delegations" && !props.delegations() ? "cron" : tab();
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
        <PanelTabs label={props.chinese() ? "计划任务" : "Tasks"} selected={selected()} select={tab.set} items={[
          { key: "cron", label: "Cron" },
          { key: "wakeups", label: props.chinese() ? "会话唤醒" : "Session wakeups", accessibilityLabel: "Session wakeups tab" },
          { key: "heartbeat", label: props.chinese() ? "心跳" : "Heartbeat", accessibilityLabel: props.chinese() ? "心跳页签" : "Heartbeat tab" },
          ...(props.delegations() ? [{ key: "delegations" as const, label: props.chinese() ? "PR 委托" : "PR delegations",
            accessibilityLabel: props.chinese() ? "PR 委托页签" : "PR delegations tab" }] : []),
        ]} />
      </View>
      <If when={selected() === "cron"}><ScheduledJobs sdk={props.sdk} chinese={props.chinese} initialAgentId={takeLandingAgent} /></If>
      <If when={selected() === "wakeups"}><SessionWakeups sdk={props.sdk} chinese={props.chinese} /></If>
      <If when={selected() === "delegations" ? props.delegations() : null}>{(memory) =>
        <PrDelegations sdk={props.sdk} chinese={props.chinese} memory={memory()} recentChat={props.recentChat} />
      }</If>
      <If when={selected() === "heartbeat"}><Heartbeat sdk={props.sdk} chinese={props.chinese} /></If>
    </View>
  );
}

function OverviewHome(props: {
  sdk: PanelSdk; chinese: () => boolean; open: (next: DashboardSection) => void;
  restart: LocalRestart; reconnect: () => void; disconnect: () => Promise<void>;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;

  return (
    <Scroll class="flex-1" scrollbar>
      <View class={PANEL_PAGE_BODY}>
        <DashboardMetrics sdk={props.sdk} chinese={props.chinese}
          afterInitialRead={() => <DashboardScheduledActivity sdk={props.sdk} chinese={props.chinese} />} />
        <DashboardActivity sdk={props.sdk} chinese={props.chinese} openLogs={() => props.open("logs")} />
        <View class="flex-row flex-wrap items-start gap-2">
          <If when={platform.os === "web"}>
            <PanelAction onPress={props.reconnect} label={t("Reconnect Gateway", "重新连接 Gateway")} />
          </If>
          <If when={props.sdk.connection().can_disconnect === true}>
            <PanelAction onPress={() => void props.disconnect()} label={t("Disconnect from Gateway", "断开 Gateway 连接")} />
          </If>
          <LocalRestartButton restart={props.restart} chinese={props.chinese} />
          <MemoryExport sdk={props.sdk} chinese={props.chinese} />
          <PanelAction onPress={() => props.open("heartbeat")} label={t("Open Heartbeat", "打开 Heartbeat")} />
          <PanelAction onPress={() => props.open("extensions")} label={t("Open Extensions", "打开扩展")} />
        </View>
      </View>
    </Scroll>
  );
}

export function Overview(props: DelegationAccess & {
  sdk: PanelSdk;
  route?: () => PanelRoute | null;
  setSidebarContent?: SetWorkbenchSidebarContent;
  registerFilterFocus?: FilterFocusRegistration;
  chinese: () => boolean;
  density: () => Density;
  traceAlertCount: () => number;
  clearTraceAlerts: () => void;
  restart: LocalRestart;
  reconnect: () => void;
  disconnect: () => Promise<void>;
}) {
  const { sdk } = props;
  const readRoute = (): DashboardSection => {
    const route = props.route?.();
    return route && "section" in route ? route.section : "overview";
  };
  const landing = sdk.intent();
  const landingSection = readDashboardSection(landing?.section);
  const landingAgent = signal(typeof landing?.agent_id === "string" ? landing.agent_id : null);
  const sessionLanding = signal(landingSection === "sessions" ? landing : null);
  const initialRoute = readRoute();
  const section = signal<DashboardSection>(landingSection ?? initialRoute);
  const compact = () => horizontalSizeClass() === "compact";
  const menu = () => compact() && section() === "dashboard";
  const page = () => section() === "dashboard" && !compact() ? "overview" : section();
  const activeLandingAgent = () => section() === landingSection ? landingAgent() : null;
  const open = (next: DashboardSection) => {
    landingAgent.set(null);
    sessionLanding.set(null);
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
      if (next !== "sessions") sessionLanding.set(null);
      section.set(next);
    });
  }
  effect(() => { if (page() === "trace") props.clearTraceAlerts(); });

  const navigation = (workbench: boolean) => (
    <View role="navigation" accessibilityLabel={props.chinese() ? "仪表盘导航" : "Dashboard navigation"}
      class={`min-h-0 ${workbench ? "flex-1" : `${PANEL_NAVIGATION} ${compact() ? "w-full" : "w-52"}`}`}>
      <Scroll class="flex-1" scrollbar>
        <View class="p-3">
          <If when={!compact()}>
            <Text class="px-2 pb-2 font-semibold text-sidebar-foreground">{props.chinese() ? "仪表盘" : "Dashboard"}</Text>
          </If>
          <Each of={SECTIONS} key={(item) => item.key}>
            {(item) => <NavigationRow label={props.chinese() ? item().zh : item().action}
              density={props.density()} selected={item().key === "jobs" ? scheduledSection(page()) : page() === item().key}
              onPress={() => open(item().key)}>
              <WorkbenchIcon name={item().icon} />
              <Text class="min-w-0 flex-1 truncate text-sm text-sidebar-foreground">{props.chinese() ? item().zh : item().en}</Text>
              <If when={item().key === "trace" && props.traceAlertCount() > 0}>
                <Text class="text-xs font-semibold text-destructive">{props.traceAlertCount()}</Text>
              </If>
            </NavigationRow>}
          </Each>
        </View>
      </Scroll>
      <If when={!compact()}>
        <View class={`shrink-0 gap-1 border-t ${PANEL_DIVIDER} py-2 ${workbench ? "px-1" : "px-3"}`}>
          <If when={!workbench}>
            <ConnectionBadge connection={sdk.connection} chinese={props.chinese} />
          </If>
          <Text class="truncate text-xs text-muted-foreground">{sdk.connection().endpoint === "desktop-ipc"
            ? (props.chinese() ? "本地 Gateway · 桌面 IPC" : "Local Gateway · Desktop IPC")
            : sdk.connection().endpoint}</Text>
        </View>
      </If>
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
              <PanelAction tone="quiet" class="self-start" onPress={() => open("dashboard")}
                label={page() === "overview"
                  ? (props.chinese() ? "仪表盘菜单" : "Dashboard menu")
                  : (props.chinese() ? "返回仪表盘菜单" : "Back to Dashboard menu")} />
            </View>
          </If>
          <If when={page() === "overview"}><OverviewHome sdk={sdk} chinese={props.chinese} open={open}
            restart={props.restart} reconnect={props.reconnect} disconnect={props.disconnect} /></If>
          <If when={page() === "sessions"}><Sessions sdk={sdk} directory chinese={props.chinese}
            landing={sessionLanding()} registerFilterFocus={props.registerFilterFocus} /></If>
          <If when={page() === "runtimes"}><Runtimes sdk={sdk} chinese={props.chinese} /></If>
          <If when={scheduledSection(page())}>
            <Tasks sdk={sdk} delegations={props.delegations} recentChat={props.recentChat} chinese={props.chinese} initialAgentId={activeLandingAgent} entry={page} />
          </If>
          <If when={page() === "trace"}><AgentTrace sdk={sdk} chinese={props.chinese} contextAgentId={activeLandingAgent() ?? undefined} /></If>
          <If when={page() === "extensions"}><Extensions sdk={sdk} density={props.density} chinese={props.chinese}
            setSidebarContent={props.setSidebarContent ? setExtensionSidebar : undefined}
            backToChat={() => { sdk.navigate("aleph:chat"); }} /></If>
          <If when={page() === "usage"}><UsageMetrics sdk={sdk} chinese={props.chinese} /></If>
          <If when={page() === "logs"}><GatewayLogs sdk={sdk} chinese={props.chinese} /></If>
          <If when={page() === "subagents"}><Subagents sdk={sdk} chinese={props.chinese} /></If>
        </PaneFrame>
      </If>
    </View>
  );
}
