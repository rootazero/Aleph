// The Settings page in the right column: appearance, shortcuts and the menu.
// Device preferences are stored by the shell; Gateway settings use its scoped SDK.
import { cleanup, keymap, Scroll, signal, Text, View } from "nsh";
import { Button, Input, Slider } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { APPLE, type ResolvedKey } from "./commands";
import { CapabilityActivation, createCapabilitySettings } from "./CapabilityActivation";
import { GatewayBehavior } from "./GatewayBehavior";
import { GatewayBrowser } from "./GatewayBrowser";
import { GatewayChannels } from "./GatewayChannels";
import { GatewayExecution } from "./GatewayExecution";
import { GatewayGeneral } from "./GatewayGeneral";
import { LaunchAtLogin } from "./LaunchAtLogin";
import { GatewayNetwork } from "./GatewayNetwork";
import { GatewaySecurity } from "./GatewaySecurity";
import { GatewayPolicies } from "./GatewayPolicies";
import { GatewayGeneration } from "./GatewayGeneration";
import { GatewayReranking } from "./GatewayReranking";
import { GatewaySearch } from "./GatewaySearch";
import { GatewayMcp } from "./GatewayMcp";
import { GatewayAcp } from "./GatewayAcp";
import { GatewayWorkspaces } from "./GatewayWorkspaces";
import { GatewayPlugins } from "./GatewayPlugins";
import { GatewaySkills } from "./GatewaySkills";
import { GatewayMemory } from "./GatewayMemory";
import { SessionArchive } from "./SessionArchive";
import { GatewayProviders } from "./GatewayProviders";
import { GatewayEmbeddingProviders } from "./GatewayEmbeddingProviders";
import { LayoutEditor } from "./LayoutEditor";
import type { PanelSdk } from "./sdk";
import { type Binding, DENSITY_CLASSES, type DiffViewMode, type Prefs, MATERIALS, THEME_MODES } from "./prefs";

const DIFF_VIEW_MODES: DiffViewMode[] = ["auto", "unified", "split"];
import type { PanelView } from "./view";

/** One command's row on the Shortcuts list. */
export type ShortcutRow = {
  id: string;
  label: string;
  resolved: ResolvedKey;
  /** The platform refused the key (a reserved shortcut such as ⌘Q). */
  failure: string | null;
};

type Axis = {
  axis: keyof Prefs["appearance"];
  title: string;
  chinese?: string;
  options: readonly { value: string; label: string; chinese?: string }[];
};

const AXES: Axis[] = [
  {
    axis: "mode",
    title: "Mode",
    chinese: "模式",
    options: THEME_MODES,
  },
  {
    axis: "material",
    title: "Material",
    chinese: "材质",
    options: MATERIALS,
  },
  {
    axis: "accent",
    title: "Accent",
    options: [
      { value: "mauve", label: "Mauve" },
      { value: "ocean", label: "Ocean" },
      { value: "forest", label: "Forest" },
      { value: "sunset", label: "Sunset" },
      { value: "rose", label: "Rose" },
    ],
  },
  {
    axis: "fontScale",
    title: "Text size",
    options: [
      { value: "compact", label: "Small" },
      { value: "default", label: "Default" },
      { value: "cozy", label: "Medium" },
      { value: "large", label: "Large" },
      { value: "largest", label: "Largest" },
    ],
  },
  {
    axis: "roundness",
    title: "Corners",
    options: [
      { value: "sharp", label: "Sharp" },
      { value: "slight", label: "Slight" },
      { value: "default", label: "Default" },
      { value: "round", label: "Round" },
      { value: "extra", label: "Extra round" },
    ],
  },
  {
    axis: "pixelCompanion",
    title: "Pixel companion",
    options: [
      { value: "on", label: "Show" },
      { value: "off", label: "Hide" },
    ],
  },
  {
    axis: "density",
    title: "Density",
    options: [
      { value: "compact", label: "Compact" },
      { value: "cozy", label: "Cozy" },
      { value: "spacious", label: "Spacious" },
    ],
  },
];

import { settingsPage, type SettingsSection } from "./settingsSections";
import { SettingsOverview } from "./SettingsOverview";
import { SettingsSidebar } from "./SettingsSidebar";

const CAPABILITY_SECTIONS: readonly SettingsSection[] = ["browser", "execution", "memory", "commands", "capability-groups", "mcp", "acp", "channels", "plugins", "skills"];


