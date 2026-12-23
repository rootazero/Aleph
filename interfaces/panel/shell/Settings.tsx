// The Settings page in the right column: appearance, shortcuts and the menu.
// Device preferences are stored by the shell; Gateway settings use its scoped SDK.
import { cleanup, signal, Text, View } from "nsh";
import type { BindingProblem } from "./commands";
import { ShortcutEditor, type ShortcutRow } from "./ShortcutEditor";
import { BuiltinCommandsSettings } from "./BuiltinCommandsSettings";
import { CapabilityActivation, createCapabilitySettings } from "./CapabilityActivation";
import { CapabilityGroupsSettings } from "./CapabilityGroupsSettings";
import { GatewayBehavior } from "./GatewayBehavior";
import { GatewayBrowser } from "./GatewayBrowser";
import { GatewayChannels } from "./GatewayChannels";
import { GatewayExecution } from "./GatewayExecution";
import { GatewayGeneral, type GatewayGeneralState } from "./GatewayGeneral";
import { LaunchAtLogin } from "./LaunchAtLogin";
import { GatewayNetwork, GatewayServiceConnection } from "./GatewayNetwork";
import { GatewaySecurity } from "./GatewaySecurity";
import { GatewayPolicies } from "./GatewayPolicies";
import { GatewayGeneration, type GenerationDraftRecovery } from "./GatewayGeneration";
import { GatewayReranking } from "./GatewayReranking";
import { GatewaySearch } from "./GatewaySearch";
import { GatewayMcp } from "./GatewayMcp";
import { GatewayAcp } from "./GatewayAcp";
import { GatewayWorkspaces, type createWorkspaceEditor } from "./GatewayWorkspaces";
import { GatewayPlugins } from "./GatewayPlugins";
import { GatewaySkills } from "./GatewaySkills";
import { GatewayMemory } from "./GatewayMemory";
import { SessionArchive } from "./SessionArchive";
import { GatewayProviders } from "./GatewayProviders";
import { GatewayEmbeddingProviders, type EmbeddingDraftRecovery } from "./GatewayEmbeddingProviders";
import { LayoutEditor } from "./LayoutEditor";
import { PanelAction, PanelHeading, PanelScroll, PanelSection, PanelSlider, touchLayout } from "../ui";
import { claimBandTitle } from "../ui/titleBandModel";
import type { ReembedJob } from "./reembedJob";
import type { ConnectionState, PanelSdk } from "./sdk";
import { type Binding, DENSITY_CLASSES, type DiffViewMode, type Prefs } from "./prefs";
import { SettingsAppearance } from "./SettingsAppearance";
import type { FontStatusProps } from "./SettingsFonts";
import type { LayoutSave, PanelView } from "./view";

import { settingsPage, type SettingsSection } from "./settingsSections";
import { SettingsOverview } from "./SettingsOverview";
import { SettingsSidebar } from "./SettingsSidebar";
import type { FilterFocusRegistration } from "./ListFilter";

export type SettingsNavigationGuard = (action: () => void, stay?: () => void) => void;

const CAPABILITY_SECTIONS: readonly SettingsSection[] = ["browser", "execution", "memory", "commands", "capability-groups", "mcp", "acp", "channels", "plugins", "network"];

