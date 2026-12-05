import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { modeLabel } from "./sessionModes";

type Command = { name: string; hint: string; param_hint?: string };
type CommandGroup = Command & { children?: Command[]; is_namespace: boolean };
type Choice = Omit<Command, "name"> & { syntax: string };

export function ChatCommands(props: {
  sdk: PanelSdk;
  draft: () => string;
  agent: () => string | null;
  chinese: () => boolean;
  select: (text: string) => void;
  /** The mode ids Core's catalogue offers, for the local `/mode` command. */
  modeIds?: () => string[];
  /** Asks for the mode catalogue when the command list is first read. */
  ensureCatalog?: () => void;
}) {
  const choices = signal<Choice[] | null>(null);
  const error = signal<string | null>(null);
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function load() {
    error.set(null);
    try {
      const agent = props.agent();
      const { commands } = await props.sdk.invoke("commands.list", {
        interface: "panel", ...(agent ? { agent_id: agent } : {}),
      }) as { commands: CommandGroup[] };
      if (!mounted || !props.sdk.active()) return;
      choices.set(commands.flatMap((group) => group.is_namespace
        ? (group.children ?? []).map(({ name, hint, param_hint }) => ({ syntax: `/${group.name} ${name}`, hint, param_hint }))
        : [{ syntax: `/${group.name}`, hint: group.hint, param_hint: group.param_hint }]));
    } catch (failure) {
      if (mounted && props.sdk.active()) error.set((failure as Error).message);
    }
  }
  void load();
  props.ensureCatalog?.();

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
    for (const choice of [...(choices() ?? []), ...modeChoices()]) {
      if (!keep(choice) || seen.has(choice.syntax)) continue;
      seen.add(choice.syntax);
      merged.push(choice);
    }
    return merged.slice(0, 12);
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
