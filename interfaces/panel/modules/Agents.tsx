import { cleanup, horizontalSizeClass, List, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PaneFrame, NavigationRow } from "../shell/PanelChrome";
import { PANEL_PAGE_BODY, PanelTabs } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";
import { AgentFiles } from "./AgentFiles";
import { AgentLinks, readAgentBindings } from "./AgentLinks";
import { AgentManage } from "./AgentManage";
import { type AgentDefinition, AgentSettings } from "./AgentSettings";
import { AgentSkills } from "./AgentSkills";

type AgentSummary = { id: string; name: string | null; emoji?: string | null; description: string | null; model: string | null; is_default: boolean };
type Roster = { agents: AgentSummary[] };
const CATEGORIES = ["All", "Channel", "Standalone"] as const;
type Category = (typeof CATEGORIES)[number];
type AgentDetail = { definition: AgentDefinition; file_count: number };
type DetailPage = "overview" | "settings" | "files" | "skills" | "channels" | "teams";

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
  const bindingRevision = signal(0);
  const loading = signal(false);
  const failed = signal(false);
  const selected = signal<AgentSummary | null>(null);
  const compactDetail = signal(false);
  const defaultAgent = signal<string | null>(null);
  const defaultMenu = signal(false);
  const defaultBusy = signal(false);
  const managementError = signal<string | null>(null);
  const detail = signal<AgentDetail | null>(null);
  const detailFailed = signal(false);
  const page = signal<DetailPage>("overview");
  const linkError = signal<string | null>(null);
  let detailRead = 0;
  let rosterRead = 0;
  cleanup(() => { detailRead++; rosterRead++; });

  const directoryRows = (rows: AgentSummary[]) => {
    const kind = category();
    const channels = bindings();
    if (!channels || kind === "All") return rows;
    return rows.filter((agent) => Boolean(channels.get(agent.id)?.length) === (kind === "Channel"));
  };
  const wide = () => horizontalSizeClass() !== "compact";

  function openSessions(agent: AgentSummary) {
    linkError.set(null);
    if (!sdk.navigate(horizontalSizeClass() === "compact" ? "aleph:sessions" : "aleph:chat", { filter_agent_id: agent.id })) {
      linkError.set(label("会话工作区不可用。", "The sessions workspace is unavailable."));
    }
  }
  function openDashboard(agent: AgentSummary, section: "jobs" | "trace") {
    linkError.set(null);
    if (!sdk.navigate("aleph:overview", { section, agent_id: agent.id })) linkError.set(label("概览工作区不可用。", "The Dashboard workspace is unavailable."));
  }

  async function open(agent: AgentSummary | null) {
    if (agent && selected()?.id !== agent.id) page.set("overview");
    const read = ++detailRead;
    selected.set(agent);
    if (agent) compactDetail.set(true);
    detail.set(null);
    detailFailed.set(false);
    if (!agent) return;
    try {
      const response = await sdk.invoke("agents.get", { id: agent.id }) as AgentDetail | null;
      if (response?.definition.id !== agent.id) throw new Error("Missing agent details");
      if (read === detailRead && sdk.active() && selected()?.id === agent.id) detail.set(response);
    } catch {
      if (read === detailRead && sdk.active() && selected()?.id === agent.id) detailFailed.set(true);
    }
  }

  async function refreshBindings(read: number) {
    bindings.set(null);
    try {
      const channels = await readAgentBindings(sdk);
      if (read === rosterRead && sdk.active() && !failed()) bindings.set(channels);
    } catch {
      if (read === rosterRead && sdk.active()) {
        bindings.set(null);
        category.set("All");
        bindingRevision.set(bindingRevision() + 1);
      }
    }
  }

  async function refresh() {
    const read = ++rosterRead;
    loading.set(true); failed.set(false);
    void refreshBindings(read);
    try {
      const roster = await sdk.invoke("agents.list") as Roster;
      if (!Array.isArray(roster.agents)) throw new Error("Invalid Agent roster");
      if (read === rosterRead && sdk.active()) {
        agents.set(roster.agents);
        defaultAgent.set(roster.agents.find((item) => item.is_default)?.id ?? null);
        const current = selected();
        if (current) {
          const updated = roster.agents.find((item) => item.id === current.id);
          if (updated) selected.set(updated);
          else { selected.set(null); compactDetail.set(false); detail.set(null); page.set("overview"); }
        } else if (wide() && roster.agents.length) {
          selected.set(roster.agents[0]);
          void open(roster.agents[0]);
        }
      }
    } catch {
      if (read !== rosterRead || !sdk.active()) return;
      agents.set(null); defaultAgent.set(null); selected.set(null); compactDetail.set(false);
      detailRead++; detail.set(null); detailFailed.set(false); bindings.set(null); category.set("All"); page.set("overview"); defaultMenu.set(false); linkError.set(null); failed.set(true);
    } finally { if (read === rosterRead && sdk.active()) loading.set(false); }
  }

  async function setDefault(agentId: string) {
    if (defaultBusy()) return;
    const read = rosterRead;
    defaultBusy.set(true); managementError.set(null);
    try {
      const result = await sdk.invoke("agents.set_default", { id: agentId }) as { success?: boolean };
      if (result.success !== true || read !== rosterRead || !sdk.active()) throw new Error("Default update unconfirmed");
      await refresh();
      if (sdk.active() && defaultAgent() !== agentId) managementError.set("Default update unconfirmed. Refresh the directory before retrying.");
    } catch { if (read === rosterRead && sdk.active()) managementError.set("Default update unconfirmed. Refresh the directory before retrying."); }
    finally { if (sdk.active()) defaultBusy.set(false); }
  }

  function acceptRoster(roster: AgentSummary[], preferredId?: string) {
    if (!sdk.active()) return;
    ++rosterRead;
    loading.set(false);
    failed.set(false);
    agents.set(roster);
    defaultAgent.set(roster.find((item) => item.is_default)?.id ?? null);
    const next = roster.find((item) => item.id === (preferredId ?? selected()?.id)) ?? roster[0] ?? null;
    void open(next);
    if (!next) compactDetail.set(false);
    void refreshBindings(rosterRead);
  }

  void refresh();

  return <View class={`${PANEL_PAGE_BODY} flex-row`}>
    <If when={wide() || !compactDetail()}><PaneFrame role="navigation" label={label("智能体目录", "Agent directory")} class={`flex flex-col gap-2 p-3 ${wide() ? "w-72" : "w-full flex-1"}`}>
    <Text class="text-lg font-semibold">{label("智能体", "Agents")}</Text>
    <Button onPress={refresh} disabled={loading()} accessibilityLabel={label("刷新智能体", "Refresh agents")}><Text>{label("刷新", "Refresh")}</Text></Button>
    <AgentManage sdk={sdk} action="create" onChanged={(roster, id) => acceptRoster(roster, id)} />
    <If when={agents() !== null && bindings() !== null}>
      <View class="flex-row flex-wrap gap-2">{CATEGORIES.map((kind) => <Button selected={category() === kind} accessibilityState={{ selected: category() === kind }} class="selected:bg-sidebar-accent" onPress={() => category.set(kind)}><Text>{kind}</Text></Button>)}</View>
    </If>
    <If when={failed()}><Text class="text-destructive">Agent directory is unavailable.</Text></If>
    <If when={loading() && agents() === null}><Text class="text-muted-foreground">Loading agents…</Text></If>
    <If when={agents()}>{(rows) => <List each={directoryRows(rows())} keyExtractor={(agent) => agent.id}
      empty={<Text class="text-muted-foreground">{rows().length ? "No agents in this category" : "No agents"}</Text>} class="flex-1">
      {(agent) => <NavigationRow label={`Open agent ${agent().name || agent().id}`} selected={selected()?.id === agent().id} onPress={() => { if (selected()?.id === agent().id) compactDetail.set(true); else void open(agent()); }} class="justify-start border-b border-border">
        <View class="flex-1 gap-1 py-2">
          <Text class="font-semibold text-foreground">{[agent().emoji, agent().name || agent().id].filter(Boolean).join(" ")}</Text>
          <If when={bindings()?.get(agent().id)?.length}><Text class="text-muted-foreground">{bindings()?.get(agent().id)?.join(" · ")}</Text></If>
          <If when={agent().is_default}><Text class="text-muted-foreground">Default agent</Text></If>
          <If when={agent().description}><Text class="text-foreground">{agent().description}</Text></If>
          <If when={agent().model}><Text class="text-muted-foreground">{agent().model}</Text></If>
        </View>
      </NavigationRow>}
    </List>}</If>
    <If when={agents()}>{(roster) => <View class="mt-auto border-t border-border pt-3"><Text class="text-sm text-muted-foreground">{label("默认智能体", "Default agent")}</Text>
      <Button disabled={loading() || defaultBusy()} accessibilityLabel={label("更改默认智能体", "Change default agent")} onPress={() => defaultMenu.set(!defaultMenu())}>
        <Text>{roster().find((item) => item.id === defaultAgent())?.name || defaultAgent() || label("选择", "Choose")}</Text>
      </Button>
      <If when={managementError()}><Text class="text-destructive">{managementError()}</Text></If>
      <If when={defaultMenu()}><Scroll class="h-40">{roster().map((item) => <Button disabled={loading() || defaultBusy() || defaultAgent() === item.id} accessibilityLabel={`Set ${item.name || item.id} as default`} onPress={() => { defaultMenu.set(false); void setDefault(item.id); }}><Text>{item.name || item.id}</Text></Button>)}</Scroll></If>
    </View>}</If>
  </PaneFrame></If>
    <Each of={selected() ? [selected()!] : []} key={(agent) => agent.id}>{(agent) => <If when={wide() || compactDetail()}><PaneFrame role="detail" label={label("智能体详情", "Agent details")} testID="agent-detail-pane" class="flex-1 gap-3 p-4">
      <View class="flex-row items-center gap-3">
        <If when={!wide()}><Button onPress={() => compactDetail.set(false)}><Text>{label("返回目录", "All agents")}</Text></Button></If>
        <Text class="flex-1 text-lg font-semibold text-foreground">{detail()?.definition.name || agent().name || agent().id}</Text>
      </View>
      <If when={!agent().is_default}><AgentManage sdk={sdk} agent={agent()} action="delete" onChanged={(roster) => acceptRoster(roster)} /></If>
      <PanelTabs label={label("智能体详情", "Agent details")} select={(next) => page.set(next as DetailPage)} selected={page() === "settings" ? "overview" : page()} items={[
        { key: "overview", label: label("概览", "Overview"), accessibilityLabel: label("智能体概览", "Agent overview") },
        { key: "files", label: label("文件", "Files"), accessibilityLabel: label("智能体工作区文件", "Agent workspace files") },
        { key: "skills", label: label("技能", "Skills"), accessibilityLabel: label("智能体技能", "Agent skills") },
        { key: "channels", label: label("通道", "Channels"), accessibilityLabel: label("智能体通道", "Agent channels") },
        { key: "teams", label: label("团队", "Teams"), accessibilityLabel: label("智能体团队", "Agent teams") },
      ]} />
      <If when={page() === "overview"}><Scroll class="flex-1"><View class="gap-2">
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={() => openSessions(agent())}><Text>{label("智能体会话", "Agent sessions")}</Text></Button>
          <Button onPress={() => openDashboard(agent(), "jobs")}><Text>{label("智能体计划任务", "Agent scheduled jobs")}</Text></Button>
          <Button onPress={() => openDashboard(agent(), "trace")}><Text>{label("智能体追踪", "Agent trace")}</Text></Button>
        </View>
        <If when={linkError()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
        <AgentManage sdk={sdk} agent={agent()} onChanged={(roster, id) => acceptRoster(roster, id)} />
        <If when={detailFailed()}><Text class="text-destructive">Agent details are unavailable.</Text><Button onPress={() => void open(agent())}><Text>Retry details</Text></Button></If>
        <If when={detail() === null && !detailFailed()}><Text class="text-muted-foreground">Loading agent details…</Text></If>
        <If when={detail()}>{(record) => <View class="gap-2">
          <Text class="text-muted-foreground">{record().definition.id}</Text>
          <If when={record().definition.identity?.description}><Text class="text-foreground">{record().definition.identity?.description}</Text></If>
          <Text class="text-foreground">Model · {modelLabel(record().definition.model)}</Text>
          <Text class="text-foreground">Workspace files · {record().file_count}</Text>
          <Button onPress={() => page.set("settings")}><Text>Edit Agent settings</Text></Button>
        </View>}</If>
      </View></Scroll></If>
      <If when={page() === "settings" ? detail() : null}>{(record) => <AgentSettings sdk={sdk} definition={record().definition} onClose={() => { page.set("overview"); void open(agent()); void refresh(); }} />}</If>
      <If when={page() === "files"}><AgentFiles sdk={sdk} agentId={agent().id} /></If>
      <If when={page() === "skills"}><AgentSkills sdk={sdk} agentId={agent().id} /></If>
      <If when={page() === "channels"}><Each of={[bindingRevision()]} key={(revision) => revision}>{() => <AgentLinks sdk={sdk} agentId={agent().id} page="channels" />}</Each></If>
      <If when={page() === "teams"}><AgentLinks sdk={sdk} agentId={agent().id} page="teams" /></If>
    </PaneFrame></If>}</Each>
  </View>;
}
