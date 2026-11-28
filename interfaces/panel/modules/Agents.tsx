import { List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type AgentSummary = {
  id: string;
  name: string | null;
  description: string | null;
  model: string | null;
  is_default: boolean;
};

type Roster = { agents: AgentSummary[] };

export function Agents(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const agents = signal<AgentSummary[] | null>(null);
  const loading = signal(false);
  const failed = signal(false);

  async function refresh() {
    if (loading()) return;
    loading.set(true);
    failed.set(false);
    try {
      const roster = (await sdk.invoke("agents.list")) as Roster;
      agents.set(roster.agents);
    } catch {
      if (!sdk.active()) return;
      agents.set(null);
      failed.set(true);
    } finally {
      if (sdk.active()) loading.set(false);
    }
  }

  void refresh();

  return (
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-lg font-semibold text-foreground">Agents</Text>
        <Button onPress={refresh} disabled={loading()} accessibilityLabel="Refresh agents">
          <Text>Refresh</Text>
        </Button>
      </View>
      <If when={failed()}>
        <Text class="text-destructive">Agent directory is unavailable.</Text>
      </If>
      <If when={loading() && agents() === null}>
        <Text class="text-muted-foreground">Loading agents…</Text>
      </If>
      <If when={agents()}>
        {(rows) => (
          <List
            each={rows()}
            keyExtractor={(agent) => agent.id}
            empty={<Text class="text-muted-foreground">No agents</Text>}
            class="flex-1"
          >
            {(agent) => (
              <View class="gap-1 border-b border-border px-2 py-3">
                <Text class="font-semibold text-foreground">{agent().name || agent().id}</Text>
                <If when={agent().is_default}>
                  <Text class="text-muted-foreground">Default agent</Text>
                </If>
                <If when={agent().description}>
                  <Text class="text-foreground">{agent().description}</Text>
                </If>
                <If when={agent().model}>
                  <Text class="text-muted-foreground">{agent().model}</Text>
                </If>
              </View>
            )}
          </List>
        )}
      </If>
    </View>
  );
}
