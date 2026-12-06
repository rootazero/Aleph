import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type TeamSummary = {
  id: string;
  name: string;
  status: string;
  leader_id: string;
  member_count: number;
};

type Row = { id: string; label: string; detail: string };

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

export function AgentLinks(props: { sdk: PanelSdk; agentId: string; page: "channels" | "teams" }) {
  const { sdk, agentId, page } = props;
  const channels = page === "channels";
  const rows = signal<Row[] | null>(null);
  const error = signal<string | null>(null);
  let read = 0;
  cleanup(() => { read++; });

  async function load() {
    const current = ++read;
    rows.set(null);
    error.set(null);
    try {
      let result: Row[];
      if (channels) {
        const bindings = await readAgentBindings(sdk);
        result = (bindings.get(agentId) ?? [])
          .map((channel) => ({ id: channel, label: channel, detail: "" }));
      } else {
        const value = (await sdk.invoke("agents.teams", { agent_id: agentId })) as { teams: TeamSummary[] };
        result = value.teams.map((team) => ({
          id: team.id,
          label: team.name,
          detail: `${team.status} · Leader ${team.leader_id} · ${team.member_count} members`,
        }));
      }
      if (current === read && sdk.active()) rows.set(result);
    } catch (cause) {
      if (current !== read || !sdk.active()) return;
      error.set(cause instanceof RpcError && cause.code === -32000
        ? "This Agent page requires administrator permission."
        : "Could not load Agent information.");
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <If when={error()} else={<List
      each={rows() ?? []}
      keyExtractor={(row) => row.id}
      class="flex-1"
      empty={<Text class="text-muted-foreground">{rows() === null ? "Loading…" : channels ? "No channels bound" : "No team memberships"}</Text>}
    >
      {(row) => <View class="gap-1 border-b border-border px-2 py-3">
        <Text class="text-foreground">{row().label}</Text>
        <If when={row().detail}><Text class="text-muted-foreground">{row().detail}</Text></If>
      </View>}
    </List>}>
      <Text class="text-destructive">{error()}</Text>
      <Button onPress={() => void load()}><Text>Retry</Text></Button>
    </If>
  </View>;
}
