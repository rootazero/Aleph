import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type EmbeddingProvider = {
  id: string;
  name: string;
  model: string;
  dimensions: number;
  enabled: boolean;
  verified: boolean;
  is_active: boolean;
  has_api_key: boolean;
};

export function GatewayEmbeddingProviders(props: { sdk: PanelSdk }) {
  const { sdk } = props;
  const rows = signal<EmbeddingProvider[] | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function refresh(providerId?: string) {
    if (busy() || !active()) return;
    busy.set(true);
    status.set(null);
    try {
      if (providerId) {
        const changed = await sdk.invoke("embedding_providers.setActive", { id: providerId }) as
          { success?: boolean } | null;
        if (changed?.success !== true) throw new Error("Embedding provider update unavailable");
      }
      const providers = await sdk.invoke("embedding_providers.list") as EmbeddingProvider[] | null;
      if (!active()) return;
      if (!Array.isArray(providers)) throw new Error("Embedding provider directory unavailable");
      rows.set(providers);
      if (providerId) {
        status.set(providers.some((row) => row.id === providerId && row.is_active)
          ? "Active embedding provider saved."
          : "The Gateway reports a different active embedding provider.");
      }
    } catch (error) {
      if (!active()) return;
      rows.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? "Embedding provider settings require administrator permission."
        : "Could not confirm the embedding provider settings. Reload the directory to check the current selection.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Embedding providers</Text>
      <Button disabled={busy()} onPress={() => void refresh()}>
        <Text>{rows() ? "Refresh embedding providers" : "Open embedding providers"}</Text>
      </Button>
      <If when={rows()?.length === 0}><Text>No configured embedding providers.</Text></If>
      <Each of={rows() ?? []} key={(row) => row.id}>
        {(provider) => (
          <View class="gap-1 rounded-(--radius) border border-border p-2">
            <Text>{provider().name}</Text>
            <Text>{provider().model || "No model configured"} · {provider().dimensions} dimensions</Text>
            <Text>{provider().enabled ? "Enabled" : "Disabled"} · {provider().verified ? "Verified" : "Connection test required"}</Text>
            <Text>{provider().has_api_key ? "API key configured" : "No API key configured"}</Text>
            <If when={provider().is_active} else={
              <Button disabled={busy() || !provider().verified}
                accessibilityLabel={`Set ${provider().name} as active embedding provider`}
                onPress={() => void refresh(provider().id)}>
                <Text>Set active</Text>
              </Button>
            }>
              <Text>Active in Gateway settings</Text>
            </If>
          </View>
        )}
      </Each>
      <If when={status()}><Text>{status()}</Text></If>
    </View>
  );
}
