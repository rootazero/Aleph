import { effect, List, signal, Text, untracked, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { AgentRoute, AgentTab, PanelSdk } from "../shell/sdk";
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

export function Agents(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  route?: () => AgentRoute | null;
  navigate?: (route: AgentRoute) => void;
}) {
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
  const page = signal<AgentTab | "settings">("overview");
  const activeTab = () => {
    const tab = page();
    return tab === "settings" ? "overview" : tab;
  };
  const missingAgent = () => {
    const id = props.route?.()?.agent;
    const roster = agents();
    return id !== undefined && roster !== null && !roster.some((agent) => agent.id === id);
  };
  let detailRead = 0;
  let rosterRead = 0;

  async function open(agent: AgentSummary | null, tab: AgentTab = "overview") {
    const read = ++detailRead;
    page.set(tab);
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

  function select(agent: AgentSummary | null, tab: AgentTab = "overview") {
    if (!props.navigate) {
      if (agent && selected()?.id === agent.id) page.set(tab);
      else void open(agent, tab);
      return;
    }
    props.navigate(agent ? { module: "aleph:agents", agent: agent.id, tab } : { module: "aleph:agents" });
  }

  if (props.route) effect(() => {
    const route = props.route?.();
    const roster = agents();
    if (route?.agent && roster === null) return;
    const agent = roster?.find((candidate) => candidate.id === route?.agent) ?? null;
    untracked(() => {
      if (agent && selected()?.id === agent.id) page.set(route?.tab ?? "overview");
      else if (agent || selected()) void open(agent, route?.tab);
    });
  });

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
      <If when={missingAgent()}>
        <Text class="text-muted-foreground">{label("找不到链接中的智能体。", "The linked agent is unavailable.")}</Text>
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
                <Button onPress={() => select(agent())} accessibilityLabel={`Open agent ${agent().name || agent().id}`}>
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
        <Button onPress={() => select(null)}><Text>{label("全部智能体", "All agents")}</Text></Button>
        <Text class="flex-1 text-lg font-semibold text-foreground">
          {detail()?.definition.name || agent().name || agent().id}
        </Text>
      </View>
      <PanelTabs<AgentTab> label={label("智能体详情", "Agent details")} select={(tab) => select(agent(), tab)}
        selected={activeTab()} items={[
        { key: "overview", label: label("概览", "Overview"), accessibilityLabel: label("智能体概览", "Agent overview") },
        { key: "files", label: label("文件", "Files"), accessibilityLabel: label("智能体工作区文件", "Agent workspace files") },
        { key: "skills", label: label("技能", "Skills"), accessibilityLabel: label("智能体技能", "Agent skills") },
        { key: "channels", label: label("通道", "Channels"), accessibilityLabel: label("智能体通道", "Agent channels") },
        { key: "teams", label: label("团队", "Teams"), accessibilityLabel: label("智能体团队", "Agent teams") },
      ]} />
      <If when={page() === "overview"}>
        <View class="gap-2">
          <AgentManage sdk={sdk} agent={agent()} onChanged={() => { select(null); void refresh(); }} />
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
