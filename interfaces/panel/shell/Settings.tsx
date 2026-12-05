// The Settings page in the right column: appearance, shortcuts and the menu.
// Device preferences are stored by the shell; Gateway settings use its scoped SDK.
import { cleanup, keymap, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { APPLE, type ResolvedKey } from "./commands";
import { CapabilityActivation, createCapabilitySettings } from "./CapabilityActivation";
import { GatewayBehavior } from "./GatewayBehavior";
import { GatewayBrowser } from "./GatewayBrowser";
import { GatewayChannels } from "./GatewayChannels";
import { GatewayExecution } from "./GatewayExecution";
import { GatewayGeneral } from "./GatewayGeneral";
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
import { type Binding, DENSITY_CLASSES, type DiffViewMode, type Prefs, THEME_MODES } from "./prefs";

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
  options: readonly { value: string; label: string; chinese?: string }[];
};

const AXES: Axis[] = [
  {
    axis: "mode",
    title: "Mode",
    options: THEME_MODES,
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

const CAPABILITY_SECTIONS: readonly SettingsSection[] = ["all", "browser", "execution", "memory", "commands", "capability-groups", "mcp", "acp", "channels", "plugins", "skills"];


export function Settings(props: {
  section: () => SettingsSection;
  chinese: () => boolean;
  prefs: () => Prefs;
  fontScaleSupported: () => boolean;
  saveFailed: () => boolean;
  onAppearance: (axis: string, value: string) => void;
  onDiffViewMode: (mode: DiffViewMode) => void;
  view: () => PanelView | null;
  onMove: (key: string, forward: boolean) => void;
  onHidden: (key: string, hidden: boolean) => void;
  shortcuts: () => ShortcutRow[];
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => void;
  gatewaySdk: () => PanelSdk | null;
  onGatewayLanguage: (language: string | null) => void;
}) {
  const sdk = props.gatewaySdk();
  const directPage = props.section() !== "all";
  const page = settingsPage(props.section());
  const capabilities = sdk && (CAPABILITY_SECTIONS.includes(props.section()) || page?.[0] === "channels")
    ? createCapabilitySettings(sdk) : null;
  const pluginsOpen = signal(false);
  const workspacesOpen = signal(false);
  const channelsOpen = signal(false);
  const channelPlatform = () => props.section().startsWith("channels/") ? props.section().slice("channels/".length) : "";
  const mcpOpen = signal(false);
  const acpOpen = signal(false);
  const searchOpen = signal(false);
  const rerankingOpen = signal(false);
  const generationOpen = signal(false);
  const policiesOpen = signal(false);
  const securityOpen = signal(false);
  cleanup(() => sdk?.dispose());
  const gap = () => DENSITY_CLASSES[props.prefs().density].gap;
  const shows = (section: SettingsSection) => props.section() === "all" || props.section() === section;
  return (
    <Scroll class="flex-1" scrollbar>
      <View class={`w-full max-w-4xl self-center px-5 py-6 ${gap()}`}>
        <If when={page}>
          <Text class="mb-2 text-2xl font-bold text-foreground">
            {page?.[props.chinese() ? 2 : 1]}
          </Text>
        </If>
        <If when={!sdk && directPage && !["appearance", "shortcuts", "menu"].includes(props.section())}>
          <Text class="text-muted-foreground">{props.chinese() ? "连接 Aleph 后可查看此设置。" : "Connect to Aleph to open this settings page."}</Text>
        </If>
        <If when={props.saveFailed()}>
          <Text class="text-destructive">This device did not save your settings; they last until the Panel restarts.</Text>
        </If>
        <If when={sdk && shows("general")}>
          {() => sdk && <GatewayGeneral sdk={sdk} showHeading={props.section() === "all"} onLanguage={props.onGatewayLanguage} />}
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
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => workspacesOpen.set(!workspacesOpen())}>
            <Text>{workspacesOpen() ? "Close workspace settings" : "Open workspace settings"}</Text>
          </Button>
        </If>
        <If when={sdk && (props.section() === "workspaces" || (props.section() === "all" && workspacesOpen()))}>
          {() => sdk && <GatewayWorkspaces sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => mcpOpen.set(!mcpOpen())}><Text>{mcpOpen() ? "Close MCP settings" : "Open MCP settings"}</Text></Button>
        </If>
        <If when={sdk && (props.section() === "mcp" || (props.section() === "all" && mcpOpen()))}>
          {() => sdk && <GatewayMcp sdk={sdk} />}
        </If>
        <If when={capabilities && (props.section() === "mcp" || (props.section() === "all" && mcpOpen()))}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["mcp"]} title="MCP server availability" />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => acpOpen.set(!acpOpen())}><Text>{acpOpen() ? "Close ACP settings" : "Open ACP settings"}</Text></Button>
        </If>
        <If when={sdk && (props.section() === "acp" || (props.section() === "all" && acpOpen()))}>
          {() => sdk && <GatewayAcp sdk={sdk} capabilitySettings={capabilities} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => searchOpen.set(!searchOpen())}><Text>{searchOpen() ? "Close Search settings" : "Open Search settings"}</Text></Button>
        </If>
        <If when={sdk && (props.section() === "search" || (props.section() === "all" && searchOpen()))}>
          {() => sdk && <GatewaySearch sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => rerankingOpen.set(!rerankingOpen())}>
            <Text>{rerankingOpen() ? "Close reranking settings" : "Open reranking settings"}</Text>
          </Button>
        </If>
        <If when={sdk && (props.section() === "reranking-providers" || (props.section() === "all" && rerankingOpen()))}>
          {() => sdk && <GatewayReranking sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => generationOpen.set(!generationOpen())}>
            <Text>{generationOpen() ? "Close generation settings" : "Open generation settings"}</Text>
          </Button>
        </If>
        <If when={sdk && (props.section() === "generation-providers" || (props.section() === "all" && generationOpen()))}>
          {() => sdk && <GatewayGeneration sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => policiesOpen.set(!policiesOpen())}>
            <Text>{policiesOpen() ? "Close policies" : "Open policies"}</Text>
          </Button>
        </If>
        <If when={sdk && (props.section() === "policies" || (props.section() === "all" && policiesOpen()))}>
          {() => sdk && <GatewayPolicies sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => securityOpen.set(!securityOpen())}>
            <Text>{securityOpen() ? "Close security settings" : "Open security settings"}</Text>
          </Button>
        </If>
        <If when={sdk && (props.section() === "security" || (props.section() === "all" && securityOpen()))}>
          {() => sdk && <GatewaySecurity sdk={sdk} />}
        </If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => channelsOpen.set(!channelsOpen())}><Text>{channelsOpen() ? "Close Channels settings" : "Open Channels settings"}</Text></Button>
        </If>
        <If when={sdk && (props.section() === "channels" || channelPlatform() !== "" || (props.section() === "all" && channelsOpen()))}>
          {() => sdk && <GatewayChannels sdk={sdk} initialPlatform={channelPlatform()} />}
        </If>
        <If when={capabilities && (props.section() === "channels" || channelPlatform() !== "" || (props.section() === "all" && channelsOpen()))}>
          {() => capabilities && <CapabilityActivation model={capabilities} kinds={["channel"]} filter={(item) => channelPlatform() === "" || item.origin === channelPlatform()} title="Configured channels" />}
        </If>
        <If when={shows("appearance")}>
          <If when={!directPage}><Text class="text-lg text-foreground">Appearance</Text></If>
          <Each of={AXES} key={(axis) => axis.axis}>
            {(axis) => (
              <View class={`rounded-(--radius) border border-border bg-card p-3 ${gap()}`}>
                <Text class="text-muted-foreground">{axis().title}</Text>
                <View class={`flex-row flex-wrap ${gap()}`}>
                  <Each of={axis().options} key={(option) => option.value}>
                    {(option) => {
                      const chosen = () => props.prefs().appearance[axis().axis] === option().value;
                      return (
                        <Button
                          accessibilityLabel={`${axis().title} ${option().value}`}
                          onPress={() => props.onAppearance(axis().axis, option().value)}
                          class={`rounded-(--radius) border px-3 py-1 ${chosen() ? "border-primary" : "border-border"}`}
                        >
                          <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>
                            {chosen() ? `${option().label} ✓` : option().label}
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
          <If when={!directPage}><Text class="text-lg text-foreground">Shortcuts</Text></If>
          <Each of={props.shortcuts()} key={(row) => row.id}>
            {(row) => <ShortcutEditor row={row} labelOf={props.labelOf} onBinding={props.onBinding} />}
          </Each>
        </If>
        <If when={shows("menu")}>
          <If when={!directPage}><Text class="text-lg text-foreground">Menu</Text></If>
          <If when={props.view()} else={<Text class="text-muted-foreground">Connect to Aleph to arrange the menu.</Text>}>
            {(current) => <LayoutEditor view={current()} onMove={props.onMove} onHidden={props.onHidden} />}
          </If>
        </If>
        <If when={sdk && shows("behavior")}>{() => sdk && <GatewayBehavior sdk={sdk} />}</If>
        <If when={sdk && shows("providers")}>{() => sdk && <GatewayProviders sdk={sdk} />}</If>
        <If when={sdk && shows("embedding-providers")}>{() => sdk && <GatewayEmbeddingProviders sdk={sdk} />}</If>
        <If when={sdk && shows("execution")}>{() => sdk && <GatewayExecution sdk={sdk} />}</If>
        <If when={sdk && shows("sessions")}>{() => sdk && <SessionArchive sdk={sdk} />}</If>
        <If when={sdk && shows("skills")}>{() => sdk && <GatewaySkills sdk={sdk} capabilitySettings={capabilities} />}</If>
        <If when={sdk && props.section() === "all"}>
          <Button onPress={() => pluginsOpen.set(!pluginsOpen())}><Text>{pluginsOpen() ? "Close plugin settings" : "Open plugin settings"}</Text></Button>
        </If>
        <If when={sdk && (props.section() === "plugins" || (props.section() === "all" && pluginsOpen()))}>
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
