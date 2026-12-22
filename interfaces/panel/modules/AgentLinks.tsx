import type { Translator } from "../i18n";
import { cleanup, List, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelBadge, PanelSection, PanelStatus } from "../ui";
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

function LinkErrorNotice(props: { error: LinkError; t: Translator; retry: () => void }) {
  const message = () => props.error === "denied"
    ? props.t("agents.panel.links_this_agent_page_requires_administrator_permission")
    : props.t("agents.panel.links_could_not_load_agent_information");
  return <PanelSection>
    <PanelStatus error message={message()} />
    <PanelAction class="self-start" onPress={props.retry} label={props.t("agents.panel.links_retry")} />
  </PanelSection>;
}

export function AgentChannels(props: {
  channels: readonly string[];
  loading: boolean;
  error: LinkError | null;
  t: Translator;
  retry: () => void;
}) {
  return <Scroll class="flex-1 min-h-0" scrollbar>
    <If when={props.error} else={
      <PanelSection title={props.t("agents.panel.links_channel_binding")}>
        <If when={!props.loading} else={<PanelStatus message={props.t("agents.panel.links_loading_channel_bindings")} />}>
          <If when={props.channels.length} else={<>
            <PanelBadge label={props.t("agents.panel.links_not_bound")} />
            <Text class="text-sm text-muted-foreground">{props.t("agents.panel.links_go_to_settings_channels_to_bind")}</Text>
          </>}>
            <PanelBadge label={props.t("agents.panel.links_bound")} tone="positive" />
            <View class="flex-row flex-wrap gap-2">
              <Each of={props.channels} key={(channel) => channel}>{(channel) => <PanelBadge label={channel()} />}</Each>
            </View>
          </If>
        </If>
      </PanelSection>
    }>{(error) => <LinkErrorNotice error={error()} t={props.t} retry={props.retry} />}</If>
  </Scroll>;
}

export function AgentTeams(props: { sdk: PanelSdk; agentId: string; t: Translator }) {
  const { sdk, agentId } = props;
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
      empty={<If when={teams() !== null} else={<PanelStatus message={props.t("agents.panel.links_loading_teams")} />}>
        <PanelSection title={props.t("agents.panel.links_no_team_memberships")}>
          <Text class="text-sm text-muted-foreground">{props.t("agents.panel.links_ask_any_agent_to_create_a")}</Text>
        </PanelSection>
      </If>}>
      {(team) => <View class="mb-2"><PanelSection>
        <View class="flex-row items-center gap-2">
          <Text class="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">{team().name || team().id}</Text>
          <PanelBadge label={team().status === "active" ? props.t("agents.panel.links_active")
              : team().status === "disbanded" ? props.t("agents.panel.links_disbanded") : team().status}
            tone={team().status === "active" ? "positive" : undefined} />
        </View>
        <Text class="text-sm text-muted-foreground">{props.t("agents.panel.team_members", { leader: team().leader_id, count: team().member_count })}</Text>
      </PanelSection></View>}
    </List>}>{(failure) => <LinkErrorNotice error={failure()} t={props.t} retry={() => void load()} />}</If>
  </View>;
}
