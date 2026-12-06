import { horizontalSizeClass, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";
import { AgentFiles } from "./AgentFiles";
import { AgentLinks, readAgentBindings } from "./AgentLinks";
import { AgentManage } from "./AgentManage";
import { type AgentDefinition, AgentSettings } from "./AgentSettings";
import { AgentSkills } from "./AgentSkills";

type AgentSummary = {
  id: string;
  name: string | null;
  emoji?: string | null;
  description: string | null;
  model: string | null;
  is_default: boolean;
};

type Roster = { agents: AgentSummary[] };
const CATEGORIES = ["All", "Channel", "Standalone"] as const;
type Category = (typeof CATEGORIES)[number];

type AgentDetail = { definition: AgentDefinition; file_count: number };

function modelLabel(model: AgentDetail["definition"]["model"]) {
  if (typeof model === "string") return model;
  return model ? `${model.provider} / ${model.model}` : "System default";
}

export function Agents(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const { sdk } = props;
  const agents = signal<AgentSummary[] | null>(null);
  const bindings = signal<Map<string, string[]> | null>(null);
  const category = signal<Category>("All");
  const directoryRows = (rows: AgentSummary[]) => {
    const kind = category();
    const channels = bindings();
    if (!channels || kind === "All") return rows;
    return rows.filter((agent) => Boolean(channels.get(agent.id)?.length) === (kind === "Channel"));
  };
  const loading = signal(false);
  const failed = signal(false);
  const selected = signal<AgentSummary | null>(null);
  const detail = signal<AgentDetail | null>(null);
  const detailFailed = signal(false);
  const page = signal<"overview" | "settings" | "files" | "skills" | "channels" | "teams">("overview");
  const linkError = signal<string | null>(null);
  let detailRead = 0;
  let rosterRead = 0;

  // Workflow links only move the shell between workspaces it already owns.
  function openSessions(agent: AgentSummary) {
    linkError.set(null);
    // A compact screen shows the standalone list; a wide screen keeps the conversation open.
    const target = horizontalSizeClass() === "compact" ? "aleph:sessions" : "aleph:chat";
    if (!sdk.navigate(target, { filter_agent_id: agent.id })) {
      linkError.set(label("会话工作区不可用。", "The sessions workspace is unavailable."));
    }
  }

  function openDashboard(agent: AgentSummary, section: "jobs" | "trace") {
    linkError.set(null);
    if (!sdk.navigate("aleph:overview", { section, agent_id: agent.id })) {
      linkError.set(label("概览工作区不可用。", "The Dashboard workspace is unavailable."));
    }
  }

  async function open(agent: AgentSummary | null) {
    const read = ++detailRead;
    page.set("overview");
    selected.set(agent);
    detail.set(null);
    detailFailed.set(false);
    if (!agent) return;
    try {
      const response = (await sdk.invoke("agents.get", { id: agent.id })) as AgentDetail | null;
      if (response?.definition.id !== agent.id) throw new Error("Missing agent details");
      if (read === detailRead && sdk.active()) detail.set(response);
    } catch {
      if (read === detailRead && sdk.active()) detailFailed.set(true);
    }
  }

  async function refreshBindings(read: number) {
    bindings.set(null);
    try {
      const channels = await readAgentBindings(sdk);
      if (read === rosterRead && sdk.active()) bindings.set(channels);
    } catch {
      if (read === rosterRead && sdk.active()) category.set("All");
    }
  }

  async function refresh() {
    const read = ++rosterRead;
    loading.set(true);
    failed.set(false);
    void refreshBindings(read);
    try {
      const roster = (await sdk.invoke("agents.list")) as Roster;
      if (!Array.isArray(roster.agents)) throw new Error("Invalid Agent roster");
      if (read === rosterRead && sdk.active()) agents.set(roster.agents);
    } catch {
      if (read !== rosterRead || !sdk.active()) return;
      agents.set(null);
      failed.set(true);
    } finally {
      if (read === rosterRead && sdk.active()) loading.set(false);
    }
  }

  void refresh();

  const directory = (
    <View class={PANEL_PAGE_BODY}>
      <View class="flex-row items-center gap-2">
        <Button onPress={refresh} disabled={loading()} accessibilityLabel={label("刷新智能体", "Refresh agents")}>
          <Text>{label("刷新", "Refresh")}</Text>
        </Button>
      </View>
      <AgentManage sdk={sdk} onChanged={() => void refresh()} />
      <If when={agents() !== null && bindings() !== null}>
        <View class="flex-row flex-wrap gap-2">
          <Each of={CATEGORIES}>{(kind) => <Button selected={category() === kind()}
            accessibilityState={{ selected: category() === kind() }} class="selected:bg-sidebar-accent"
            onPress={() => category.set(kind())}><Text>{kind()}</Text></Button>}</Each>
        </View>
      </If>
      <If when={failed()}>
        <Text class="text-destructive">Agent directory is unavailable.</Text>
      </If>
      <If when={loading() && agents() === null}>
        <Text class="text-muted-foreground">Loading agents…</Text>
      </If>
      <If when={agents()}>
        {(rows) => (
          <List
            each={directoryRows(rows())}
            keyExtractor={(agent) => agent.id}
            empty={<Text class="text-muted-foreground">{rows().length ? "No agents in this category" : "No agents"}</Text>}
            class="flex-1"
          >
            {(agent) => (
              <View class="gap-1 border-b border-border px-2 py-3">
                <Button onPress={() => void open(agent())} accessibilityLabel={`Open agent ${agent().name || agent().id}`}>
                  <Text class="font-semibold text-foreground">{[agent().emoji, agent().name || agent().id].filter(Boolean).join(" ")}</Text>
                </Button>
                <If when={bindings()?.get(agent().id)?.length}>
                  <Text class="text-muted-foreground">{bindings()?.get(agent().id)?.join(" · ")}</Text>
                </If>
                <If when={agent().is_default}>
                  <Text class="text-muted-foreground">Default agent</Text>
                </If>
                <If when={agent().description}>
                  <Text class="text-foreground">{agent().description}</Text>
                </If>
                <If when={agent().model}>
                  <Text class="text-muted-foreground">{agent().model}</Text>
                </If>
              </View>
            )}
          </List>
        )}
      </If>
    </View>
  );

  return <If when={selected()} else={directory}>
    {(agent) => <View class={PANEL_PAGE_BODY}>
      <View class="flex-row items-center gap-3">
        <Button onPress={() => void open(null)}><Text>{label("全部智能体", "All agents")}</Text></Button>
        <Text class="flex-1 text-lg font-semibold text-foreground">
          {detail()?.definition.name || agent().name || agent().id}
        </Text>
      </View>
      <PanelTabs label={label("智能体详情", "Agent details")} select={page.set} selected={page() === "settings" ? "overview" : page()} items={[
        { key: "overview", label: label("概览", "Overview"), accessibilityLabel: label("智能体概览", "Agent overview") },
        { key: "files", label: label("文件", "Files"), accessibilityLabel: label("智能体工作区文件", "Agent workspace files") },
        { key: "skills", label: label("技能", "Skills"), accessibilityLabel: label("智能体技能", "Agent skills") },
        { key: "channels", label: label("通道", "Channels"), accessibilityLabel: label("智能体通道", "Agent channels") },
        { key: "teams", label: label("团队", "Teams"), accessibilityLabel: label("智能体团队", "Agent teams") },
      ]} />
      <If when={page() === "overview"}>
        <View class="gap-2">
          <View class="flex-row flex-wrap gap-2">
            <Button onPress={() => openSessions(agent())}><Text>{label("智能体会话", "Agent sessions")}</Text></Button>
            <Button onPress={() => openDashboard(agent(), "jobs")}><Text>{label("智能体计划任务", "Agent scheduled jobs")}</Text></Button>
            <Button onPress={() => openDashboard(agent(), "trace")}><Text>{label("智能体追踪", "Agent trace")}</Text></Button>
          </View>
          <If when={linkError()}>
            {(message) => <Text class="text-destructive">{message()}</Text>}
          </If>
          <AgentManage sdk={sdk} agent={agent()} onChanged={() => { void open(null); void refresh(); }} />
          <If when={detailFailed()}>
            <Text class="text-destructive">Agent details are unavailable.</Text>
            <Button onPress={() => void open(agent())}><Text>Retry details</Text></Button>
          </If>
          <If when={detail() === null && !detailFailed()}>
            <Text class="text-muted-foreground">Loading agent details…</Text>
          </If>
          <If when={detail()}>
            {(record) => <View class="gap-2">
              <Text class="text-muted-foreground">{record().definition.id}</Text>
              <If when={record().definition.identity?.description}>
                <Text class="text-foreground">{record().definition.identity?.description}</Text>
              </If>
              <Text class="text-foreground">Model · {modelLabel(record().definition.model)}</Text>
              <Text class="text-foreground">Workspace files · {record().file_count}</Text>
              <Button onPress={() => page.set("settings")}><Text>Edit Agent settings</Text></Button>
            </View>}
          </If>
        </View>
      </If>
      <If when={page() === "settings" ? detail() : null}>
        {(record) => <AgentSettings sdk={sdk} definition={record().definition} onClose={() => { void open(agent()); void refresh(); }} />}
      </If>
      <If when={page() === "files"}><AgentFiles sdk={sdk} agentId={agent().id} /></If>
      <If when={page() === "skills"}><AgentSkills sdk={sdk} agentId={agent().id} /></If>
      <If when={page() === "channels"}><AgentLinks sdk={sdk} agentId={agent().id} page="channels" /></If>
      <If when={page() === "teams"}><AgentLinks sdk={sdk} agentId={agent().id} page="teams" /></If>
    </View>}
  </If>;
}
