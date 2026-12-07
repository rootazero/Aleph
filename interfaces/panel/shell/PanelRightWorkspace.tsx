import { cleanup, effect, horizontalSizeClass, Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { Capabilities } from "../modules/Capabilities";
import { Subagents } from "../modules/Subagents";
import { Teams } from "../modules/Teams";
import type { TeamConversation } from "../modules/chat/TeamConversation";
import { CanvasLibrary } from "../modules/chat/CanvasLibrary";
import { ConversationFiles } from "../modules/chat/ConversationFiles";
import { BrowserWorkspace, type BrowserWorkspaceTab } from "../modules/chat/BrowserWorkspace";
import { createExecutionApprovals, ExecutionApprovalList } from "../modules/chat/ExecutionApprovals";
import { WorkspaceTray } from "../modules/chat/WorkspaceTray";
import { PANEL_CONTROL, PanelOverlaySurface, PanelTabs } from "./panelLook";
import { WorkspacePane } from "./WorkspacePane";
import type { PanelSdk } from "./sdk";
import type { PanelTab } from "./view";

const SLOT_IDS = ["subagents", "artifacts", "tray", "capabilities", "browser", "approvals"] as const;
type SlotId = typeof SLOT_IDS[number];

function isBrowserTabs(value: unknown): value is { type: "tabs"; tabs: BrowserWorkspaceTab[] } {
  const tabs = (value as { type?: unknown; tabs?: unknown } | null)?.tabs;
  return (value as { type?: unknown } | null)?.type === "tabs" && Array.isArray(tabs) && tabs.every((tab) =>
    typeof tab?.id === "string" && Number.isSafeInteger(tab.generation) &&
    typeof tab.engine === "string" && typeof tab.url === "string");
}

export function PanelRightWorkspace(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  conversationKey: () => string | null;
  team: () => TeamConversation | null;
  width: () => number | null;
  changeWidth: (width: number | null) => void;
  preferredSlot: () => string | null;
  changeSlot: (slot: SlotId) => void;
  tabs: () => PanelTab[];
  clearConversationKey: () => void;
  clearTeam: () => void;
  children: JSX.Element;
}) {
  const compact = () => horizontalSizeClass() === "compact";
  const openOverride = signal<boolean | null>(null);
  const open = () => openOverride() ?? !compact();
  let openButton: ViewRef | undefined;
  let focusFrame = 0;
  const browserState = signal<"checking" | "available" | "unavailable">("checking");
  const browserTabs = signal<BrowserWorkspaceTab[]>([]);
  const browserSelection = signal<string | null>(null);
  const browserAvailable = () => browserState() === "available";
  const approvals = createExecutionApprovals(props.sdk);
  const approvalVisible = () => approvals.entries().length > 0;
  const conversationKey = () => props.conversationKey();
  const connection = () => props.sdk.connection();
  let binding: object | null = null;
  let probe = 0;
  let sessionValidation = 0;
  let disposed = false;

  const visibleSlots = () => [
    "subagents" as const,
    "artifacts" as const,
    ...(connection().workspace_tray && connection().state === "connected" ? ["tray" as const] : []),
    ...(props.tabs().length > 0 ? ["capabilities" as const] : []),
    ...(browserState() === "available" ? ["browser" as const] : []),
    ...(approvalVisible() ? ["approvals" as const] : []),
  ];

  async function checkBrowser() {
    const state = connection();
    const request = ++probe;
    const scope = props.sdk.connectionScope();
    if (binding !== scope) browserSelection.set(null);
    binding = scope;
    browserState.set("checking");
    browserTabs.set([]);
    if (state.state !== "connected" || state.native_browser_workspace !== true) {
      binding = null;
      browserState.set("unavailable");
      return;
    }
    try {
      const result = await props.sdk.invokeOnConnection("browser.workspace", { action: "list" });
      if (disposed || request !== probe || !props.sdk.active() || props.sdk.connectionScope() !== scope ||
          props.sdk.connection().state !== "connected") return;
      if (!isBrowserTabs(result) || result.tabs.length === 0) {
        browserState.set("unavailable");
        return;
      }
      if (!result.tabs.some((tab) => tab.id === browserSelection())) browserSelection.set(null);
      browserTabs.set(result.tabs);
      browserState.set("available");
    } catch {
      if (disposed || request !== probe || !props.sdk.active() || props.sdk.connectionScope() !== scope) return;
      browserState.set("unavailable");
    }
  }

  const stopConnection = props.sdk.subscribe(() => {
    const state = connection();
    if (state.state !== "connected" || state.native_browser_workspace !== true) {
      probe++;
      binding = null;
      browserSelection.set(null);
      browserTabs.set([]);
      browserState.set("unavailable");
    } else if (binding !== props.sdk.connectionScope()) {
      void checkBrowser();
    }
  });
  void checkBrowser();
  function validateConversation(key: string) {
    const request = ++sessionValidation;
    const scope = props.sdk.connectionScope();
    void props.sdk.invoke("sessions.list").then((value) => {
      const result = value as { sessions?: { key?: unknown }[] } | null;
      if (disposed || request !== sessionValidation || !props.sdk.active() || props.sdk.connectionScope() !== scope ||
          conversationKey() !== key || !Array.isArray(result?.sessions)) return;
      if (!result.sessions.some((session) => session.key === key)) props.clearConversationKey();
    }).catch(() => {});
  }
  effect(() => {
    const key = conversationKey();
    if (key) validateConversation(key);
  });
  const stopSessionUpdates = props.sdk.on("stream.session_updated", ({ data }) => {
    const key = conversationKey();
    if (key && (data as { session_key?: unknown } | null)?.session_key === key) validateConversation(key);
  });
  let teamValidation = 0;
  const stopTeamUpdates = props.sdk.on("team.changed", ({ data }) => {
    const event = data as { team_id?: unknown; change?: unknown } | null;
    const id = props.team()?.id;
    if (!id || event?.team_id !== id) return;
    const request = ++teamValidation;
    if (event?.change === "deleted") {
      props.clearTeam();
      return;
    }
    const scope = props.sdk.connectionScope();
    const current = () => !disposed && request === teamValidation && props.sdk.active() &&
      props.sdk.connectionScope() === scope && props.team()?.id === id;
    void props.sdk.invokeOnConnection("teams.get", { team_id: id, include_tasks: false }).then((result) => {
      if (current() && (result as { team?: { id?: unknown } } | null)?.team?.id !== id) props.clearTeam();
    }).catch(() => { if (current()) props.clearTeam(); });
  });
  cleanup(() => {
    disposed = true;
    sessionValidation++;
    teamValidation++;
    probe++;
    cancelAnimationFrame(focusFrame);
    stopConnection();
    stopSessionUpdates();
    stopTeamUpdates();
  });

  const selected = () => visibleSlots().find((slot) => slot === props.preferredSlot()) ?? "subagents";

  const slotLabel = (slot: SlotId) => ({
    subagents: props.chinese() ? "子代理" : "Subagents",
    artifacts: props.chinese() ? "制品" : "Artifacts",
    tray: props.chinese() ? "托盘" : "Tray",
    capabilities: props.chinese() ? "能力" : "Capabilities",
    browser: props.chinese() ? "浏览器" : "Browser",
    approvals: props.chinese() ? "审批" : "Approvals",
  })[slot];
  const close = () => {
    openOverride.set(false);
    cancelAnimationFrame(focusFrame);
    focusFrame = requestAnimationFrame(() => openButton?.focus());
  };
  const browserPane = () => (
    <BrowserWorkspace sdk={props.sdk} selectedTab={browserSelection()} onSelectTab={browserSelection.set}
      initialTabs={browserTabs()} onBinding={(available, tabs) => {
        if (!available || (tabs && tabs.length === 0)) {
          browserSelection.set(null);
          browserTabs.set([]);
          browserState.set("unavailable");
        } else if (tabs) browserTabs.set(tabs);
      }} />
  );
  const activePane = () => (
    <View class="min-h-0 min-w-0 flex-1">
      <PanelTabs label={props.chinese() ? "工作区" : "Workspace"} selected={selected()} select={props.changeSlot}
        items={visibleSlots().map((key) => ({ key, label: slotLabel(key) }))} />
      <If when={connection().state === "connected" && connection().native_browser_workspace && browserState() === "unavailable"}>
        <View class="shrink-0 p-2">
          <Button class={PANEL_CONTROL} onPress={() => void checkBrowser()}>
            <Text>{props.chinese() ? "刷新浏览器绑定" : "Refresh browser binding"}</Text>
          </Button>
        </View>
      </If>
      <View class="min-h-0 min-w-0 flex-1">
        <If when={selected() === "subagents"}>
          <Subagents sdk={props.sdk} onClose={close} />
        </If>
        <Artifacts hidden={!open() || selected() !== "artifacts"} sdk={props.sdk}
          chinese={props.chinese} conversationKey={conversationKey} team={props.team}
          browserAvailable={browserAvailable} browserPane={browserPane}
          openChat={() => {
            const team = props.team();
            const key = conversationKey();
            if (team) props.sdk.navigate("aleph:chat", { team_id: team.id, team_name: team.name });
            else if (key) props.sdk.navigate("aleph:chat", { session_key: key });
          }} openCanvas={(canvasId) => {
            const key = conversationKey();
            if (key) props.sdk.navigate("aleph:chat", { session_key: key, canvas_id: canvasId });
          }} />
        <If when={selected() === "tray"}>
          <WorkspaceTray sdk={props.sdk} chinese={props.chinese()} capacity={() => 0} attachmentTarget={() => null}
            attach={() => false} attached={() => {}} />
        </If>
        <If when={selected() === "capabilities"}>
          <Capabilities tabs={props.tabs()} chinese={props.chinese} />
        </If>
        <If when={open() && selected() === "browser" && browserAvailable()}>{browserPane}</If>
        <If when={selected() === "approvals"}>
          <Scroll class="min-h-0 flex-1 p-3">
            <ExecutionApprovalList state={approvals} showEmpty />
          </Scroll>
        </If>
      </View>
    </View>
  );

  return (
    <WorkspacePane open={open()} preferredWidth={props.width()} onCommitWidth={props.changeWidth}
      title={slotLabel(selected())} closeLabel={props.chinese() ? "关闭工作区" : "Close workspace"}
      closeText={props.chinese() ? "关闭" : "Close"} chinese={props.chinese()} close={close}
      main={<View class="min-h-0 min-w-0 flex-1">
        <If when={!open()}>
          <View class="shrink-0 flex-row items-center border-b border-border px-3 py-1.5">
            <Button ref={(node) => { openButton = node; }} class={PANEL_CONTROL} onPress={() => openOverride.set(true)}>
              <Text>{props.chinese() ? "打开工作区" : "Open workspace"}</Text>
            </Button>
          </View>
        </If>
        {props.children}
      </View>}>
      {compact() ? <PanelOverlaySurface class="min-h-0 min-w-0 flex-1">{activePane()}</PanelOverlaySurface> : activePane()}
    </WorkspacePane>
  );
}

