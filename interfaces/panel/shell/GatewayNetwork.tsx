import { cleanup, horizontalSizeClass, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Environment = {
  id: string;
  name: string;
  status: string;
  version?: string | null;
  last_seen_at?: number | null;
  tags?: string[];
  commands?: { name: string }[];
};

function displayEndpoint(endpoint: string): string {
  if (endpoint === "desktop-ipc") return "Desktop IPC";
  try {
    return new URL(endpoint).host;
  } catch {
    return "Unavailable";
  }
}

export function GatewayNetwork(props: { sdk: PanelSdk; onReconnect: () => void; chinese: () => boolean }) {
  const { sdk } = props;
  const nodes = signal<Environment[] | null>(null);
  const name = signal("");
  const pending = signal(false);
  const refreshRequired = signal(false);
  const removal = signal<Environment | null>(null);
  const error = signal<string | null>(null);
  const enrolled = signal<{ id: string; name: string } | null>(null);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const connection = () => sdk.connection();
  const compact = () => horizontalSizeClass() === "compact";

  async function readNodes() {
    const reply = await sdk.invoke("environments.list") as { environments: Environment[] };
    if (active()) {
      nodes.set(reply.environments);
      refreshRequired.set(false);
    }
  }

  async function perform(action?: () => Promise<void>) {
    if (!active() || pending() || (action && refreshRequired())) return;
    pending.set(true);
    error.set(null);
    try {
      if (action) {
        await action();
        if (!active()) return;
        refreshRequired.set(true);
      }
      await readNodes();
    } catch (failure) {
      if (!active()) return;
      if (action && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        refreshRequired.set(true);
        removal.set(null);
        error.set("The outcome is unknown. Refresh nodes before making another change.");
      } else {
        error.set((failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  function enroll() {
    const nodeName = name().trim();
    if (!nodeName || removal() !== null) return;
    void perform(async () => {
      const result = await sdk.invoke("cluster.enroll", { node_name: nodeName, idempotency_key: newIdempotencyKey() }) as { node_id: string };
      if (!active()) return;
      enrolled.set({ id: result.node_id, name: nodeName });
      name.set("");
    });
  }

  function deregister() {
    const node = removal();
    if (!node) return;
    void perform(async () => {
      await sdk.invoke("cluster.deregister", { node: node.id, idempotency_key: newIdempotencyKey() });
      if (!active()) return;
      if (enrolled()?.id === node.id) enrolled.set(null);
      removal.set(null);
    });
  }

  return (
    <View class="rounded-xl border border-border gap-3 p-4">
      <Text class="font-medium text-foreground">Network</Text>
      <Text>Gateway connection: {connection().state}</Text>
      <Text>{displayEndpoint(connection().endpoint)}</Text>
      <Button class="self-start" onPress={props.onReconnect}>
        <Text>{props.chinese() ? "重新连接 Aleph" : "Reconnect to Aleph"}</Text>
      </Button>
      <If when={!compact()}>
        <View class="gap-2">
          <View class="flex-row items-center justify-between gap-2">
            <Text class="font-medium">Cluster nodes</Text>
            <Button disabled={pending()} onPress={() => void perform()}><Text>{nodes() ? "Refresh nodes" : "Load nodes"}</Text></Button>
          </View>
          <If when={error()}>{(detail) => <Text accessibilityLiveRegion="polite">{detail()}</Text>}</If>
          <If when={nodes()}>{(rows) => <>
            <If when={rows().length === 0}><Text>No cluster nodes</Text></If>
            <Each of={rows()} key={(node) => node.id}>{(node) => <View class="rounded border border-border gap-1 p-2">
              <Text>{node().name} · {node().status}</Text>
              <If when={node().version}>{(version) => <Text>Version {version()}</Text>}</If>
              <If when={node().last_seen_at}>{(seen) => <Text>Last seen {new Date(seen() * 1000).toLocaleString()}</Text>}</If>
              <If when={node().tags?.length}><Text>Tags: {node().tags?.join(", ")}</Text></If>
              <If when={node().commands?.length}><Text>Commands: {node().commands?.map(({ name }) => name).join(", ")}</Text></If>
              <Button disabled={pending() || refreshRequired() || removal() !== null} onPress={() => removal.set(node())}>
                <Text>Deregister {node().name}</Text>
              </Button>
            </View>}</Each>
            <View class="flex-row items-center gap-2">
              <Input class="flex-1" placeholder="Node name" accessibilityLabel="Node name" value={name()}
                onChange={({ value }) => name.set(value)} onSubmit={enroll} />
              <Button disabled={pending() || refreshRequired() || removal() !== null || !name().trim()}
                onPress={enroll}><Text>Enroll node</Text></Button>
            </View>
          </>}</If>
          <If when={enrolled()}>{(node) => <Text accessibilityLiveRegion="polite">{node().name} is enrolled. Configure that node to connect to this Gateway using its enrolled name.</Text>}</If>
          <If when={removal()}>{(node) => <View class="rounded border border-border gap-2 p-2">
            <Text>Deregister {node().name}? This disconnects the node and revokes its registration.</Text>
            <View class="flex-row gap-2">
              <Button disabled={pending()} onPress={() => removal.set(null)}><Text>Cancel</Text></Button>
              <Button disabled={pending() || refreshRequired()} onPress={deregister}><Text>Confirm deregistration</Text></Button>
            </View>
          </View>}</If>
        </View>
      </If>
    </View>
  );
}