export function Settings(props: {
  section: () => SettingsSection;
  chinese: () => boolean;
  sidebarVisible: () => boolean;
  openSection: (section: SettingsSection) => void;
  prefs: () => Prefs;
  fontScaleSupported: () => boolean;
  saveFailed: () => boolean;
  onAppearance: (axis: string, value: string) => void;
  onDiffViewMode: (mode: DiffViewMode) => void;
  onTypingSpeed: (speed: number) => void;
  view: () => PanelView | null;
  onMove: (key: string, forward: boolean) => void;
  onHidden: (key: string, hidden: boolean) => void;
  shortcuts: () => ShortcutRow[];
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => void;
  gatewaySdk: () => PanelSdk | null;
  onGatewayLanguage: (language: string | null) => void;
  onArchiveChatOpened: () => void;
}) {
  const sdk = props.gatewaySdk();
  const directPage = props.section() !== "all";
  const page = settingsPage(props.section());
  const capabilities = sdk && (CAPABILITY_SECTIONS.includes(props.section()) || page?.[0] === "channels")
    ? createCapabilitySettings(sdk) : null;
  const channelPlatform = () => props.section().startsWith("channels/") ? props.section().slice("channels/".length) : "";
  const showsChannels = () => shows("channels") || channelPlatform() !== "";
  cleanup(() => sdk?.dispose());
  const gap = () => DENSITY_CLASSES[props.prefs().density].gap;
  const shows = (section: SettingsSection) => props.section() === section;
  return (
    <Scroll class="flex-1" scrollbar>
      <View class={`w-full max-w-4xl self-center px-5 py-6 ${gap()}`}>
        <If when={!directPage}>
          {() => <SettingsOverview sdk={sdk} chinese={props.chinese} openSection={props.openSection} />}
          <If when={!props.sidebarVisible()}>
            <SettingsSidebar inline section={props.section} chinese={props.chinese} select={props.openSection} />
          </If>
        </If>
        <If when={directPage && !props.sidebarVisible()}>
          <Button class="self-start" accessibilityLabel={props.chinese() ? "返回设置" : "Back to Settings"}
            onPress={() => props.openSection("all")}>
            <Text>{props.chinese() ? "返回设置" : "Back to Settings"}</Text>
          </Button>
        </If>
        <If when={page}>
          <Text class="mb-2 text-2xl font-bold text-foreground">
            {page?.[props.chinese() ? 2 : 1]}
          </Text>
        </If>
        <If when={!sdk && directPage && !["appearance", "shortcuts", "menu", "behavior"].includes(props.section())}>
          <Text class="text-muted-foreground">{props.chinese() ? "连接 Aleph 后可查看此设置。" : "Connect to Aleph to open this settings page."}</Text>
        </If>
        <If when={props.saveFailed()}>
          <Text class="text-destructive">This device did not save your settings; they last until the Panel restarts.</Text>
        </If>
        <If when={sdk && shows("general")}>
          {() => sdk && <GatewayGeneral sdk={sdk} showHeading={false} onLanguage={props.onGatewayLanguage} />}
        </If>
        <If when={shows("general")}>
          <LaunchAtLogin chinese={props.chinese} />
        </If>
        <If when={sdk && shows("browser")}>
          {() => sdk && <GatewayBrowser sdk={sdk} />}
        </If>
        <If when={capabilities && shows("browser")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["browser"]} />}
        </If>
        <If when={capabilities && shows("execution")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["sandbox", "computer-use", "terminal", "subagents", "voice", "a2a"]} title="Execution capabilities" />}
        </If>
        <If when={capabilities && shows("memory")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["memory"]} />}
        </If>
        <If when={capabilities && shows("commands")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["builtin"]} title="Built-in commands" />}
        </If>
        <If when={capabilities && shows("capability-groups")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["group"]} title="Capability groups" />}
        </If>
        <If when={sdk && shows("network")}>
          {() => sdk && <GatewayNetwork sdk={sdk} />}
        </If>
        <If when={sdk && shows("workspaces")}>
          {() => sdk && <GatewayWorkspaces sdk={sdk} />}
        </If>
        <If when={sdk && shows("mcp")}>
          {() => sdk && <GatewayMcp sdk={sdk} />}
        </If>
        <If when={capabilities && shows("mcp")}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["mcp"]} title="MCP server availability" />}
        </If>
        <If when={sdk && shows("acp")}>
          {() => sdk && <GatewayAcp sdk={sdk} capabilitySettings={capabilities} />}
        </If>
        <If when={sdk && shows("search")}>
          {() => sdk && <GatewaySearch sdk={sdk} />}
        </If>
        <If when={sdk && shows("reranking-providers")}>
          {() => sdk && <GatewayReranking sdk={sdk} />}
        </If>
        <If when={sdk && shows("generation-providers")}>
          {() => sdk && <GatewayGeneration sdk={sdk} />}
        </If>
        <If when={sdk && shows("policies")}>
          {() => sdk && <GatewayPolicies sdk={sdk} />}
        </If>
        <If when={sdk && shows("security")}>
          {() => sdk && <GatewaySecurity sdk={sdk} />}
        </If>
        <If when={sdk && showsChannels()}>
          {() => sdk && <GatewayChannels sdk={sdk} initialPlatform={channelPlatform()} />}
        </If>
        <If when={capabilities && showsChannels()}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["channel"]} filter={(item) => channelPlatform() === "" || item.origin === channelPlatform()} title="Configured channels" />}
        </If>
        <If when={shows("appearance")}>
          <Each of={AXES} key={(axis) => axis.axis}>
            {(axis) => (
              <View class={`rounded-(--radius) border border-border bg-card p-3 ${gap()}`}>
                <Text class="text-muted-foreground">{props.chinese() ? axis().chinese ?? axis().title : axis().title}</Text>
                <View class={`flex-row flex-wrap ${gap()}`}>
                  <Each of={axis().options} key={(option) => option.value}>
                    {(option) => {
                      const chosen = () => (props.prefs().appearance[axis().axis] ?? "default") === option().value;
                      const label = () => props.chinese() ? option().chinese ?? option().label : option().label;
                      return (
                        <Button
                          accessibilityLabel={`${axis().title} ${option().value}`}
                          onPress={() => props.onAppearance(axis().axis, option().value)}
                          class={`rounded-(--radius) border px-3 py-1 ${chosen() ? "border-primary" : "border-border"}`}
                        >
                          <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>
                            {chosen() ? `${label()} ✓` : label()}
                          </Text>
                        </Button>
                      );
                    }}
                  </Each>
                </View>
                <If when={axis().axis === "fontScale" && !props.fontScaleSupported()}>
                  <Text class="text-muted-foreground">Not supported here</Text>
                </If>
              </View>
            )}
          </Each>
          <View class={gap()}>
            <Text class="text-muted-foreground">Chat diff layout</Text>
            <View class={`flex-row flex-wrap ${gap()}`}>
              <Each of={DIFF_VIEW_MODES} key={(mode) => mode}>
                {(mode) => {
                  const chosen = () => props.prefs().diffViewMode === mode();
                  return <Button accessibilityLabel={`Chat diff layout ${mode()}`}
                    class={`rounded-(--radius) border px-3 py-1 ${chosen() ? "border-primary" : "border-border"}`}
                    onPress={() => props.onDiffViewMode(mode())}>
                    <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>
                      {`${mode()[0].toUpperCase()}${mode().slice(1)}${chosen() ? " ✓" : ""}`}
                    </Text>
                  </Button>;
                }}
              </Each>
            </View>
          </View>
        </If>

        <If when={shows("shortcuts")}>
          <Each of={props.shortcuts()} key={(row) => row.id}>
            {(row) => <ShortcutEditor row={row} labelOf={props.labelOf} onBinding={props.onBinding} />}
          </Each>
        </If>
        <If when={shows("menu")}>
          <If when={props.view()} else={<Text class="text-muted-foreground">Connect to Aleph to arrange the menu.</Text>}>
            {(current) => <LayoutEditor view={current()} onMove={props.onMove} onHidden={props.onHidden} />}
          </If>
        </If>
        <If when={shows("behavior")}>
          <If when={sdk} else={<Text class="text-muted-foreground">
            {props.chinese() ? "连接 Aleph 后可设置 Gateway 回复方式。" : "Connect to Aleph to configure Gateway reply delivery."}
          </Text>}>{() => sdk && <GatewayBehavior sdk={sdk} />}</If>
          <View class="gap-2 rounded-lg border border-border p-3">
            <Text class="text-lg text-foreground">{props.chinese() ? "打字速度" : "Typing speed"}</Text>
            <Text class="text-muted-foreground">
              {props.chinese() ? "控制聊天中逐步显示回复的速度。" : "Control how fast progressive replies appear in Chat."}
            </Text>
            <Slider accessibilityLabel={props.chinese() ? "打字速度" : "Typing speed"}
              min={50} max={400} step={10} value={props.prefs().typingSpeed}
              trackClass="h-6 justify-center" indicatorClass="h-1.5 rounded-full bg-muted"
              rangeClass="rounded-full bg-primary" thumbClass="size-4 rounded-full border border-border bg-background"
              onChangeEnd={({ value }) => { if (typeof value === "number") props.onTypingSpeed(value); }} />
            <Text class="text-foreground">
              {props.chinese() ? `${props.prefs().typingSpeed} 字符/秒` : `${props.prefs().typingSpeed} characters/s`}
            </Text>
          </View>
        </If>
        <If when={sdk && shows("providers")}>{() => sdk && <GatewayProviders sdk={sdk} />}</If>
        <If when={sdk && shows("embedding-providers")}>{() => sdk && <GatewayEmbeddingProviders sdk={sdk} />}</If>
        <If when={sdk && shows("execution")}>{() => sdk && <GatewayExecution sdk={sdk} />}</If>
        <If when={sdk && shows("sessions")}>{() => sdk && <SessionArchive sdk={sdk} onChatOpened={props.onArchiveChatOpened} />}</If>
        <If when={sdk && shows("skills")}>{() => sdk && <GatewaySkills sdk={sdk} capabilitySettings={capabilities} />}</If>
        <If when={sdk && shows("plugins")}>
          {() => sdk && <GatewayPlugins sdk={sdk} capabilitySettings={capabilities} />}
        </If>
        <If when={sdk && shows("memory")}>{() => sdk && <GatewayMemory sdk={sdk} />}</If>
      </View>
    </Scroll>
  );
}

