import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelFloat, PanelStatus } from "../../ui";
import { mergeActions, type ChatAction } from "./chatActions";
import { modeLabel } from "./modeCommands";

type Command = { name: string; hint: string; param_hint?: string; internal_id?: string; source_type?: string };
export type ModeAction = { kind: "set"; id: string } | { kind: "configure" };
export type CommandGroup = Command & { action?: ChatAction; children?: Command[]; is_namespace: boolean; mode_action?: ModeAction };
type Choice = Omit<Command, "name"> & { syntax: string };

export async function loadChatCommands(sdk: PanelSdk, agent: string | null, session: string | null): Promise<CommandGroup[]> {
  const result = await sdk.invoke("commands.list", {
    interface: "panel", ...(session ? { session_key: session } : agent ? { agent_id: agent } : {}),
  }) as { commands?: CommandGroup[]; actions?: ChatAction[] } | null;
  if (!Array.isArray(result?.commands)) throw new Error("Missing command catalog");
  return mergeActions(result.commands, result.actions);
}

const appearanceCommands = ["/config", "/theme"];
export function isAppearanceCompletion(text: string) {
  const query = text.trimStart().toLowerCase();
  return query.length > 1 && appearanceCommands.some(word => word.startsWith(query) || query.startsWith(`${word} `));
}

export function ChatCommands(props: {
  sdk: PanelSdk;
  draft: () => string;
  load: () => Promise<CommandGroup[]>;
  chinese: () => boolean;
  select: (text: string) => void;
  /** The mode ids Core's catalogue offers, for the local `/mode` command. */
  thinking?: () => string[];
  modeIds?: () => string[];
  /** Asks for the mode catalogue when the command list is first read. */
  ensureCatalog?: () => void;
}) {
  const thinkingNames = signal<string[]>([]);
  const choices = signal<Choice[] | null>(null);
  const error = signal<string | null>(null);
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function load() {
    error.set(null);
    try {
      const commands = await props.load();
      if (!mounted || !props.sdk.active()) return;
      const local: Choice[] = [];
      const configure = commands.find(({ mode_action }) => mode_action?.kind === "configure");
      if (configure) {
        local.push({ syntax: `/${configure.name}`, hint: configure.hint });
        for (const entry of commands) {
          if (entry.mode_action?.kind === "set") {
            local.push({ syntax: `/${configure.name} ${entry.mode_action.id}`, hint: entry.hint });
          }
        }
        local.push({ syntax: `/${configure.name} default`, hint: "Use the default conversation mode" });
      }
      thinkingNames.set(commands.filter(c => c.internal_id === "thinking.select" && c.source_type === "builtin").map(c => c.name));
      const gateway = commands.filter((entry) => entry !== configure && !["thinking", "think"].includes(entry.name)).flatMap((group) => group.is_namespace
        ? (group.children ?? []).map(({ name, hint, param_hint }) => ({ syntax: `/${group.name} ${name}`, hint, param_hint }))
        : [{ syntax: `/${group.name}`, hint: group.hint, param_hint: group.param_hint }]);
      const localSyntax = new Set(local.map(({ syntax }) => syntax));
      choices.set([...local, ...gateway.filter(({ syntax }) => !localSyntax.has(syntax.toLowerCase()))]);
    } catch (failure) {
      if (mounted && props.sdk.active()) error.set((failure as Error).message);
    }
  }
  const local = () => isAppearanceCompletion(props.draft());
  let requested = false;
  effect(() => {
    if (local() || requested) return;
    requested = true;
    void load();
    props.ensureCatalog?.();
  });

  // The local `/mode` command sits next to Core's commands, never in place
  // of them: Core's own entry wins the same syntax.
  const modeChoices = (): Choice[] => [
    { syntax: "/mode", hint: copy("设置会话模式", "Set the conversation mode") },
    ...(props.modeIds?.() ?? []).map((id) => ({
      syntax: `/mode ${id}`,
      hint: copy(`使用${modeLabel(id, props.chinese())}模式`, `Use the ${modeLabel(id, props.chinese())} mode`),
    })),
    { syntax: "/mode default", hint: copy("跟随默认模式", "Follow the default mode") },
  ];

  const matches = () => {
    const query = props.draft().trimStart().toLowerCase();
    const keep = (choice: Choice) => {
      const syntax = choice.syntax.toLowerCase();
      return syntax.startsWith(query) && !(syntax === query && props.draft().endsWith(" "));
    };
    const merged: Choice[] = [];
    const seen = new Set<string>();
    const appearance = [
      { syntax: "/config", hint: copy("设置字体和主题", "Configure font or theme") },
      { syntax: "/theme", hint: copy("选择桌面主题", "Choose a Desktop theme") },
    ];
    const thinking: Choice[] = [];
    const levels = props.thinking?.() ?? [];
    for (const name of ["thinking", "think"]) {
      if (!thinkingNames().includes(name) || !levels.length) continue;
      thinking.push({ syntax: `/${name}`, hint: copy("推理档位 · Shift+Tab 切换", "Reasoning · Shift+Tab to cycle"), param_hint: "[level]" });
      if (query.startsWith(`/${name} `)) {
        for (const level of levels) thinking.push({ syntax: `/${name} ${level}`, hint: copy("仅当前会话", "This session only") });
      }
    }
    for (const choice of [...appearance, ...thinking, ...(choices() ?? []), ...modeChoices()]) {
      if (!keep(choice) || seen.has(choice.syntax)) continue;
      seen.add(choice.syntax);
      merged.push(choice);
    }
    return merged.slice(0, 12);
  };
  return (
    <If when={(!local() && !choices()) || matches().length > 0}>
      <PanelFloat inset class="max-h-40 gap-1 p-1">
        <If when={!local() && error()} else={
          <If when={local() || choices()} else={<PanelStatus message={copy("正在加载命令…", "Loading commands…")} />}>
            <Scroll>
              <Each of={matches()} key={(choice) => choice.syntax}>{(choice) => (
                <PanelAction tone="quiet" accessibilityLabel={choice().syntax} onPress={() => {
                  if (props.sdk.active()) props.select(`${choice().syntax}${choice().param_hint ? " " : ""}`);
                }} class="flex-row justify-start gap-2">
                  <Text class="shrink-0 text-sm font-medium text-foreground">{choice().syntax}</Text>
                  <Text class="flex-1 truncate text-xs text-muted-foreground">
                    {[choice().param_hint, choice().hint].filter(Boolean).join(" · ")}
                  </Text>
                </PanelAction>
              )}</Each>
            </Scroll>
          </If>
        }>{(message) => (
          <PanelAction tone="quiet" class="justify-start" onPress={() => void load()}>
            <Text class="text-xs text-destructive">{copy("命令加载失败。重试", "Couldn't load commands. Retry") + ` · ${message()}`}</Text>
          </PanelAction>
        )}</If>
      </PanelFloat>
    </If>
  );
}
