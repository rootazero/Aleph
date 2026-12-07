import { cleanup, effect, horizontalSizeClass, signal, Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { Capabilities } from "../modules/Capabilities";
import { Subagents } from "../modules/Subagents";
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
  compact: () => boolean;
  conversationKey: () => string | null;
  width: () => number | null;
  changeWidth: (width: number | null) => void;
  tabs: () => PanelTab[];
  clearConversationKey: () => void;
  children: JSX.Element;
}) {
  const open = signal(true);
  const selected = signal<SlotId>("subagents");
  const browserState = signal<"checking" | "available" | "unavailable">("checking");
  const browserTabs = signal<BrowserWorkspaceTab[]>([]);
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
    binding = scope;
    browserState.set("checking");
    browserTabs.set([]);
    if (state.state !== "connected" || state.native_browser_workspace !== true) {
      binding = null;
      browserState.set("unavailable");
      return;
    }
    binding = scope;
    try {
      const result = await props.sdk.invokeOnConnection("browser.workspace", { action: "list" });
      if (disposed || request !== probe || !props.sdk.active() || props.sdk.connectionScope() !== scope ||
          props.sdk.connection().state !== "connected") return;
      if (!isBrowserTabs(result)) throw new Error("Invalid browser workspace binding");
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
      browserTabs.set([]);
      browserState.set("unavailable");
    } else if (binding !== props.sdk.connectionScope()) {
      void checkBrowser();
    }
  });
  void checkBrowser();
  effect(() => {
    const key = conversationKey();
    const request = ++sessionValidation;
    if (!key) return;
    const scope = props.sdk.connectionScope();
    void props.sdk.invoke("sessions.list").then((value) => {
      const result = value as { sessions?: { key?: unknown }[] } | null;
      if (disposed || request !== sessionValidation || !props.sdk.active() || props.sdk.connectionScope() !== scope ||
          !Array.isArray(result?.sessions)) return;
      if (!result.sessions.some((session) => session.key === key)) props.clearConversationKey();
    }).catch(() => {});
  });
  const stopSessionUpdates = props.sdk.on("stream.session_updated", ({ data }) => {
    const update = data as { session_key?: unknown } | null;
    if (typeof update?.session_key !== "string" || update.session_key !== conversationKey()) return;
    const request = ++sessionValidation;
    const scope = props.sdk.connectionScope();
    void props.sdk.invoke("sessions.list").then((value) => {
      const result = value as { sessions?: { key?: unknown }[] } | null;
      if (disposed || request !== sessionValidation || !props.sdk.active() || props.sdk.connectionScope() !== scope ||
          !Array.isArray(result?.sessions)) return;
      if (!result.sessions.some((session) => session.key === update.session_key)) props.clearConversationKey();
    }).catch(() => {});
  });
  cleanup(() => {
    disposed = true;
    sessionValidation++;
    probe++;
    stopConnection();
    stopSessionUpdates();
  });

  effect(() => {
    const choices = visibleSlots();
    if (!choices.includes(selected())) selected.set(choices[0] ?? "subagents");
  });

  const title = () => ({
    subagents: props.chinese() ? "子代理" : "Subagents",
    artifacts: props.chinese() ? "制品" : "Artifacts",
    tray: props.chinese() ? "托盘" : "Tray",
    capabilities: props.chinese() ? "能力" : "Capabilities",
    browser: props.chinese() ? "浏览器" : "Browser",
    approvals: props.chinese() ? "审批" : "Approvals",
  })[selected()];
  const close = () => open.set(false);
  const choose = (slot: SlotId) => {
    selected.set(slot);
    if (slot === "browser") void checkBrowser();
  };
  const compact = () => props.compact() || horizontalSizeClass() === "compact";
  const activePane = () => (
    <View class="min-h-0 min-w-0 flex-1">
      <PanelTabs label={props.chinese() ? "工作区" : "Workspace"} selected={selected()} select={choose}
        items={visibleSlots().map((key) => ({ key, label: ({
          subagents: props.chinese() ? "子代理" : "Subagents",
          artifacts: props.chinese() ? "制品" : "Artifacts",
          tray: props.chinese() ? "托盘" : "Tray",
          capabilities: props.chinese() ? "能力" : "Capabilities",
          browser: props.chinese() ? "浏览器" : "Browser",
          approvals: props.chinese() ? "审批" : "Approvals",
        })[key] }))} />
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
        <Artifacts hidden={selected() !== "artifacts"} active={selected() === "artifacts"} sdk={props.sdk}
          chinese={props.chinese} conversationKey={conversationKey}
          openChat={() => {
            const key = conversationKey();
            if (key) props.sdk.navigate("aleph:chat", { session_key: key });
          }} />
        <If when={selected() === "tray"}>
          <WorkspaceTray sdk={props.sdk} chinese={props.chinese()} capacity={() => 0} attachmentTarget={() => null}
            attach={() => false} attached={() => {}} />
        </If>
        <If when={selected() === "capabilities"}>
          <Capabilities tabs={props.tabs()} chinese={props.chinese} />
        </If>
        <If when={selected() === "browser" && browserState() === "available"}>
          <BrowserWorkspace sdk={props.sdk} selectedTab={browserTabs()[0]?.id ?? null} onSelectTab={() => {}}
            initialTabs={browserTabs()} onBinding={(available, tabs) => {
              if (!available) {
                browserTabs.set([]);
                browserState.set("unavailable");
              } else if (tabs) browserTabs.set(tabs);
            }} />
        </If>
        <If when={selected() === "approvals"}>
          <View class="min-h-0 flex-1 overflow-y-auto p-3">
            <ExecutionApprovalList state={approvals} showEmpty />
          </View>
        </If>
      </View>
    </View>
  );

  return (
    <WorkspacePane open={open()} preferredWidth={props.width()} onCommitWidth={props.changeWidth}
      title={title()} closeLabel={props.chinese() ? "关闭工作区" : "Close workspace"}
      closeText={props.chinese() ? "关闭" : "Close"} chinese={props.chinese()} close={close}
      main={<View class="min-h-0 min-w-0 flex-1">
        <If when={!open()}>
          <View class="shrink-0 flex-row items-center border-b border-border px-3 py-1.5">
            <Button class={PANEL_CONTROL} onPress={() => open.set(true)}>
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

function Artifacts(props: {
  hidden: boolean;
  active: boolean;
  sdk: PanelSdk;
  chinese: () => boolean;
  conversationKey: () => string | null;
  openChat(): void;
}) {
  const canvas = signal(false);
  const key = () => props.conversationKey();
  return (
    <View class={props.hidden ? "hidden" : "min-h-0 min-w-0 flex-1"}>
      <View class="shrink-0 flex-row flex-wrap gap-2 p-2">
        <Button class={PANEL_CONTROL} selected={!canvas()} onPress={() => canvas.set(false)}>
          <Text>{props.chinese() ? "会话文件" : "Conversation files"}</Text>
        </Button>
        <Button class={PANEL_CONTROL} selected={canvas()} onPress={() => canvas.set(true)}>
          <Text>{props.chinese() ? "画布" : "Canvas"}</Text>
        </Button>
        <If when={key()}>
          <Button class={PANEL_CONTROL} onPress={props.openChat}>
            <Text>{props.chinese() ? "在对话中继续" : "Continue in Chat"}</Text>
          </Button>
        </If>
      </View>
      <CanvasLibrary sdk={props.sdk} canSend={() => false} send={async () => "refused"}
        onOpenInChat={(canvasId) => {
          const key = conversationKey();
          if (key) props.sdk.navigate("aleph:chat", { session_key: key, canvas_id: canvasId });
        }} hidden={!canvas()} />
      <If when={props.active && !canvas() && key()}>
        {(session) => <ConversationFiles sdk={props.sdk} sessionKey={session()} chinese={props.chinese()} />}
      </If>
      <If when={!canvas() && !key()}>
        <View class="flex-1 items-center justify-center p-4">
          <Text class="text-muted-foreground">{props.chinese() ? "没有最近的对话。" : "No recent conversation."}</Text>
        </View>
      </If>
    </View>
  );
}
