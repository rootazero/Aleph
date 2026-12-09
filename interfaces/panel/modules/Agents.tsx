import { batch, cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, untracked, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { PaneFrame, NavigationRow, PANEL_NAVIGATION } from "../shell/PanelChrome";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { PANEL_PAGE_BODY, PanelAction, PanelTabs } from "../shell/panelLook";
import { SettingsSelect } from "../shell/SettingsSelect";
import { SettingsBadge } from "../shell/SettingsRows";
import { type AgentRoute, type AgentTab, type PanelSdk, RpcError } from "../shell/sdk";
import { AgentFiles } from "./AgentFiles";
import { AgentChannels, AgentTeams, readAgentBindings } from "./AgentLinks";
import { AgentManage, type AgentMutation } from "./AgentManage";
import { createAgentOptions, createAgentSettingsState, type AgentDefinition, AgentSettings } from "./AgentSettings";
import { AgentSkills } from "./AgentSkills";

type AgentSummary = { id: string; name: string | null; emoji?: string | null; description: string | null; model: string | null; is_default: boolean };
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
  setSidebarContent?: SetWorkbenchSidebarContent;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const { sdk } = props;
  const options = createAgentOptions(sdk);
  const settingsPending = signal(false);
  const agents = signal<AgentSummary[] | null>(null);
  const bindings = signal<Map<string, string[]> | null>(null);
  const category = signal<Category>("All");
  const bindingError = signal<"denied" | "failed" | null>(null);
  const bindingsSettled = signal(true);
  const loading = signal(false);
  const failed = signal(false);
  const selected = signal<AgentSummary | null>(null);
  const compactDetail = signal(false);
  const defaultAgent = signal<string | null>(null);
  const categoryLabel = (kind: Category) => label({ All: "全部", Channel: "通道", Standalone: "独立" }[kind], kind);
  const writesLocked = () => mutationPending() || settingsPending();
  const controlsLocked = () => loading() || writesLocked();
  const mutationPending = signal(false);
  const managementError = signal<string | null>(null);
  const detail = signal<AgentDetail | null>(null);
  const detailFailed = signal(false);
  const page = signal<AgentTab>("overview");
  const linkError = signal<string | null>(null);
  const linkedAgent = () => props.route?.()?.agent;
  const missingAgent = () => {
    const id = linkedAgent();
    const roster = agents();
    return !failed() && id !== undefined && roster !== null && !roster.some((agent) => agent.id === id);
  };
  let navigationRevision = 0;
  let mounted = true;
  let detailRead = 0;
  let rosterRead = 0;
  cleanup(() => { mounted = false; detailRead++; rosterRead++; });
  const active = () => mounted && sdk.active();

  const settings = new Map<string, ReturnType<typeof createAgentSettingsState>>();
  const definitionRevision = new Map<string, number>();
  function admitMutation(kind: "settings" | "directory") {
    if (mutationPending() || settingsPending() || !active()) return false;
    if (kind === "settings") settingsPending.set(true);
    else mutationPending.set(true);
    return true;
  }

  function settingsFor(definition: AgentDefinition) {
    let state = settings.get(definition.id);
    if (!state) {
      state = createAgentSettingsState({
        sdk,
        definition,
        options,
        chinese: props.chinese,
        active: () => active() && settings.get(definition.id) === state,
        beginWrite: () => {
          if (!admitMutation("settings")) return false;
          definitionRevision.set(definition.id, (definitionRevision.get(definition.id) ?? 0) + 1);
          return true;
        },
        endWrite: () => {
          settingsPending.set(false);
          for (const [id, owner] of settings) {
            if (id !== selected()?.id && !owner.saving() && !owner.acknowledged()) settings.delete(id);
          }
        },
        onConfirmed: (confirmed) => {
          if (!active()) return;
          definitionRevision.set(confirmed.id, (definitionRevision.get(confirmed.id) ?? 0) + 1);
          detail.update((current) => current?.definition.id === confirmed.id
            ? { ...current, definition: confirmed }
            : current);
          agents.update((rows) => rows?.map((row) => row.id === confirmed.id ? {
            ...row,
            name: confirmed.name ?? null,
            emoji: confirmed.identity?.emoji ?? null,
            description: confirmed.identity?.description ?? null,
            model: modelLabel(confirmed.model),
          } : row) ?? null);
        },
      });
      settings.set(definition.id, state);
    }
    return state;
  }

  const directoryRows = (rows: AgentSummary[]) => {
    const kind = category();
    const channels = bindings();
    if (!channels || kind === "All") return rows;
    return rows.filter((agent) => Boolean(channels.get(agent.id)?.length) === (kind === "Channel"));
  };
  const wide = () => horizontalSizeClass() !== "compact";

  function select(agent: AgentSummary | null, tab: AgentTab = page()) {
    navigationRevision++;
    if (props.navigate) {
      props.navigate(agent ? { module: "aleph:agents", agent: agent.id, tab } : { module: "aleph:agents" });
    } else if (agent) {
      if (selected()?.id === agent.id) {
        page.set(tab);
        compactDetail.set(true);
      } else void open(agent, true, tab);
    } else compactDetail.set(false);
  }

  function openSessions(agent: AgentSummary) {
    navigationRevision++;
    linkError.set(null);
    const filter = { filter_agent_id: agent.id };
    const opened = horizontalSizeClass() === "compact"
      ? sdk.navigate("aleph:overview", { section: "sessions", ...filter })
      : sdk.navigate("aleph:chat", filter);
    if (!opened) {
      linkError.set(label("会话工作区不可用。", "The sessions workspace is unavailable."));
    }
  }
  function openDashboard(agent: AgentSummary, section: "jobs" | "trace") {
    navigationRevision++;
    linkError.set(null);
    if (!sdk.navigate("aleph:overview", { section, agent_id: agent.id })) linkError.set(label("概览工作区不可用。", "The Dashboard workspace is unavailable."));
  }

  async function open(agent: AgentSummary | null, reveal = true, tab: AgentTab = "overview") {
    const changed = agent?.id !== selected()?.id;
    if (changed) {
      const previous = selected()?.id;
      const owner = previous ? settings.get(previous) : undefined;
      if (previous && owner && !owner.saving() && !owner.acknowledged()) settings.delete(previous);
    }
    const read = ++detailRead;
    const revision = agent ? definitionRevision.get(agent.id) ?? 0 : 0;
    batch(() => {
      selected.set(agent);
      if (changed) {
        page.set(tab);
        linkError.set(null);
        detail.set(null);
        detailFailed.set(false);
      }
      if (agent && reveal) compactDetail.set(true);
      if (!agent) detail.set(null);
    });
    if (!agent) return;
    try {
      const response = await sdk.invoke("agents.get", { id: agent.id }) as AgentDetail | null;
      if (response?.definition.id !== agent.id) throw new Error("Missing agent details");
      if (read === detailRead && active() && selected()?.id === agent.id) {
        const owner = settings.get(agent.id);
        const authoritative = owner && (owner.saving() || owner.acknowledged() || revision !== (definitionRevision.get(agent.id) ?? 0))
          ? owner.baseline() : response.definition;
        if (owner && authoritative === response.definition) owner.acceptDefinition(authoritative, owner.patch());
        detail.set({ ...response, definition: authoritative });
        detailFailed.set(false);
      }
    } catch {
      if (read === detailRead && active() && selected()?.id === agent.id) detailFailed.set(true);
    }
  }

  function clearDirectory(revoked = false) {
    if (revoked) {
      // Retiring owners also invalidates their asynchronous settings callbacks.
      settings.clear();
      definitionRevision.clear();
    }
    void open(null, false);
    agents.set(null); defaultAgent.set(null); compactDetail.set(false);
    detailFailed.set(false); bindings.set(null); category.set("All"); page.set("overview");
    bindingError.set(null); linkError.set(null); failed.set(true);
  }

  async function refreshBindings(read: number) {
    bindingsSettled.set(false);
    bindings.set(null);
    bindingError.set(null);
    try {
      const channels = await readAgentBindings(sdk);
      if (read === rosterRead && active() && !failed()) bindings.set(channels);
    } catch (cause) {
      if (read === rosterRead && active()) {
        bindings.set(null);
        category.set("All");
        bindingError.set(cause instanceof RpcError && cause.code === -32000 ? "denied" : "failed");
      }
    } finally {
      if (read === rosterRead && active()) bindingsSettled.set(true);
    }
  }

  async function refresh(preferredId?: string, reloadId?: string, preferredNavigation?: number, mutationRead = false, verify?: (rows: AgentSummary[]) => boolean) {
    if (!active() || ((mutationPending() || settingsPending()) && !mutationRead)) return null;
    const read = ++rosterRead;
    const revisions = new Map(definitionRevision);
    loading.set(true); failed.set(false);
    if (!mutationRead) void refreshBindings(read);
    try {
      const roster = await sdk.invoke("agents.list") as Roster;
      if (!Array.isArray(roster.agents)) throw new Error("Invalid Agent roster");
      if (read === rosterRead && active()) {
        // An acknowledged write publishes only a roster satisfying its postcondition.
        if (verify && !verify(roster.agents)) throw new Error("Agent change not in verified roster");
        if (mutationRead) void refreshBindings(read);
        roster.agents = roster.agents.map((row) => {
          if ((revisions.get(row.id) ?? 0) === (definitionRevision.get(row.id) ?? 0)) return row;
          const current = agents()?.find((item) => item.id === row.id);
          return current ? { ...row, name: current.name, emoji: current.emoji, description: current.description, model: current.model } : row;
        });
        const ids = new Set(roster.agents.map((row) => row.id));
        for (const id of settings.keys()) if (!ids.has(id)) settings.delete(id);
        for (const id of definitionRevision.keys()) if (!ids.has(id)) definitionRevision.delete(id);
        agents.set(roster.agents);
        defaultAgent.set(roster.agents.find((item) => item.is_default)?.id ?? null);
        const current = selected();
        const preferred = preferredNavigation === navigationRevision ? preferredId : undefined;
        const target = roster.agents.find((item) => item.id === (preferred ?? current?.id));
        if (target) {
          if (target.id !== current?.id || target.id === reloadId) {
            void open(target, target.id !== current?.id, target.id === current?.id ? page() : "overview");
          } else selected.set(target);
        } else {
          void open(null, false);
          compactDetail.set(false);
          const first = !linkedAgent() && wide() && (category() === "All" || bindingsSettled()) ? directoryRows(roster.agents)[0] : null;
          if (first) void open(first);
        }
        return roster.agents;
      }
    } catch (cause) {
      if (read !== rosterRead || !active()) return;
      const revoked = cause instanceof RpcError && (cause.code === -32000 || cause.code === -32008);
      if (revoked) clearDirectory(true);
      if (mutationRead) throw cause;
      // An older transient failure cannot erase a settings transaction admitted
      // after this read. Authorization refusals still clear the visible roster.
      const settingsAdvanced = [...definitionRevision].some(([id, revision]) => revision !== (revisions.get(id) ?? 0));
      if (!revoked && !settingsAdvanced) clearDirectory();
    } finally { if (read === rosterRead && active()) loading.set(false); }
    return null;
  }

  async function mutate(request: AgentMutation): Promise<boolean> {
    if (!admitMutation("directory")) return false;
    managementError.set(null);
    // Retire every read admitted before this write. Only post-ack reads may publish.
    ++rosterRead;
    loading.set(false);
    const navigation = navigationRevision;
    const { action, id, name, archetype } = request;
    const operation = {
      create: { method: "agents.create", params: { id, name: name || null, archetype } },
      delete: { method: "agents.delete", params: { id } },
      default: { method: "agents.set_default", params: { id } },
    }[action];
    try {
      const result = await sdk.invoke(operation.method, operation.params) as { success?: boolean; id?: string };
      if (!active()) return false;
      if (result.success !== true || (action === "create" && result.id !== id)) throw new Error("Agent change unconfirmed");
      const preferred = action === "create" && navigation === navigationRevision ? id : undefined;
      const verify = (rows: AgentSummary[]) => {
        const verified = rows.find((item) => item.id === id);
        return (action === "delete" ? !verified : Boolean(verified))
          && (action !== "default" || verified?.is_default === true);
      };
      const rows = await refresh(props.navigate ? undefined : preferred, undefined, navigation, true, verify);
      if (!active()) return false;
      if (!rows) throw new Error("Agent change not in verified roster");
      if (props.navigate && navigation === navigationRevision) {
        if (preferred) props.navigate({ module: "aleph:agents", agent: preferred, tab: "overview" });
        else if (action === "delete" && linkedAgent() === id) props.navigate({ module: "aleph:agents" });
      }
      return true;
    } catch (cause) {
      if (active()) {
        if (!failed() && !bindingsSettled()) void refreshBindings(rosterRead);
        managementError.set(cause instanceof RpcError && cause.code === -32000
          ? label("需要管理员权限才能管理智能体。", "Agent management requires administrator permission.")
          : action === "default" ? label("未能确认默认智能体。请刷新目录后重试。", "Default update unconfirmed. Refresh the directory before retrying.")
          : label("未能确认智能体变更。请刷新目录后重试。", "Could not confirm the Agent change. Refresh the directory before retrying."));
      }
      return false;
    } finally { if (active()) mutationPending.set(false); }
  }

  let routedAgent: string | undefined;
  let routedTab: AgentTab | undefined;
  if (props.route) effect(() => {
    const route = props.route?.();
    if (route?.agent !== routedAgent || route?.tab !== routedTab) {
      routedAgent = route?.agent;
      routedTab = route?.tab;
      navigationRevision++;
    }
    const roster = agents();
    if (route?.agent && roster === null) return;
    const agent = roster?.find((candidate) => candidate.id === route?.agent);
    untracked(() => {
      if (agent) {
        const tab = route?.tab ?? "overview";
        if (selected()?.id === agent.id) {
          page.set(tab);
          compactDetail.set(true);
        } else void open(agent, true, tab);
      } else {
        if (route?.agent) void open(null, false);
        compactDetail.set(false);
      }
    });
  });

  effect(() => {
    const rows = agents();
    const current = selected();
    const first = rows ? directoryRows(rows)[0] : undefined;
    if (!linkedAgent() && wide() && !loading() && !mutationPending() && (category() === "All" || bindingsSettled()) && first && !rows?.some((item) => item.id === current?.id)) {
      untracked(() => { void open(first); });
    }
  });

  void refresh();

  const publishedSidebar = () => wide() ? props.setSidebarContent : undefined;
  const directory = (workbench: boolean) => <View role="navigation" accessibilityLabel={label("智能体目录", "Agent directory")}
    class={`min-w-0 min-h-0 flex flex-col gap-2 p-3 ${workbench ? "flex-1" : `${PANEL_NAVIGATION} ${wide() ? "w-72" : "w-full flex-1"}`}`}>
    <View class="flex-row items-center justify-between gap-2">
      <Text class="font-semibold text-foreground">{label("智能体", "Agents")}</Text>
      <PanelAction onPress={() => void refresh()} disabled={controlsLocked()}
        accessibilityLabel={label("刷新智能体", "Refresh agents")}>
        <Text>{label("刷新", "Refresh")}</Text>
      </PanelAction>
    </View>
    <AgentManage action="create" chinese={props.chinese} pending={writesLocked} mutate={mutate} />
    <If when={agents() !== null && bindings() !== null}>
      <If when={wide()} else={<Scroll horizontal class="shrink-0">
        <View class="flex-row gap-2">{CATEGORIES.map((kind) => <PanelAction selected={category() === kind}
          accessibilityState={{ selected: category() === kind }} onPress={() => category.set(kind)}>
          <Text>{categoryLabel(kind)}</Text>
        </PanelAction>)}</View>
      </Scroll>}>
        <SettingsSelect label={label("智能体分类", "Agent category")} value={category()}
          items={CATEGORIES.map((kind) => ({ value: kind, title: categoryLabel(kind) }))}
          disabled={false} onChange={(value) => {
            const next = CATEGORIES.find((kind) => kind === value);
            if (next) category.set(next);
          }} />
      </If>
    </If>
    <If when={failed()}><Text class="text-destructive">{label("无法加载智能体目录。", "Agent directory is unavailable.")}</Text></If>
    <If when={missingAgent()}><Text class="text-muted-foreground">{label("找不到链接中的智能体。", "The linked agent is unavailable.")}</Text></If>
    <If when={loading() && agents() === null}><Text class="text-muted-foreground">{label("正在加载智能体…", "Loading agents…")}</Text></If>
    <If when={agents()}>{(rows) => <List each={directoryRows(rows())} keyExtractor={(agent) => agent.id}
      empty={<Text class="text-muted-foreground">{rows().length ? label("此分类没有智能体", "No agents in this category") : label("没有智能体", "No agents")}</Text>} class="flex-1">
      {(agent) => <NavigationRow label={label(`打开智能体 ${agent().name || agent().id}`, `Open agent ${agent().name || agent().id}`)}
        selected={selected()?.id === agent().id} onPress={() => select(agent(), selected()?.id === agent().id ? page() : "overview")}>
        <If when={agent().emoji}><Text class="shrink-0">{agent().emoji}</Text></If>
        <Text class="min-w-0 flex-1 truncate text-foreground">{agent().name || agent().id}</Text>
        <If when={bindings()?.get(agent().id)?.length}><Text class="max-w-20 truncate rounded-(--radius) bg-muted px-1 text-xs text-muted-foreground"
          accessibilityLabel={bindings()?.get(agent().id)?.join(" · ")}>{bindings()?.get(agent().id)?.join(" · ")}</Text></If>
        <If when={agent().is_default}><Text class="text-amber-500" accessibilityLabel={label("默认智能体", "Default agent")}>★</Text></If>
        <If when={!wide()}><Text class="text-muted-foreground" accessibilityElementsHidden>›</Text></If>
      </NavigationRow>}
    </List>}</If>
    <If when={agents()}>{(roster) => <View class="mt-auto gap-1 border-t border-border pt-2">
      <Text class="text-sm text-muted-foreground">{label("默认智能体", "Default agent")}</Text>
      <SettingsSelect label={label("更改默认智能体", "Change default agent")} value={defaultAgent()}
        placeholder={label("选择", "Choose")} disabled={controlsLocked() || roster().length === 0}
        items={roster().map((item) => ({ value: item.id, title: item.name || item.id }))}
        onChange={(id) => { if (id && id !== defaultAgent()) void mutate({ action: "default", id }); }} />
    </View>}</If>
  </View>;
  effect(() => {
    const publish = publishedSidebar();
    if (!publish) return;
    publish(() => directory(true));
    return () => publish(null);
  });

  return <View class={PANEL_PAGE_BODY}>
    <If when={managementError()}><Text class="text-destructive">{managementError()}</Text></If>
    <View class="flex-1 min-h-0 flex-row">
    <If when={!publishedSidebar() && (wide() || !compactDetail())}>{() => directory(false)}</If>
    <Each of={selected() ? [selected()!] : []} key={(agent) => agent.id}>{(agent) => <If when={wide() || compactDetail()}><PaneFrame role="detail" label={label("智能体详情", "Agent details")} testID="agent-detail-pane" class="flex-1 gap-3 p-4">
      <View class="flex-row items-center gap-3">
        <If when={!wide()}><Button onPress={() => select(null)}><Text>{label("返回目录", "All agents")}</Text></Button></If>
        <If when={detail()?.definition.identity?.emoji || agent().emoji}>
          <Text class="text-xl">{detail()?.definition.identity?.emoji || agent().emoji}</Text>
        </If>
        <Text class="min-w-0 flex-1 truncate text-lg font-semibold text-foreground">{detail()?.definition.name || agent().name || agent().id}</Text>
        <If when={agent().is_default}><SettingsBadge label={label("★ 默认", "★ Default")} tone="positive" /></If>
        <If when={!wide() && !agent().is_default}>
          <PanelAction disabled={controlsLocked()} onPress={() => void mutate({ action: "default", id: agent().id })}>
            <Text>{label("设为默认", "Set default")}</Text>
          </PanelAction>
        </If>
      </View>
      <If when={!agent().is_default}><AgentManage agent={agent()} action="delete" chinese={props.chinese}
        pending={writesLocked} mutate={mutate} /></If>
      <PanelTabs<AgentTab> label={label("智能体详情", "Agent details")} select={(next) => select(agent(), next)} selected={page()} items={[
        { key: "overview", label: label("概览", "Overview"), accessibilityLabel: label("智能体概览", "Agent overview") },
        { key: "files", label: label("文件", "Files"), accessibilityLabel: label("智能体工作区文件", "Agent workspace files") },
        { key: "skills", label: label("技能", "Skills"), accessibilityLabel: label("智能体技能", "Agent skills") },
        { key: "channels", label: label("通道", "Channels"), accessibilityLabel: label("智能体通道", "Agent channels") },
        { key: "teams", label: label("团队", "Teams"), accessibilityLabel: label("智能体团队", "Agent teams") },
      ]} />
      <If when={page() === "overview"}>
        <View class="flex-1 min-h-0 gap-2">
          <View class="flex-row flex-wrap gap-2">
            <Button onPress={() => openSessions(agent())}><Text>{label("智能体会话", "Agent sessions")}</Text></Button>
            <Button onPress={() => openDashboard(agent(), "jobs")}><Text>{label("智能体计划任务", "Agent scheduled jobs")}</Text></Button>
            <Button onPress={() => openDashboard(agent(), "trace")}><Text>{label("智能体追踪", "Agent trace")}</Text></Button>
          </View>
          <If when={linkError()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
          <If when={detail()}>{(record) => <View>
            <Text class="text-muted-foreground">{record().definition.id}</Text>
            <Text class="text-muted-foreground">{label(`工作区文件 · ${record().file_count}`, `Workspace files · ${record().file_count}`)}</Text>
            <If when={record().definition.model}>
              <Text class="text-muted-foreground">{modelLabel(record().definition.model)}</Text>
            </If>
          </View>}</If>
          <If when={detailFailed()}>
            <Text class="text-destructive">{label("无法加载智能体详情。", "Agent details are unavailable.")}</Text>
            <PanelAction onPress={() => void open(agent())}><Text>{label("重试详情", "Retry details")}</Text></PanelAction>
          </If>
          <If when={detail() === null && !detailFailed()}>
            <Text class="text-muted-foreground">{label("正在加载智能体详情…", "Loading agent details…")}</Text>
          </If>
          <Each of={detail()?.definition.id === agent().id ? [detail()!.definition] : []} key={(definition) => definition.id}>
            {(definition) => <View class="flex-1 min-h-0">
              <AgentSettings state={settingsFor(definition())} chinese={props.chinese} pending={writesLocked} />
            </View>}
          </Each>
        </View>
      </If>
      <If when={page() === "files"}><AgentFiles sdk={sdk} agentId={agent().id} chinese={props.chinese} /></If>
      <If when={page() === "skills"}><AgentSkills sdk={sdk} agentId={agent().id} chinese={props.chinese} /></If>
      <If when={page() === "channels"}><AgentChannels chinese={props.chinese}
        channels={bindings()?.get(agent().id) ?? []} loading={!bindingsSettled()} error={bindingError()}
        retry={() => void refresh()} /></If>
      <If when={page() === "teams"}><AgentTeams sdk={sdk} agentId={agent().id} chinese={props.chinese} /></If>
    </PaneFrame></If>}</Each>
    </View>
  </View>;
}
