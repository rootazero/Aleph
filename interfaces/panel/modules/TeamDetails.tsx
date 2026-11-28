import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";

type TeamDetail = {
  team: { id: string; name: string; description: string; status: string; leader_id: string };
  members: { agent_id: string; role: string }[];
};

export function TeamDetails(props: { sdk: PanelSdk; teamId: string; onUnavailable: () => void }) {
  const details = signal<TeamDetail | null>(null);
  const loading = signal(false);
  const error = signal(false);
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => props.sdk.active() && !disposed;

  async function load() {
    if (loading()) return;
    details.set(null);
    error.set(false);
    loading.set(true);
    try {
      const reply = await props.sdk.invoke("teams.get", {
        team_id: props.teamId, include_tasks: false,
      }) as TeamDetail;
      if (reply?.team?.id !== props.teamId || !Array.isArray(reply.members)) {
        throw new Error("Invalid team details response.");
      }
      if (current()) details.set(reply);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else error.set(true);
    } finally {
      if (current()) loading.set(false);
    }
  }

  void load();
  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3 p-2">
      <Button class="self-start" disabled={loading()} onPress={() => void load()}><Text>Refresh team details</Text></Button>
      <If when={loading()}><Text class="text-muted-foreground">Loading team details…</Text></If>
      <If when={error()}><Text class="text-destructive">Unable to read team details.</Text></If>
      <If when={details()}>{(data) => <View class="gap-2">
        <Text class="font-semibold text-foreground">{data().team.name}</Text>
        <If when={data().team.description}><Text class="text-foreground">{data().team.description}</Text></If>
        <Text class="text-muted-foreground">Status · {data().team.status.replaceAll("_", " ")}</Text>
        <Text class="text-muted-foreground">Lead · {data().team.leader_id}</Text>
        <Text class="font-semibold text-foreground">Members</Text>
        <If when={data().members.length === 0}><Text class="text-muted-foreground">No team members.</Text></If>
        <Each of={data().members} key={(member) => member.agent_id}>{(row) =>
          <View class="flex-row flex-wrap justify-between gap-2 border-b border-border py-2">
            <Text class="text-foreground">{row().agent_id}</Text>
            <Text class="text-muted-foreground">{row().role}</Text>
          </View>}
        </Each>
      </View>}</If>
    </View>
  </Scroll>;
}
