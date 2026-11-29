import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type Provider = {
  name: string;
  models: string[];
  provider_type?: string;
  enabled: boolean;
  is_default: boolean;
  verified: boolean;
  has_api_key: boolean;
};

export function GatewayProviders(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const providers = signal<Provider[] | null>(null);
  const selected = signal<Provider | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readList() {
    const list = await sdk.invoke("providers.list") as { providers?: Provider[] } | null;
    if (!Array.isArray(list?.providers)) throw new Error("Provider directory unavailable");
    return list.providers;
  }

  async function readProvider(name: string) {
    const result = await sdk.invoke("providers.get", { name }) as { provider?: Provider } | null;
    const row = result?.provider;
    if (row?.name !== name || !Array.isArray(row.models)) throw new Error("Provider detail unavailable");
    return row;
  }

  async function request(action: () => Promise<void>) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      await action();
    } catch (error) {
      if (!active()) return;
      providers.set(null);
      selected.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? "Provider settings require administrator permission."
        : "The Gateway could not confirm the provider information. Reload the directory to check its current state.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  function list() {
    return request(async () => {
      const rows = await readList();
      if (!active()) return;
      selected.set(null);
      providers.set(rows);
    });
  }

  function open(name: string) {
    return request(async () => {
      const row = await readProvider(name);
      if (active()) selected.set(row);
    });
  }

  function setDefault(name: string) {
    return request(async () => {
      const changed = await sdk.invoke("providers.setDefault", { name }) as { ok?: unknown } | null;
      if (changed?.ok !== true) throw new Error("Default update unavailable");
      const [rows, row] = await Promise.all([readList(), readProvider(name)]);
      if (!active()) return;
      providers.set(rows);
      selected.set(row);
      status.set(row.is_default && rows.some((item) => item.name === name && item.is_default)
        ? "Default provider saved." : "The Gateway reports a different default provider.");
    });
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Model providers</Text>
      <If when={selected()} else={
        <View class="gap-2">
          <Button onPress={() => void list()} disabled={busy()}>
            <Text>{providers() ? "Refresh model providers" : "Open model providers"}</Text>
          </Button>
          <If when={providers()?.length === 0}><Text>No configured providers.</Text></If>
          <Each of={providers() ?? []} key={(row) => row.name}>
            {(row) => (
              <Button onPress={() => void open(row().name)} disabled={busy()}>
                <Text>{row().name}{row().is_default ? " · Default" : ""}</Text>
              </Button>
            )}
          </Each>
        </View>
      }>
        {(row) => (
          <View class="gap-2">
            <Button disabled={busy()} onPress={() => { selected.set(null); status.set(null); }}>
              <Text>Back to model providers</Text>
            </Button>
            <Text class="text-lg text-foreground">{row().name}</Text>
            <Text>{row().provider_type ?? "Provider"} · {row().enabled ? "Enabled" : "Disabled"}</Text>
            <Text>{row().has_api_key ? "API key configured" : "No API key configured"}</Text>
            <Text>{row().verified ? "Verified" : "Connection test required"}</Text>
            <Text>{row().models.length > 0 ? row().models.join(", ") : "No models configured"}</Text>
            <If when={row().is_default} else={
              <Button disabled={busy() || !row().verified} onPress={() => void setDefault(row().name)}>
                <Text>Set default provider</Text>
              </Button>
            }>
              <Text>Default provider</Text>
            </If>
          </View>
        )}
      </If>
      <If when={status()}><Text>{status()}</Text></If>
    </View>
  );
}
