import type { Translator } from "../i18n";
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
  { key: "overview", icon: "overview", label: (t: Translator) => t("dashboard.panel.overview"), action: (t: Translator) => t("dashboard.panel.open_overview_home") },
  { key: "sessions", icon: "sessions", label: (t: Translator) => t("dashboard.panel.sessions"), action: (t: Translator) => t("dashboard.panel.open_sessions") },
  { key: "trace", icon: "trace", label: (t: Translator) => t("dashboard.panel.agent_trace"), action: (t: Translator) => t("dashboard.panel.open_agent_trace") },
  { key: "subagents", icon: "teams", label: (t: Translator) => t("dashboard.panel.subagents"), action: (t: Translator) => t("dashboard.panel.open_subagents") },
  { key: "jobs", icon: "schedule", label: (t: Translator) => t("dashboard.panel.scheduled_tasks"), action: (t: Translator) => t("dashboard.panel.open_scheduled_jobs") },
  { key: "logs", icon: "logs", label: (t: Translator) => t("dashboard.panel.server_logs"), action: (t: Translator) => t("dashboard.panel.open_gateway_logs") },
  { key: "runtimes", icon: "runtimes", label: (t: Translator) => t("dashboard.panel.runtimes"), action: (t: Translator) => t("dashboard.panel.open_runtimes") },
  { key: "usage", icon: "usage", label: (t: Translator) => t("dashboard.panel.usage"), action: (t: Translator) => t("dashboard.panel.open_usage") },
] as const;

function scheduledSection(section: DashboardSection) {
  return section === "jobs" || section === "tasks" || section === "heartbeat";
}

type TaskTab = "cron" | "wakeups" | "heartbeat" | "delegations";
type DelegationAccess = { delegations: () => DelegationMemory | null; recentChat: () => string | null };

function Tasks(props: DelegationAccess & { t: Translator; sdk: PanelSdk; initialAgentId: () => string | null; entry: () => DashboardSection }) {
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
        <PanelTabs label={props.t("dashboard.panel.tasks")} selected={selected()} select={tab.set} items={[
          { key: "cron", label: props.t("dashboard.panel.cron") },
          { key: "wakeups", label: props.t("dashboard.panel.session_wakeups"), accessibilityLabel: props.t("dashboard.panel.session_wakeups_tab") },
          { key: "heartbeat", label: props.t("dashboard.panel.heartbeat"), accessibilityLabel: props.t("dashboard.panel.heartbeat_tab") },
          ...(props.delegations() ? [{ key: "delegations" as const, label: props.t("pr_delegations.panel.title"),
            accessibilityLabel: props.t("pr_delegations.panel.tab") }] : []),
        ]} />
      </View>
      <If when={selected() === "cron"}><ScheduledJobs sdk={props.sdk} t={props.t} initialAgentId={takeLandingAgent} /></If>
      <If when={selected() === "wakeups"}><SessionWakeups sdk={props.sdk} t={props.t} /></If>
      <If when={selected() === "delegations" ? props.delegations() : null}>{(memory) =>
        <PrDelegations sdk={props.sdk} t={props.t} memory={memory()} recentChat={props.recentChat} />
      }</If>
      <If when={selected() === "heartbeat"}><Heartbeat sdk={props.sdk} t={props.t} /></If>
    </View>
  );
}

