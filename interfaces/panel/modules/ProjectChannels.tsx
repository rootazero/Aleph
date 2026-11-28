import { cleanup, Text, View, List, signal } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Binding = {
  channel_id: string;
  peer_kind: "group" | "thread";
  peer_id: string;
  label: string | null;
};

export function ProjectChannels(props: {
  sdk: PanelSdk;
  projectId: string;
  onUnavailable: () => void;
}) {
  const rows = signal<Binding[] | null>(null);
  const error = signal(false);
  const loading = signal(true);
  let request = 0;
  cleanup(() => { request++; });

  async function load() {
    const current = ++request;
    rows.set(null);
    error.set(false);
    loading.set(true);
    try {
      const result = await props.sdk.invoke("projects.channel.list", { project_id: props.projectId }) as { bindings: Binding[] };
      if (current === request && props.sdk.active()) rows.set(result.bindings);
    } catch (cause) {
      if (current !== request || !props.sdk.active()) return;
      if (cause instanceof RpcError && cause.code === -32009) props.onUnavailable();
      else error.set(true);
    } finally {
      if (current === request && props.sdk.active()) loading.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">Project channels</Text>
      <Button disabled={loading()} onPress={() => void load()}><Text>Refresh project channels</Text></Button>
    </View>
    <If when={loading()}><Text class="text-muted-foreground">Loading channels…</Text></If>
    <If when={error()}><Text class="text-destructive">Could not load project channels.</Text></If>
    <If when={rows()}>{(bindings) => <List each={bindings()} class="flex-1"
      keyExtractor={(row) => JSON.stringify([row.channel_id, row.peer_kind, row.peer_id])}
      empty={<Text class="text-muted-foreground">No channels bound.</Text>}>
      {(row) => <View class="gap-1 border-b border-border px-2 py-3">
        <Text class="text-foreground">{row().label ?? row().peer_id}</Text>
        <Text class="text-muted-foreground">{row().channel_id} · {row().peer_kind === "group" ? "Group" : "Thread"} · {row().peer_id}</Text>
      </View>}
    </List>}</If>
  </View>;
}
