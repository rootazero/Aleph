import type { Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSection, PanelSelect } from "../ui";

const archetypes = ["assistant", "expert", "maker", "companion"] as const;
type Archetype = (typeof archetypes)[number];
type Agent = { id: string; name: string | null; description: string | null; model: string | null; is_default: boolean };
type Action = "create" | "delete";
export type AgentMutation = { action: Action | "default"; id: string; name?: string; archetype?: Archetype };
export function AgentManage(props: {
  agent?: Agent;
  action: Action;
  t: Translator;
  pending: () => boolean;
  mutate: (request: AgentMutation) => Promise<boolean>;
}) {
  const action = signal<Action | null>(null);
  const id = signal("");
  const name = signal(props.agent?.name ?? "");
  const archetype = signal<Archetype>("assistant");
  const busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  function open(next: Action) {
    if (busy() || props.pending()) return;
    id.set("");
    name.set(props.agent?.name ?? "");
    archetype.set("assistant");
    action.set(next);
  }

  async function submit() {
    const current = action();
    if (busy() || props.pending() || current === null) return;
    const agentId = props.agent?.id ?? id().trim();
    if (!agentId) return;
    busy.set(true);
    try {
      const confirmed = await props.mutate({ action: current, id: agentId, name: name().trim(), archetype: archetype() });
      if (mounted && confirmed) action.set(null);
    } finally {
      if (mounted) busy.set(false);
    }
  }

  const disabled = () => props.pending() || busy();
  const displayName = () => props.agent?.name || props.agent?.id;
  return <View class="gap-2">
    <If when={props.action === "create"} else={
      <PanelAction tone="danger" class="self-start" disabled={disabled()} onPress={() => open("delete")}
        label={props.t("agents.panel.manage_delete_agent")} />
    }>
      <PanelAction tone="primary" class="justify-center" disabled={disabled()} onPress={() => open("create")}
        accessibilityLabel={props.t("agents.panel.manage_new_agent")} accessibilityState={{ expanded: action() === "create" }}
        label={props.t("agents.panel.add_new_agent")} />
    </If>
    <If when={action() !== null}><PanelSection>
      <If when={action() === "create"}>
        <PanelInput value={id()} onChange={({ value }) => id.set(value)} readonly={disabled()}
          accessibilityLabel={props.t("agents.panel.manage_new_agent_id")} placeholder={props.t("agents.panel.settings_agent_id")} />
        <PanelInput value={name()} onChange={({ value }) => name.set(value)} readonly={disabled()}
          accessibilityLabel={props.t("agents.panel.settings_agent_name")} placeholder={props.t("agents.panel.settings_agent_name")} />
        <PanelSelect label={props.t("agents.panel.manage_agent_template")} value={archetype()} disabled={disabled()}
          items={archetypes.map((kind) => ({ value: kind, title: ({ assistant: props.t("agents.panel.template_assistant"), expert: props.t("agents.panel.template_expert"), maker: props.t("agents.panel.template_maker"), companion: props.t("agents.panel.template_companion") })[kind] }))}
          onChange={(value) => { const next = archetypes.find((kind) => kind === value); if (next) archetype.set(next); }} />
      </If>
      <If when={action() === "delete"}>
        <Text class="text-sm text-foreground">{props.t("agents.panel.manage_delete_display_name_and_move_its", { display_name: String(displayName()) })}</Text>
      </If>
      <View class="flex-row flex-wrap justify-end gap-2">
        <PanelAction tone="quiet" disabled={disabled()} onPress={() => action.set(null)} label={props.t("common.cancel")} />
        <PanelAction tone={action() === "create" ? "primary" : "danger"}
          disabled={disabled() || (action() === "create" && !id().trim())} onPress={() => void submit()}
          label={action() === "create" ? busy() ? props.t("agents.panel.manage_creating") : props.t("agents.panel.manage_create_agent")
            : busy() ? props.t("agents.panel.manage_deleting") : props.t("agents.panel.manage_confirm_deletion")} />
      </View>
    </PanelSection></If>
  </View>;
}
