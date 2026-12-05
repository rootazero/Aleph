import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";

type Command = { name: string; hint: string; param_hint?: string };
export type ModeAction = { kind: "set"; id: string } | { kind: "configure" };
export type CommandGroup = Command & { children?: Command[]; is_namespace: boolean; mode_action?: ModeAction };
type Choice = Omit<Command, "name"> & { syntax: string };

export async function loadChatCommands(sdk: PanelSdk, agent: string | null): Promise<CommandGroup[]> {
  const result = await sdk.invoke("commands.list", {
    interface: "panel", ...(agent ? { agent_id: agent } : {}),
  }) as { commands?: CommandGroup[] } | null;
  if (!Array.isArray(result?.commands)) throw new Error("Missing command catalog");
  return result.commands;
}

export function ChatCommands(props: {
  sdk: PanelSdk;
  draft: () => string;
  load: () => Promise<CommandGroup[]>;
  chinese: () => boolean;
  select: (text: string) => void;
}) {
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
      const gateway = commands.filter((entry) => entry !== configure).flatMap((group) => group.is_namespace
        ? (group.children ?? []).map(({ name, hint, param_hint }) => ({ syntax: `/${group.name} ${name}`, hint, param_hint }))
        : [{ syntax: `/${group.name}`, hint: group.hint, param_hint: group.param_hint }]);
      const localSyntax = new Set(local.map(({ syntax }) => syntax));
      choices.set([...local, ...gateway.filter(({ syntax }) => !localSyntax.has(syntax.toLowerCase()))]);
    } catch (failure) {
      if (mounted && props.sdk.active()) error.set((failure as Error).message);
    }
  }
  void load();

  const matches = () => {
    const query = props.draft().trimStart().toLowerCase();
    return choices()?.filter((choice) => {
      const syntax = choice.syntax.toLowerCase();
      return syntax.startsWith(query) && !(syntax === query && props.draft().endsWith(" "));
    }).slice(0, 12) ?? [];
  };
  return (
    <If when={!choices() || matches().length > 0}>
      <View class="max-h-40 gap-1 rounded-lg border border-input bg-background p-1">
        <If when={error()} else={
          <If when={choices()} else={<Text class="px-2 py-1 text-xs text-muted-foreground">{copy("正在加载命令…", "Loading commands…")}</Text>}>
            <Scroll>
              <Each of={matches()} key={(choice) => choice.syntax}>{(choice) => (
                <Button accessibilityLabel={choice().syntax} onPress={() => {
                  if (props.sdk.active()) props.select(`${choice().syntax}${choice().param_hint ? " " : ""}`);
                }} class="flex-row items-center justify-start gap-2 rounded-md px-2 py-1 hover:bg-muted focus-visible:bg-muted">
                  <Text class="shrink-0 text-sm font-medium text-foreground">{choice().syntax}</Text>
                  <Text class="flex-1 truncate text-xs text-muted-foreground">
                    {[choice().param_hint, choice().hint].filter(Boolean).join(" · ")}
                  </Text>
                </Button>
              )}</Each>
            </Scroll>
          </If>
        }>{(message) => (
          <Button onPress={() => void load()} class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
            <Text class="text-xs text-destructive">{copy("命令加载失败。重试", "Couldn't load commands. Retry") + ` · ${message()}`}</Text>
          </Button>
        )}</If>
      </View>
    </If>
  );
}
