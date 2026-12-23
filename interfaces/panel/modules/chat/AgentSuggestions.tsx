import { computed, effect, keymap, linkedSignal, List, Text, type ListRef } from "nsh";
import { PanelAction } from "../../ui";

export type AgentSuggestion = { id: string; name?: string };

export function AgentSuggestions(props: {
  kind: "team" | "direct";
  agents: () => AgentSuggestion[] | null;
  query: () => string;
  focused: () => boolean;
  chinese: () => boolean;
  dismiss(): void;
  select(agent: AgentSuggestion): void;
}) {
  const selected = linkedSignal(() => {
    props.query();
    return 0;
  });
  let list: ListRef | undefined;
  const matches = computed(() => {
    const query = props.query().toLowerCase();
    return (props.agents() ?? []).filter(({ id, name }) => id.toLowerCase().includes(query)
      || name?.toLowerCase().includes(query));
  });
  const activeMember = computed(() => matches()[Math.min(selected(), matches().length - 1)]);
  effect(() => {
    if (!props.focused()) return;
    const cancel = keymap.bind("escape", props.dismiss, { when: "always" });
    if (!matches().length) return cancel;
    const move = (delta: number) => {
      const count = matches().length;
      if (!count) return;
      const index = (Math.min(selected(), count - 1) + delta + count) % count;
      selected.set(index);
      list?.scrollToIndex({ index, animated: false });
    };
    const previous = keymap.bind("up", () => move(-1), { when: "always", repeat: true });
    const next = keymap.bind("down", () => move(1), { when: "always", repeat: true });
    const accept = keymap.bind("enter", () => {
      const member = activeMember();
      if (member) props.select(member);
    }, { when: "always" });
    return () => { cancel(); previous(); next(); accept(); };
  });
  const team = props.kind === "team";
  const action = () => team ? (props.chinese() ? "点名" : "Mention") : (props.chinese() ? "切换到" : "Switch to");
  const empty = () => team ? (props.chinese() ? "没有匹配的团队成员" : "No matching team members")
    : (props.chinese() ? "没有匹配的 Agent" : "No matching agents");
  return <If when={props.agents()}>
    <List each={matches()} keyExtractor={(agent) => agent.id} ref={(ref) => { list = ref; }}
      style={{ height: Math.max(1, Math.min(4, matches().length)) * 30 }}
      empty={<Text class="text-sm text-muted-foreground">{empty()}</Text>}>
      {(member) => {
        const display = () => member().name ? `${member().name} (@${member().id})` : `@${member().id}`;
        const active = () => activeMember()?.id === member().id;
        return <PanelAction tone="quiet" class="h-[30px] items-start justify-center px-2 selected:bg-sidebar-accent"
          selected={active()} accessibilityState={{ selected: active() }} accessibilityLabel={`${action()} ${display()}`}
          onPress={() => props.select(member())}><Text class="text-sm text-foreground">{display()}</Text></PanelAction>;
      }}
    </List>
  </If>;
}