function OverviewHome(props: {
  t: Translator;
  sdk: PanelSdk; open: (next: DashboardSection) => void;
  restart: LocalRestart; reconnect: () => void; disconnect: () => Promise<void>;
}) {
  const { t } = props;

  return (
    <Scroll class="flex-1" scrollbar>
      <View class={PANEL_PAGE_BODY}>
        <DashboardMetrics sdk={props.sdk} t={props.t}
          afterInitialRead={() => <DashboardScheduledActivity sdk={props.sdk} t={props.t} />} />
        <DashboardActivity sdk={props.sdk} t={props.t} openLogs={() => props.open("logs")} />
        <View class="flex-row flex-wrap items-start gap-2">
          <If when={platform.os === "web"}>
            <PanelAction onPress={props.reconnect} label={t("dashboard.panel.reconnect_gateway")} />
          </If>
          <If when={props.sdk.connection().can_disconnect === true}>
            <PanelAction onPress={() => void props.disconnect()} label={t("dashboard.panel.disconnect_from_gateway")} />
          </If>
          <LocalRestartButton restart={props.restart} t={props.t} />
          <MemoryExport sdk={props.sdk} t={props.t} />
          <PanelAction onPress={() => props.open("heartbeat")} label={t("dashboard.panel.open_heartbeat")} />
          <PanelAction onPress={() => props.open("extensions")} label={t("dashboard.panel.open_extensions")} />
        </View>
      </View>
    </Scroll>
  );
}

export function Overview(props: DelegationAccess & {
  t: Translator;
  sdk: PanelSdk;
  route?: () => PanelRoute | null;
  setSidebarContent?: SetWorkbenchSidebarContent;
  registerFilterFocus?: FilterFocusRegistration;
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
    <View role="navigation" accessibilityLabel={props.t("dashboard.panel.dashboard_navigation")}
      class={`min-h-0 ${workbench ? "flex-1" : `${PANEL_NAVIGATION} ${compact() ? "w-full" : "w-52"}`}`}>
      <Scroll class="flex-1" scrollbar>
        <View class="p-3">
          <If when={!compact()}>
            <Text class="px-2 pb-2 font-semibold text-sidebar-foreground">{props.t("dashboard.panel.dashboard")}</Text>
          </If>
          <Each of={SECTIONS} key={(item) => item.key}>
            {(item) => <NavigationRow label={item().action(props.t)}
              density={props.density()} selected={item().key === "jobs" ? scheduledSection(page()) : page() === item().key}
              onPress={() => open(item().key)}>
              <WorkbenchIcon name={item().icon} />
              <Text class="min-w-0 flex-1 truncate text-sm text-sidebar-foreground">{item().label(props.t)}</Text>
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
            <ConnectionBadge connection={sdk.connection} t={props.t} />
          </If>
          <Text class="truncate text-xs text-muted-foreground">{sdk.connection().endpoint === "desktop-ipc"
            ? (props.t("dashboard.panel.local_gateway_desktop_ipc"))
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
                  ? (props.t("dashboard.panel.dashboard_menu"))
                  : (props.t("dashboard.panel.back_to_dashboard_menu"))} />
            </View>
          </If>
          <If when={page() === "overview"}><OverviewHome t={props.t} sdk={sdk} open={open}
            restart={props.restart} reconnect={props.reconnect} disconnect={props.disconnect} /></If>
          <If when={page() === "sessions"}><Sessions t={props.t} sdk={sdk} directory
            landing={sessionLanding()} registerFilterFocus={props.registerFilterFocus} /></If>
          <If when={page() === "runtimes"}><Runtimes sdk={sdk} t={props.t} /></If>
          <If when={scheduledSection(page())}>
            <Tasks sdk={sdk} delegations={props.delegations} recentChat={props.recentChat} t={props.t} initialAgentId={activeLandingAgent} entry={page} />
          </If>
          <If when={page() === "trace"}><AgentTrace sdk={sdk} t={props.t} contextAgentId={activeLandingAgent() ?? undefined} /></If>
          <If when={page() === "extensions"}><Extensions sdk={sdk} density={props.density} t={props.t}
            setSidebarContent={props.setSidebarContent ? setExtensionSidebar : undefined}
            backToChat={() => { sdk.navigate("aleph:chat"); }} /></If>
          <If when={page() === "usage"}><UsageMetrics sdk={sdk} t={props.t} /></If>
          <If when={page() === "logs"}><GatewayLogs sdk={sdk} t={props.t} /></If>
          <If when={page() === "subagents"}><Subagents sdk={sdk} t={props.t} /></If>
        </PaneFrame>
      </If>
    </View>
  );
}