export function Settings(props: FontStatusProps & {
  section: () => SettingsSection;
  belowHeader: boolean;
  chinese: () => boolean;
  sidebarVisible: () => boolean;
  registerFilterFocus?: FilterFocusRegistration;
  openSection: (section: SettingsSection) => void;
  guardNavigation: (guard: SettingsNavigationGuard) => () => void;
  prefs: () => Prefs;
  saveFailed: () => boolean;
  onAppearance: (axis: string, value: string) => void;
  resetAppearance: () => void;
  onDiffViewMode: (mode: DiffViewMode) => void;
  typingSpeed: () => number;
  previewTypingSpeed: (speed: number | null) => void;
  onTypingSpeed: (speed: number) => void;
  view: () => PanelView | null;
  onMove: (key: string, forward: boolean) => void;
  onHidden: (key: string, hidden: boolean) => void;
  layoutSave: () => LayoutSave;
  onRetryLayout: () => void;
  shortcuts: () => ShortcutRow[];
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => BindingProblem | null;
  activeRecorder: () => string | null;
  onRecord: (id: string | null) => void;
  gatewaySdk: () => PanelSdk | null;
  gatewayConnection: () => ConnectionState;
  workspaceEditor: ReturnType<typeof createWorkspaceEditor>;
  embeddingRecovery: EmbeddingDraftRecovery;
  generationRecovery: GenerationDraftRecovery;
  onReconnect: () => void;
  gatewayGeneral: GatewayGeneralState;
  reembed: ReembedJob;
  onArchiveChatOpened: () => void;
  openRuntimes: () => void;
}) {
  const sdk = props.gatewaySdk();
  const directPage = props.section() !== "all";
  const page = settingsPage(props.section());
  const groupSettings = page?.[0] === "capability-groups";
  const capabilities = sdk && (CAPABILITY_SECTIONS.includes(props.section()) || page?.[0] === "channels")
    ? createCapabilitySettings(sdk, undefined, true, groupSettings) : null;
  const channelPlatform = () => props.section().startsWith("channels/") ? props.section().slice("channels/".length) : null;
  const showsChannels = () => shows("channels") || channelPlatform() !== null;
  cleanup(() => {
    sdk?.dispose();
    props.previewTypingSpeed(null);
  });
  const gap = () => DENSITY_CLASSES[props.prefs().density].gap;
  const shows = (section: SettingsSection) => props.section() === section;
  const modelWidth = signal(0);
  const modelWide = () => modelWidth() >= 690 * Math.max(1, props.prefs().fontFactor ?? 1);
  const section = props.section();
  if (sdk && (section === "search" || section === "acp" || section === "providers" || section === "generation-providers" || section === "reranking-providers" || section === "embedding-providers")) {
    if (section === "embedding-providers") void props.reembed.reconcile(sdk);
    const presentation = { sdk, chinese: props.chinese, wide: modelWide };
    return <View class="min-h-0 flex-1" onLayout={({ bounds }) => modelWidth.set(bounds.size.width)}>
      <If when={!props.sidebarVisible()}>
        <BackToSettings class="ml-6 mt-3" chinese={props.chinese} onPress={() => props.openSection("all")} />
      </If>
      {section === "search" ? <GatewaySearch {...presentation} />
        : section === "acp" ? <GatewayAcp {...presentation} capabilitySettings={capabilities} />
        : section === "providers" ? <GatewayProviders {...presentation} />
        : section === "generation-providers" ? <GatewayGeneration {...presentation} recovery={props.generationRecovery} />
        : section === "reranking-providers" ? <GatewayReranking {...presentation} />
        : <GatewayEmbeddingProviders {...presentation} recovery={props.embeddingRecovery} reembed={props.reembed} guardNavigation={props.guardNavigation} />}
    </View>;
  }
  const pageTitle = () => page?.[props.chinese() ? 2 : 1] ?? "";
  if (page && !(sdk && showsChannels())) claimBandTitle(pageTitle);
  return (
    <PanelScroll restoreKey={`settings:${props.section()}`} belowHeader={props.belowHeader} class="flex-1" testID="settings-page-scroll">
      <View class={`w-full max-w-4xl self-center px-5 py-6 ${gap()}`}>
        <If when={!directPage}>
          {() => <SettingsOverview sdk={sdk} chinese={props.chinese} openSection={props.openSection} />}
          <If when={!props.sidebarVisible()}>
            <SettingsSidebar inline section={props.section} chinese={props.chinese} select={props.openSection}
              density={() => props.prefs().density} registerFilterFocus={props.registerFilterFocus} />
          </If>
        </If>
        <If when={directPage && !props.sidebarVisible()}>
          <BackToSettings chinese={props.chinese} onPress={() => props.openSection("all")} />
        </If>
        <If when={touchLayout() && page && !(sdk && (showsChannels() || shows("skills")))}>
          <PanelHeading level={1}>{pageTitle()}</PanelHeading>
        </If>
        <If when={!sdk && directPage && !["appearance", "shortcuts", "menu", "behavior", "network"].includes(props.section())}>
          <Text class="text-muted-foreground">{props.chinese() ? "连接 Aleph 后可查看此设置。" : "Connect to Aleph to open this settings page."}</Text>
        </If>
        <If when={props.saveFailed()}>
          <Text class="text-destructive">{props.chinese() ? "设备未能保存设置。当前设置将在 Panel 重启后丢失。"
            : "This device could not save your settings. They will be lost when the Panel restarts."}</Text>
        </If>
        <If when={sdk && shows("general")}>
          <GatewayGeneral model={props.gatewayGeneral} chinese={props.chinese} />
        </If>
        <If when={shows("general")}>
          <LaunchAtLogin chinese={props.chinese} />
        </If>
        <If when={sdk && shows("browser")}>
          {() => sdk && <GatewayBrowser sdk={sdk} chinese={props.chinese} openRuntimes={props.openRuntimes} />}
        </If>
        <If when={capabilities && shows("browser")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["browser"]} chinese={props.chinese} />}
        </If>
        <If when={capabilities && shows("execution")}>
          {() => capabilities && <CapabilityActivation model={capabilities} chinese={props.chinese} kinds={["sandbox", "computer-use", "terminal", "subagents", "voice", "a2a"]} title={props.chinese() ? "执行能力" : "Execution capabilities"} />}
        </If>
        <If when={capabilities && shows("commands")}>
          {() => capabilities && <BuiltinCommandsSettings model={capabilities} chinese={props.chinese} />}
        </If>
        <If when={capabilities && shows("capability-groups")}>
          {() => capabilities && <CapabilityGroupsSettings model={capabilities} chinese={props.chinese} />}
        </If>
        <If when={shows("network")}>
          {() => <GatewayServiceConnection connection={props.gatewayConnection} onReconnect={props.onReconnect} chinese={props.chinese} />}
        </If>
        <If when={capabilities && shows("network")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["resource"]} filter={(item) => item.id === "gateway:network"} chinese={props.chinese} />}
        </If>
        <If when={sdk && shows("network")}>
          {() => sdk && <GatewayNetwork sdk={sdk} chinese={props.chinese} networkAvailable={() => capabilities?.items().find((item) => item.id === "gateway:network")?.effective_enabled !== false} />}
        </If>
        <If when={sdk && shows("workspaces")}>
          {() => sdk && <GatewayWorkspaces sdk={sdk} editor={props.workspaceEditor} chinese={props.chinese} density={() => props.prefs().density} />}
        </If>
        <If when={sdk && shows("mcp")}>
          {() => sdk && <GatewayMcp sdk={sdk} capabilities={capabilities} chinese={props.chinese} />}
        </If>
        <If when={sdk && shows("policies")}>
          {() => sdk && <GatewayPolicies sdk={sdk} chinese={props.chinese} />}
        </If>
        <If when={sdk && shows("security")}>
          {() => sdk && <GatewaySecurity sdk={sdk} chinese={props.chinese} />}
        </If>
        <If when={sdk && showsChannels()}>
          {() => sdk && <GatewayChannels sdk={sdk} initialPlatform={channelPlatform()} chinese={props.chinese} onNavigate={props.openSection} capabilities={capabilities || undefined} />}
        </If>
        <If when={shows("appearance")}>
          {() => <SettingsAppearance prefs={props.prefs} chinese={props.chinese}
            fontScaleSupported={props.fontScaleSupported} fontFamilyStatus={props.fontFamilyStatus}
            fontSizeStatus={props.fontSizeStatus} change={props.onAppearance}
            reset={props.resetAppearance} changeDiff={props.onDiffViewMode} />}
        </If>

        <If when={shows("shortcuts")}>
          <Each of={props.shortcuts()} key={(row) => row.id}>
            {(row) => <ShortcutEditor row={row} chinese={props.chinese} activeRecorder={props.activeRecorder}
              onRecord={props.onRecord} labelOf={props.labelOf} onBinding={props.onBinding} />}
          </Each>
        </If>
        <If when={shows("menu")}>
          <If when={props.view()} else={<Text class="text-muted-foreground">
            {props.chinese() ? "连接 Aleph 后可调整页签。" : "Connect to Aleph to arrange the menu."}
          </Text>}>
            {(current) => <LayoutEditor view={current()} chinese={props.chinese} save={props.layoutSave}
              onRetry={props.onRetryLayout} onMove={props.onMove} onHidden={props.onHidden} />}
          </If>
        </If>
        <If when={shows("behavior")}>
          <If when={sdk} else={<Text class="text-muted-foreground">
            {props.chinese() ? "连接 Aleph 后可设置 Gateway 回复方式。" : "Connect to Aleph to configure Gateway reply delivery."}
          </Text>}>{() => sdk && <GatewayBehavior sdk={sdk} chinese={props.chinese} />}</If>
          <PanelSection title={props.chinese() ? "打字速度" : "Typing speed"} gap={gap()}>
            <Text class="text-xs text-muted-foreground">
              {props.chinese() ? "控制聊天中逐步显示回复的速度。" : "Control how fast progressive replies appear in Chat."}
            </Text>
            <PanelSlider label={props.chinese() ? "打字速度" : "Typing speed"} min={50} max={400} step={10}
              value={props.typingSpeed()} change={props.previewTypingSpeed} commit={props.onTypingSpeed}
              format={(speed) => props.chinese() ? `${speed} 字符/秒` : `${speed} characters/s`} />
          </PanelSection>
        </If>
        <If when={sdk && shows("execution")}>{() => sdk && <GatewayExecution sdk={sdk} chinese={props.chinese} />}</If>
        <If when={sdk && shows("sessions")}>{() => sdk && <SessionArchive sdk={sdk} chinese={props.chinese} onChatOpened={props.onArchiveChatOpened} />}</If>
        <If when={sdk && shows("skills")}>{() => sdk && <GatewaySkills sdk={sdk} chinese={props.chinese} />}</If>
        <If when={sdk && shows("plugins")}>
          {() => sdk && capabilities && <GatewayPlugins sdk={sdk} capabilitySettings={capabilities} chinese={props.chinese} />}
        </If>
        <If when={sdk && shows("memory")}>
          {() => sdk && <GatewayMemory sdk={sdk} chinese={props.chinese} fontFactor={() => props.prefs().fontFactor ?? 1}
            capabilityModel={capabilities || null} />}
        </If>
      </View>
    </PanelScroll>
  );
}

/** Back from a settings page to the list, where the list is not beside it. */
function BackToSettings(props: { chinese: () => boolean; class?: string; onPress: () => void }) {
  const label = () => props.chinese() ? "返回设置" : "Back to Settings";
  return <PanelAction tone="quiet" accessibilityLabel={label()} onPress={props.onPress} class={`-ml-2 self-start gap-1 ${props.class ?? ""}`}>
    <Text class="text-sm text-muted-foreground">{`‹ ${label()}`}</Text>
  </PanelAction>;
}
