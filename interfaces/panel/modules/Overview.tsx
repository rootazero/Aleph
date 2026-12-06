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

function ScheduledActivity(props: { sdk: PanelSdk }) {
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
      if (current()) failure.set(scheduledJobError(error, "Could not load scheduled activity."));
    }
  }

  void load();
  return <View class={`${PANEL_CARD} gap-2 p-3`}>
    <Text class="font-semibold text-foreground">Scheduled activity</Text>
    <If when={failure()}>{(message) => <Text class="text-muted-foreground">{message()}</Text>}</If>
    <If when={!failure() && trends() === null}>
      <Text class="text-muted-foreground">Loading scheduled activity…</Text>
    </If>
    <If when={trends()?.length === 0}><Text class="text-muted-foreground">No scheduled jobs.</Text></If>
    <Each of={trends() ?? []} key={(row) => row.id}>
      {(row) => <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-sm text-foreground">{row().name}</Text>
        <If when={row().runs === null}><Text class="text-sm text-muted-foreground">History unavailable</Text></If>
        <If when={row().runs?.length === 0}><Text class="text-sm text-muted-foreground">No recent runs</Text></If>
        <If when={row().runs?.length}>
          <View class="flex-row items-center gap-0.5" accessible
            accessibilityLabel={`${row().name}, oldest to newest: ${row().runs?.map((run) => run.status).join(", ")}`}>
            <Each of={row().runs ?? []} key={(run) => run.id}>
              {(run) => <View class={`h-3 w-1.5 rounded-sm ${activityColor(run().status)}`} />}
            </Each>
          </View>
        </If>
      </View>}
    </Each>
  </View>;
}

function Tasks(props: { sdk: PanelSdk; onClose: () => void }) {
  const tab = signal<"cron" | "wakeups" | "heartbeat">("cron");
  return (
    <View class="flex-1">
      <View class={`border-b ${PANEL_DIVIDER} px-3`}>
        <PanelTabs label="Tasks" selected={tab()} select={tab.set} items={[
          { key: "cron", label: "Cron" },
          { key: "wakeups", label: "Session wakeups", accessibilityLabel: "Session wakeups tab" },
          { key: "heartbeat", label: "Heartbeat" },
        ]} />
      </View>
      <If when={tab() === "cron"}><ScheduledJobs sdk={props.sdk} onClose={props.onClose} /></If>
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
  const requested = props.route
    ? route && "section" in route ? route.section : null
    : sdk.intent()?.section;
  const sections: DashboardSection[] = ["overview", "runtimes", "jobs", "usage", "logs", "subagents", "heartbeat", "trace", "tasks", "extensions"];
  const initialSection = sections.includes(requested as DashboardSection) ? requested as DashboardSection : "overview";
  const section = signal<DashboardSection>(initialSection);
  const openSection = (next: DashboardSection) => {
    section.set(next);
    sdk.navigateSection(next);
  };
  const closeSection = () => openSection("overview");
  effect(() => {
    if (props.route) {
      const route = props.route();
      section.set(route && "section" in route ? route.section : "overview");
    }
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
            <ScheduledActivity sdk={sdk} />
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
      <If when={section() === "jobs"}><Tasks sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "tasks"}><Tasks sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "heartbeat"}><Heartbeat sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "trace"}><AgentTrace sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "extensions"}><Extensions sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "usage"}><UsageMetrics sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "logs"}><GatewayLogs sdk={sdk} onClose={closeSection} /></If>
      <If when={section() === "subagents"}><Subagents sdk={sdk} onClose={closeSection} /></If>
    </View>
  );
}
