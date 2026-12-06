import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_DIVIDER, PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { DashboardSection, PanelRoute, PanelSdk } from "../shell/sdk";
import { AgentTrace } from "./AgentTrace";
import { Extensions } from "./Extensions";
import { DashboardMetrics } from "./DashboardMetrics";
import { MemoryExport } from "./MemoryExport";
import { GatewayLogs } from "./GatewayLogs";
import { Runtimes } from "./Runtimes";
import { ScheduledJobs } from "./ScheduledJobs";
import { SessionWakeups } from "./SessionWakeups";
import { Heartbeat } from "./Heartbeat";
import { Subagents } from "./Subagents";
import { UsageMetrics } from "./UsageMetrics";

type Health = { status?: string };

function Tasks(props: { sdk: PanelSdk; onClose: () => void; initialAgentId?: () => string | null }) {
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
        <PanelTabs label="Tasks" selected={tab()} select={tab.set} items={[
          { key: "cron", label: "Cron" },
          { key: "wakeups", label: "Session wakeups", accessibilityLabel: "Session wakeups tab" },
          { key: "heartbeat", label: "Heartbeat" },
        ]} />
      </View>
      <If when={tab() === "cron"}><ScheduledJobs sdk={props.sdk} onClose={props.onClose} initialAgentId={takeLandingAgent} /></If>
      <If when={tab() === "wakeups"}><SessionWakeups sdk={props.sdk} onClose={props.onClose} /></If>
      <If when={tab() === "heartbeat"}><Heartbeat sdk={props.sdk} onClose={props.onClose} /></If>
    </View>
  );
}

export function Overview(props: { sdk: PanelSdk; route?: () => PanelRoute | null }) {
  const { sdk } = props;
  const health = signal<Health | null>(null);
  const latency = signal<number | null>(null);
  const unreachable = signal(false);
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
              <Text class="text-foreground">Gateway: {health()?.status ?? (unreachable() ? "unreachable" : "checking…")}</Text>
              <Text class="text-muted-foreground">{sdk.connection().endpoint}</Text>
              <If when={latency() !== null}><Text class="text-muted-foreground">Gateway round trip · {latency()} ms</Text></If>
            </View>
            <DashboardMetrics sdk={sdk} />
            <MemoryExport sdk={sdk} />
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => openSection("runtimes")}><Text>Open runtimes</Text></Button>
              <Button onPress={() => openSection("jobs")}><Text>Open scheduled jobs</Text></Button>
              <Button onPress={() => openSection("heartbeat")}><Text>Open Heartbeat</Text></Button>
              <Button onPress={() => openSection("trace")}><Text>Open Agent Trace</Text></Button>
              <Button onPress={() => openSection("extensions")}><Text>Open Extensions</Text></Button>
              <Button onPress={() => openSection("usage")}><Text>Open usage</Text></Button>
              <Button onPress={() => openSection("logs")}><Text>Open Gateway logs</Text></Button>
              <Button onPress={() => openSection("subagents")}><Text>Open subagents</Text></Button>
            </View>
          </View>
        </Scroll>
      </If>
      <If when={section() === "runtimes"}><Runtimes sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "jobs"}><Tasks sdk={sdk} onClose={closeSection} initialAgentId={activeLandingAgent} /></If>
      <If when={section() === "tasks"}><Tasks sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "heartbeat"}><Heartbeat sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "trace"}><AgentTrace sdk={sdk} onClose={closeSection} contextAgentId={activeLandingAgent() ?? undefined} /></If>
      <If when={section() === "extensions"}><Extensions sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "usage"}><UsageMetrics sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "logs"}><GatewayLogs sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "subagents"}><Subagents sdk={sdk} onClose={closeSection} /></If>
    </View>
  );
}