type ArtifactPage = "files" | "canvas" | "deliverables" | "tasks" | "browser";

function Artifacts(props: {
  hidden: boolean;
  sdk: PanelSdk;
  chinese: () => boolean;
  conversationKey: () => string | null;
  team: () => TeamConversation | null;
  browserAvailable: () => boolean;
  browserPane: () => JSX.Element;
  openChat(): void;
  openCanvas(canvasId: string): void;
}) {
  const page = signal<ArtifactPage>("files");
  const current = () => {
    const selectedPage = page();
    if (selectedPage === "browser" && !props.browserAvailable()) return "files";
    if ((selectedPage === "deliverables" || selectedPage === "tasks") && !props.team()) return "files";
    return selectedPage;
  };
  const key = () => props.team() ? null : props.conversationKey();
  const teamRows = () => {
    const team = props.team();
    return !props.hidden && team ? [team] : [];
  };
  return (
    <View class={props.hidden ? "hidden" : "min-h-0 min-w-0 flex-1"}>
      <PanelTabs<ArtifactPage> label={props.chinese() ? "制品页面" : "Artifact pages"} selected={current()} select={page.set}
        items={[
          { key: "files", label: props.chinese() ? "文件" : "Files" },
          { key: "canvas", label: props.chinese() ? "画布" : "Canvas" },
          ...(props.team() ? [
            { key: "deliverables" as const, label: props.chinese() ? "交付物" : "Deliverables" },
            { key: "tasks" as const, label: props.chinese() ? "任务" : "Tasks" },
          ] : []),
          ...(props.browserAvailable() ? [{ key: "browser" as const, label: props.chinese() ? "浏览器" : "Browser" }] : []),
        ]} />
      <If when={key() || props.team()}>
        <Button class={`${PANEL_CONTROL} m-2 self-start`} onPress={props.openChat}>
          <Text>{props.chinese() ? "在对话中继续" : "Continue in Chat"}</Text>
        </Button>
      </If>
      <CanvasLibrary sdk={props.sdk} canSend={() => false} send={async () => "refused"}
        onOpenInChat={key() ? props.openCanvas : undefined} hidden={props.hidden || current() !== "canvas"} />
      <If when={!props.hidden && current() === "files"}>
        <If when={key()}>
          {(session) => <ConversationFiles sdk={props.sdk} sessionKey={session()} chinese={props.chinese()} />}
        </If>
        <If when={!key()}><View class="flex-1 items-center justify-center p-4">
          <Text class="text-muted-foreground">{props.chinese() ? "没有最近的对话文件。" : "No recent conversation files."}</Text>
        </View></If>
      </If>
      <If when={!props.hidden && current() === "browser"}>{props.browserPane}</If>
      <Each of={teamRows()} key={(team) => team.id}>{(team) => (
        <>
          <If when={current() === "tasks"}><Teams sdk={props.sdk} chinese={props.chinese} scopedTeam={team()} /></If>
          <If when={current() === "deliverables"}>
            <TeamDeliverables sdk={props.sdk} teamId={team().id} chinese={props.chinese} />
          </If>
        </>
      )}</Each>
    </View>
  );
}

