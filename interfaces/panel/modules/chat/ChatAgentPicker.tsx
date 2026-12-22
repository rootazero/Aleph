import type { Translator } from "../../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelFloat, PanelStatus } from "../../ui";

type Agent = { id: string; name?: string | null };
type Roster = { agents: Agent[]; default_id?: string | null };

export function ChatAgentPicker(props: {
  sdk: PanelSdk;
  t: Translator;
  selected: () => string | null;
  disabled: () => boolean;
  onDefault: (id: string | null) => void;
  select: (id: string | null) => void;
}) {
  const roster = signal<Roster | null>(null);
  const open = signal(false);
  const error = signal<string | null>(null);
  const loading = signal(false);
  const defaultName = () => {
    const entry = roster()?.agents.find((agent) => agent.id === roster()?.default_id);
    return entry?.name || entry?.id || props.t("chat.panel.chat_agent_picker_default_agent");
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
      <PanelAction accessibilityLabel={`${props.t("chat.panel.chat_agent_picker_agent_for_new_conversations")}: ${name()}`}
        disabled={props.disabled()} onPress={() => {
          open.update((value) => !value);
          if (open()) void load();
        }} class="flex-row gap-2">
        <Text class="flex-1 truncate text-sm text-foreground">{name()}</Text>
        <Text class="text-xs text-muted-foreground" accessibilityElementsHidden>{open() ? "⌃" : "⌄"}</Text>
      </PanelAction>
      <If when={open()}>
        <PanelFloat inset class="max-h-44 gap-1 p-1">
          <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
          <If when={loading() && !roster()}><PanelStatus message={props.t("chat.panel.chat_agent_picker_loading")} /></If>
          <Scroll>
            <PanelAction tone="quiet" class="justify-start" disabled={props.disabled()}
              accessibilityState={{ selected: props.selected() === null }} onPress={() => choose(null)}>
              <Text class="text-sm text-foreground">{props.t("chat.panel.chat_agent_picker_use_default_agent")}</Text>
            </PanelAction>
            <Each of={roster()?.agents ?? []} key={(agent) => agent.id}>{(agent) => (
              <PanelAction tone="quiet" class="justify-start" disabled={props.disabled()}
                accessibilityState={{ selected: props.selected() === agent().id }} onPress={() => choose(agent().id)}>
                <Text class="text-sm text-foreground">{agent().name || agent().id}</Text>
              </PanelAction>
            )}</Each>
          </Scroll>
        </PanelFloat>
      </If>
    </View>
  );
}
