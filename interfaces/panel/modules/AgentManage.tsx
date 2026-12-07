import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelInput } from "../shell/panelLook";
import { SettingsGroup } from "../shell/SettingsControls";
import { SettingsSelect } from "../shell/SettingsSelect";

const archetypes = ["assistant", "expert", "maker", "companion"] as const;
type Archetype = (typeof archetypes)[number];
type Agent = { id: string; name: string | null; description: string | null; model: string | null; is_default: boolean };
type Action = "create" | "delete";
export type AgentMutation = { action: Action | "default"; id: string; name?: string; archetype?: Archetype };
export function AgentManage(props: {
  agent?: Agent;
  action: Action;
  chinese: () => boolean;
  pending: () => boolean;
  mutate: (request: AgentMutation) => Promise<boolean>;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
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
      <PanelAction tone="danger" class="self-start" disabled={disabled()} onPress={() => open("delete")}>
        <Text class="text-destructive">{label("删除智能体", "Delete Agent")}</Text>
      </PanelAction>
    }>
      <PanelAction tone="primary" class="justify-center" disabled={disabled()} onPress={() => open("create")}
        accessibilityLabel={label("新建智能体", "New Agent")} accessibilityState={{ expanded: action() === "create" }}>
        <Text class="text-primary-foreground">{label("＋ 新建智能体", "＋ New Agent")}</Text>
      </PanelAction>
    </If>
    <If when={action() !== null}><SettingsGroup>
      <If when={action() === "create"}>
        <PanelInput value={id()} onChange={({ value }) => id.set(value)} readonly={disabled()}
          accessibilityLabel={label("新智能体 ID", "New Agent ID")} placeholder={label("智能体 ID", "Agent ID")} />
        <PanelInput value={name()} onChange={({ value }) => name.set(value)} readonly={disabled()}
          accessibilityLabel={label("智能体名称", "Agent name")} placeholder={label("智能体名称", "Agent name")} />
        <SettingsSelect label={label("智能体模板", "Agent template")} value={archetype()} disabled={disabled()}
          items={archetypes.map((kind) => ({ value: kind, title: label({ assistant: "助手", expert: "专家", maker: "创作者", companion: "伙伴" }[kind], kind) }))}
          onChange={(value) => { const next = archetypes.find((kind) => kind === value); if (next) archetype.set(next); }} />
      </If>
      <If when={action() === "delete"}>
        <Text>{label(`删除 ${displayName()} 并将其工作区移至废纸篓？`, `Delete ${displayName()} and move its workspace to trash?`)}</Text>
      </If>
      <View class="flex-row flex-wrap justify-end gap-2">
        <PanelAction disabled={disabled()} onPress={() => action.set(null)}><Text>{label("取消", "Cancel")}</Text></PanelAction>
        <PanelAction tone={action() === "create" ? "primary" : "danger"}
          disabled={disabled() || (action() === "create" && !id().trim())} onPress={() => void submit()}>
          <Text class={action() === "create" ? "text-primary-foreground" : "text-destructive"}>
            {action() === "create" ? busy() ? label("正在创建…", "Creating…") : label("创建智能体", "Create Agent")
              : busy() ? label("正在删除…", "Deleting…") : label("确认删除", "Confirm deletion")}
          </Text>
        </PanelAction>
      </View>
    </SettingsGroup></If>
  </View>;
}
