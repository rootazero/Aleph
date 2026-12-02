import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type McpServer = {
  id: string;
  name: string;
  command: string;
  args?: string[];
  env?: Record<string, string>;
  enabled: boolean;
  requires_runtime?: string;
  usage?: { calls?: number; idle_days?: number };
};
type EnvironmentField = { id: number; key: string; value: string };
type Draft = {
  server: McpServer | null;
  name: string;
  command: string;
  args: string;
  enabled: boolean;
  env: EnvironmentField[];
};

function secretField(name: string) {
  // Match the existing Core readback redaction policy for the input type.
  return /KEY|SECRET|TOKEN|PASSWORD|PASS|CREDENTIAL/i.test(name);
}

export function GatewayMcp(props: { sdk: PanelSdk }) {
  const servers = signal<McpServer[] | null>(null);
  const draft = signal<Draft | null>(null);
  const busy = signal(false);
  const error = signal<string | null>(null);
  const confirmRemove = signal(false);
  const needsRefresh = signal(false);
  let fieldId = 0;
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function run(operation: () => Promise<void>) {
    if (busy() || disposed) return;
    busy.set(true);
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!disposed) error.set(failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  async function readServers() {
    const result = await props.sdk.invoke("mcp_config.list") as { servers?: McpServer[] };
    if (!Array.isArray(result?.servers)) throw new Error("Gateway returned an unreadable MCP server list.");
    if (!disposed) servers.set(result.servers);
  }

  function edit(server: McpServer | null) {
    confirmRemove.set(false);
    draft.set({
      server,
      name: server?.name ?? "",
      command: server?.command ?? "",
      args: server?.args?.join("\n") ?? "",
      enabled: server?.enabled ?? true,
      env: Object.entries(server?.env ?? {}).map(([key, value]) => ({ id: ++fieldId, key, value })),
    });
  }

  function open(id: string) {
    void run(async () => {
      const result = await props.sdk.invoke("mcp_config.get", { id }) as { server?: McpServer };
      if (result?.server?.id !== id) throw new Error("Gateway returned an unreadable MCP server.");
      if (!disposed) edit(result.server);
    });
  }

  function close() {
    draft.set(null);
    confirmRemove.set(false);
  }

  function refresh() {
    void run(async () => {
      await readServers();
      if (disposed) return;
      if (needsRefresh()) close();
      needsRefresh.set(false);
    });
  }

  function patch(fields: Partial<Draft>) {
    const current = draft();
    if (current) draft.set({ ...current, ...fields });
  }

  function changeEnv(id: number, fields: Partial<EnvironmentField>) {
    patch({ env: draft()?.env.map(field => field.id === id ? { ...field, ...fields } : field) ?? [] });
  }

  function mutate(method: string, params: Record<string, unknown>) {
    void run(async () => {
      try {
        await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
      } catch (failure) {
        if (!disposed && (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE)) {
          needsRefresh.set(true);
          throw new Error("The MCP change may have reached the Gateway. Refresh to check the saved state.");
        }
        throw failure;
      }
      if (disposed) return;
      needsRefresh.set(true);
      close();
      await readServers();
      if (!disposed) needsRefresh.set(false);
    });
  }

  function save(current: Draft) {
    const entries = current.env.map(({ key, value }) => [key.trim(), value] as const);
    if (entries.some(([key]) => !key) || new Set(entries.map(([key]) => key)).size !== entries.length) {
      error.set("Enter a distinct name for each environment variable.");
      return;
    }
    const args = current.server?.args?.join("\n") === current.args
      ? current.server.args
      : current.args.split(/\r?\n/).filter(value => value.length > 0);
    const config = {
      command: current.command.trim(),
      args,
      env: Object.fromEntries(entries),
      enabled: current.enabled,
      requires_runtime: current.server?.requires_runtime,
    };
    if (current.server) mutate("mcp_config.update", { id: current.server.id, config });
    else mutate("mcp_config.create", { name: current.name.trim(), config });
  }

  const disabled = () => busy() || needsRefresh();
  refresh();
  return (
    <View class="gap-3">
      <Text class="text-lg text-foreground">MCP servers</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={busy()} onPress={refresh}><Text>Refresh MCP servers</Text></Button>
        <Button disabled={disabled() || servers() === null} onPress={() => edit(null)}><Text>New MCP server</Text></Button>
      </View>
      <If when={error()}>{message => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={servers()?.length === 0 && !busy()}><Text>No MCP servers.</Text></If>
      <Each of={servers() ?? []} key={server => server.id}>
        {server => (
          <Button accessibilityLabel={`Open MCP server ${server().id}`} disabled={disabled()} onPress={() => open(server().id)}>
            <View class="gap-1">
              <Text>{server().name}</Text>
              <Text>{server().command || "Remote connection"} · {server().enabled ? "Auto-start" : "Manual start"}</Text>
              <If when={server().usage?.calls !== undefined}>
                <Text>{server().usage?.calls} calls{server().usage?.idle_days == null ? "" : ` · ${server().usage?.idle_days} idle days`}</Text>
              </If>
            </View>
          </Button>
        )}
      </Each>
      <If when={draft()}>{current => (
        <View class="gap-2">
          <Text>{current().server ? `Edit ${current().name}` : "Create MCP server"}</Text>
          <If when={!current().server}>
            <Input accessibilityLabel="Server name" placeholder="Server name" value={current().name} disabled={disabled()} onChange={({ value }) => patch({ name: value })} />
            <Button accessibilityLabel="Start automatically" disabled={disabled()} onPress={() => patch({ enabled: !current().enabled })}>
              <Text>{current().enabled ? "Auto-start on" : "Auto-start off"}</Text>
            </Button>
          </If>
          <If when={!current().server || current().server?.command !== ""}>
            <Input accessibilityLabel="Command" placeholder="Command" value={current().command} autoCorrect={false} disabled={disabled()} onChange={({ value }) => patch({ command: value })} />
            <Input accessibilityLabel="Arguments" placeholder="One argument per line" value={current().args} multiline disabled={disabled()} onChange={({ value }) => patch({ args: value })} />
          </If>
          <Each of={current().env} key={field => field.id}>
            {(field, index) => (
              <View class="gap-1">
                <Input accessibilityLabel={`Environment key ${index() + 1}`} placeholder="Variable name" value={field().key} autoCorrect={false} disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { key: value })} />
                <Input accessibilityLabel={`Environment value ${index() + 1}`} placeholder={current().server && secretField(field().key) ? "Leave blank to keep the saved value" : "Value"} value={field().value} masked={secretField(field().key)} autoComplete="off" disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { value })} />
                <Button disabled={disabled()} onPress={() => patch({ env: current().env.filter(entry => entry.id !== field().id) })}><Text>Remove variable</Text></Button>
              </View>
            )}
          </Each>
          <Button disabled={disabled()} onPress={() => patch({ env: [...current().env, { id: ++fieldId, key: "", value: "" }] })}><Text>Add environment variable</Text></Button>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={disabled() || !current().name.trim() || (!current().command.trim() && current().server?.command !== "")} onPress={() => save(current())}><Text>Save MCP server</Text></Button>
            <If when={current().server}>
              <Button disabled={disabled()} onPress={() => confirmRemove.set(true)}><Text>Remove MCP server</Text></Button>
            </If>
            <Button disabled={busy()} onPress={close}><Text>Close editor</Text></Button>
          </View>
          <If when={confirmRemove() ? current().server : null}>{server => (
            <View class="gap-2">
              <Text>Remove {server().name}?</Text>
              <Button disabled={disabled()} onPress={() => mutate("mcp_config.delete", { id: server().id })}><Text>Confirm removal</Text></Button>
              <Button disabled={busy()} onPress={() => confirmRemove.set(false)}><Text>Cancel removal</Text></Button>
            </View>
          )}</If>
        </View>
      )}</If>
    </View>
  );
}
