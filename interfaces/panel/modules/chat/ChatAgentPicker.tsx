import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";

type Agent = { id: string; name?: string | null };
type Roster = { agents: Agent[]; default_id?: string | null };

export function ChatAgentPicker(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  selected: () => string | null;
  disabled: () => boolean;
  onDefault: (id: string | null) => void;
  select: (id: string | null) => void;
}) {
  const roster = signal<Roster | null>(null);
  const open = signal(false);
  const error = signal<string | null>(null);
  const loading = signal(false);
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const defaultName = () => {
    const entry = roster()?.agents.find((agent) => agent.id === roster()?.default_id);
    return entry?.name || entry?.id || copy("默认代理", "Default agent");
  };
  const name = () => {
    const id = props.selected();
    return id ? roster()?.agents.find((agent) => agent.id === id)?.name || id : defaultName();
  };
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();

  async function load() {
    if (!active() || loading()) return;
    loading.set(true);
    error.set(null);
    try {
      const result = await props.sdk.invoke("agents.list") as Roster;
      if (active()) {
        roster.set(result);
        props.onDefault(result.default_id ?? null);
      }
    } catch (failure) {
      if (active()) error.set((failure as Error).message);
    } finally {
      if (active()) loading.set(false);
    }
  }

  const choose = (id: string | null) => {
    if (!active() || props.disabled()) return;
    open.set(false);
    props.select(id);
  };
  void load();
  return (
    <View class="min-w-0 flex-1 gap-1">
      <Button accessibilityLabel={`${copy("新对话代理", "Agent for new conversations")}: ${name()}`}
        disabled={props.disabled()} onPress={() => {
          open.update((value) => !value);
          if (open()) void load();
        }} class="flex-row items-center gap-2 rounded-lg bg-muted px-2 py-1.5 hover:bg-sidebar-accent focus-visible:bg-sidebar-accent">
        <Text class="flex-1 truncate text-sm text-sidebar-foreground">{name()}</Text>
        <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>{open() ? "⌃" : "⌄"}</Text>
      </Button>
      <If when={open()}>
        <View class="max-h-44 gap-1 rounded-lg border border-input bg-background p-1">
          <If when={error()}>{(message) => <Text class="px-1 text-xs text-destructive">{message()}</Text>}</If>
          <If when={loading() && !roster()}><Text class="px-1 text-xs text-muted-foreground">{copy("正在加载…", "Loading…")}</Text></If>
          <Scroll>
            <Button disabled={props.disabled()} accessibilityState={{ selected: props.selected() === null }}
              onPress={() => choose(null)} class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
              <Text class="text-sm text-foreground">{copy("使用默认代理", "Use default agent")}</Text>
            </Button>
            <Each of={roster()?.agents ?? []} key={(agent) => agent.id}>{(agent) => (
              <Button disabled={props.disabled()} accessibilityState={{ selected: props.selected() === agent().id }}
                onPress={() => choose(agent().id)} class="rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
                <Text class="text-sm text-foreground">{agent().name || agent().id}</Text>
              </Button>
            )}</Each>
          </Scroll>
        </View>
      </If>
    </View>
  );
}
