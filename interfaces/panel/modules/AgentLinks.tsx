import { cleanup, List, Scroll, signal, Text, View } from "nsh";
import { PANEL_CARD, PanelAction } from "../shell/panelLook";
import { SettingsGroup } from "../shell/SettingsControls";
import { SettingsBadge } from "../shell/SettingsRows";
import { type PanelSdk, RpcError } from "../shell/sdk";

type TeamSummary = {
  id: string;
  name: string;
  status: string;
  leader_id: string;
  member_count: number;
};

type LinkError = "denied" | "failed";

export async function readAgentBindings(sdk: PanelSdk): Promise<Map<string, string[]>> {
  const value = await sdk.invoke("agents.bindings") as { bindings?: Record<string, string[]> } | null;
  const bindings = value?.bindings;
  if (!bindings || typeof bindings !== "object" || Array.isArray(bindings)) throw new Error("Invalid Agent bindings");
  const entries = Object.entries(bindings);
  if (entries.some(([, channels]) => !Array.isArray(channels) || channels.some((channel) => typeof channel !== "string"))) {
    throw new Error("Invalid Agent channels");
  }
  return new Map(entries);
}

function LinkErrorNotice(props: { error: LinkError; chinese: () => boolean; retry: () => void }) {
  const message = () => props.error === "denied"
    ? props.chinese() ? "需要管理员权限才能查看此智能体页面。" : "This Agent page requires administrator permission."
    : props.chinese() ? "无法加载智能体信息。" : "Could not load Agent information.";
  return <SettingsGroup>
    <Text class="text-destructive">{message()}</Text>
    <PanelAction class="self-start" onPress={props.retry}><Text>{props.chinese() ? "重试" : "Retry"}</Text></PanelAction>
  </SettingsGroup>;
}

export function AgentChannels(props: {
  channels: readonly string[];
  loading: boolean;
  error: LinkError | null;
  chinese: () => boolean;
  retry: () => void;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  return <Scroll class="flex-1 min-h-0" scrollbar>
    <If when={props.error} else={
      <SettingsGroup title={label("通道绑定", "Channel Binding")}>
        <If when={!props.loading} else={<Text class="text-sm text-muted-foreground">{label("正在加载通道绑定…", "Loading channel bindings…")}</Text>}>
          <If when={props.channels.length} else={<>
            <SettingsBadge label={label("未绑定", "Not Bound")} />
            <Text class="text-muted-foreground">{label("前往设置 → 通道绑定此智能体。", "Go to Settings → Channels to bind this agent.")}</Text>
          </>}>
            <SettingsBadge label={label("已绑定", "BOUND")} tone="positive" />
            <View class="flex-row flex-wrap gap-2">
              <Each of={props.channels} key={(channel) => channel}>{(channel) => <SettingsBadge label={channel()} />}</Each>
            </View>
          </If>
        </If>
      </SettingsGroup>
    }>{(error) => <LinkErrorNotice error={error()} chinese={props.chinese} retry={props.retry} />}</If>
  </Scroll>;
}

export function AgentTeams(props: { sdk: PanelSdk; agentId: string; chinese: () => boolean }) {
  const { sdk, agentId } = props;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const teams = signal<TeamSummary[] | null>(null);
  const error = signal<LinkError | null>(null);
  let read = 0;
  cleanup(() => { read++; });

  async function load() {
    const current = ++read;
    teams.set(null);
    error.set(null);
    try {
      const value = await sdk.invoke("agents.teams", { agent_id: agentId }) as { teams: TeamSummary[] };
      if (!Array.isArray(value.teams)) throw new Error("Invalid Agent teams");
      if (current === read && sdk.active()) teams.set(value.teams);
    } catch (cause) {
      if (current === read && sdk.active()) error.set(cause instanceof RpcError && cause.code === -32000 ? "denied" : "failed");
    }
  }

  void load();
  return <View class="flex-1 min-h-0 gap-2">
    <If when={error()} else={<List each={teams() ?? []} keyExtractor={(team) => team.id} class="flex-1"
      empty={<If when={teams() !== null} else={<Text class="text-muted-foreground">{label("正在加载团队…", "Loading teams…")}</Text>}>
        <SettingsGroup title={label("未加入团队", "No team memberships")}>
          <Text class="text-muted-foreground">{label("可以请任意智能体创建一个包含此智能体的团队。", "Ask any agent to create a team that includes this agent as a member.")}</Text>
        </SettingsGroup>
      </If>}>
      {(team) => <View class={`${PANEL_CARD} mb-2 gap-2 p-3`}>
        <View class="flex-row items-center gap-2">
          <Text class="min-w-0 flex-1 truncate font-semibold text-foreground">{team().name || team().id}</Text>
          <SettingsBadge label={team().status === "active" ? label("活跃", "Active")
              : team().status === "disbanded" ? label("已解散", "Disbanded") : team().status}
            tone={team().status === "active" ? "positive" : undefined} />
        </View>
        <Text class="text-sm text-muted-foreground">{label(`负责人 ${team().leader_id} · ${team().member_count} 位成员`,
          `Leader ${team().leader_id} · ${team().member_count} ${team().member_count === 1 ? "member" : "members"}`)}</Text>
      </View>}
    </List>}>{(failure) => <LinkErrorNotice error={failure()} chinese={props.chinese} retry={() => void load()} />}</If>
  </View>;
}