type Deliverable = { artifact_id: string; title: string; agent_id: string; content: string };

function TeamDeliverables(props: { sdk: PanelSdk; teamId: string; chinese: () => boolean }) {
  const rows = signal<Deliverable[] | null>(null);
  const failed = signal(false);
  let request = 0;
  async function refresh() {
    const revision = ++request;
    const scope = props.sdk.connectionScope();
    const current = () => revision === request && props.sdk.active() && props.sdk.connectionScope() === scope;
    try {
      const result = await props.sdk.invokeOnConnection("teams.chat.thread", { team_id: props.teamId });
      if (!current()) return;
      const items = (result as { items?: unknown[] } | null)?.items;
      if (!Array.isArray(items)) throw new Error("Invalid team thread");
      rows.set(items.filter((item): item is Deliverable => {
        const row = item as Partial<Deliverable> & { kind?: string } | null;
        return row?.kind === "artifact" && typeof row.artifact_id === "string" &&
          typeof row.title === "string" && typeof row.agent_id === "string" && typeof row.content === "string";
      }));
      failed.set(false);
    } catch {
      if (current()) {
        rows.set(null);
        failed.set(true);
      }
    }
  }
  void refresh();
  const stopTeamUpdates = props.sdk.on("team.changed", ({ data }) => {
    const event = data as { team_id?: unknown; change?: unknown } | null;
    if (event?.team_id !== props.teamId) return;
    request++;
    rows.set(null);
    if (event?.change !== "deleted") void refresh();
  });
  cleanup(() => { request++; stopTeamUpdates(); });
  return <Scroll class="min-h-0 flex-1 p-3">
    <Button class={PANEL_CONTROL} onPress={() => void refresh()}>
      <Text>{props.chinese() ? "刷新交付物" : "Refresh deliverables"}</Text>
    </Button>
    <If when={failed()}><Text class="text-destructive" accessibilityLiveRegion="polite">
      {props.chinese() ? "无法读取团队交付物。" : "Could not load team deliverables."}
    </Text></If>
    <If when={!failed() && rows()?.length === 0}>
      <Text>{props.chinese() ? "暂无团队交付物。" : "No team deliverables."}</Text>
    </If>
    <Each of={rows() ?? []} key={(row) => row.artifact_id}>{(row) => (
      <View class="gap-1 border-b border-border py-2">
        <Text class="font-semibold">{row().title}</Text>
        <Text class="text-muted-foreground">{row().agent_id}</Text>
        <Text>{row().content}</Text>
      </View>
    )}</Each>
  </Scroll>;
}