function problemText(row: ShortcutRow, labelOf: (id: string) => string): string | null {
  const problem = row.resolved.problem;
  if (problem === "invalid") return "Invalid shortcut";
  if (problem) return `Conflicts with ${labelOf(problem.conflict)}`;
  if (row.failure) return `Reserved by the system: ${row.failure}`;
  return null;
}

function ShortcutEditor(props: {
  row: () => ShortcutRow;
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => void;
}) {
  const draft = signal("");
  const invalid = signal(false);
  const current = () => {
    const key = props.row().resolved.key;
    return key ? keymap.label(key) : "None";
  };
  // The text is stored as typed (`mod+j`), so it means the same key on the
  // user's other platforms; it is only checked here.
  const submit = () => {
    const text = draft().trim().toLowerCase();
    if (!text) return;
    if (PanelModel.normalizeKeystroke(text, APPLE) === null) {
      invalid.set(true);
      return;
    }
    invalid.set(false);
    draft.set("");
    props.onBinding(props.row().id, { key: text });
  };
  return (
    <View class="gap-1">
      <View class="flex-row items-center gap-2">
        <Text class="flex-1 text-foreground">{props.row().label}</Text>
        <Text class="text-muted-foreground">{current()}</Text>
        <Input
          value={draft()}
          onChange={({ value }) => draft.set(value)}
          onSubmit={submit}
          placeholder="New shortcut"
          accessibilityLabel={`Shortcut for ${props.row().label}`}
          class="w-32 rounded-(--radius) border border-input px-2 py-1 text-foreground"
        />
        <Button
          accessibilityLabel={`Clear shortcut for ${props.row().label}`}
          onPress={() => props.onBinding(props.row().id, "cleared")}
          class="px-2"
        >
          <Text class="text-foreground">Clear</Text>
        </Button>
        <If when={props.row().resolved.source !== "default"}>
          <Button
            accessibilityLabel={`Reset shortcut for ${props.row().label}`}
            onPress={() => props.onBinding(props.row().id, null)}
            class="px-2"
          >
            <Text class="text-foreground">Reset</Text>
          </Button>
        </If>
      </View>
      <If when={invalid() ? "Invalid shortcut" : problemText(props.row(), props.labelOf)}>
        {(text) => <Text class="text-destructive">{text()}</Text>}
      </If>
    </View>
  );
}
