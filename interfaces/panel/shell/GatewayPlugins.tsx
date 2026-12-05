import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";

type Plugin = {
  name: string;
  selector?: string;
  version: string;
  enabled: boolean;
  origin: string;
  status: string;
  status_detail?: string;
};
type Marketplace = { name: string; source: string; removable: boolean };
type Offer = {
  marketplace: string;
  name: string;
  version: string;
  description: string;
  installable: boolean;
  unavailable_reason?: string;
};
type Browse = { plugins: Offer[]; problems: { marketplace: string; reason: string }[] };
type Update = { ok?: boolean; updated?: boolean; to?: string; runtimeError?: string | null; selector?: string; plugin?: Plugin };

export function GatewayPlugins({ sdk, capabilitySettings }: { sdk: PanelSdk; capabilitySettings?: CapabilitySettingsModel | null }) {
  const market = signal<Marketplace[]>([]);
  const plugins = signal<Plugin[]>([]);
  const browse = signal<Browse | null>(null);
  const query = signal("");
  const source = signal("");
  const installSource = signal("");
  const pending = signal(false);
  const refreshRequired = signal(false);
  const message = signal("");
  const failure = signal("");
  const confirmation = signal<{ label: string; run(): void } | null>(null);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const blocked = () => pending() || refreshRequired();

  async function readInventory() {
    const [marketResult, pluginResult] = await Promise.all([
      sdk.invoke("plugin.marketplace.list", {}) as Promise<{ marketplaces: Marketplace[] }>,
      sdk.invoke("plugins.list", {}) as Promise<{ plugins: Plugin[] }>,
    ]);
    if (active()) {
      market.set(marketResult.marketplaces);
      plugins.set(pluginResult.plugins);
      refreshRequired.set(false);
    }
  }

  async function readOffers() {
    const result = await sdk.invoke("plugin.marketplace.browse", { query: query().trim() }) as Browse;
    if (active()) browse.set(result);
  }

  async function perform(action: () => Promise<void>) {
    if (pending() || !active()) return;
    pending.set(true);
    failure.set("");
    message.set("");
    try { await action(); }
    catch (error) { if (active()) failure.set((error as Error).message); }
    finally { if (active()) pending.set(false); }
  }

  function write(method: string, params: Record<string, unknown>, label: string) {
    if (blocked() || !active()) return;
    confirmation.set(null);
    void perform(async () => {
      let result: Update;
      try { result = await sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() }) as Update; }
      catch (error) {
        if (active() && error instanceof RpcError && error.code === HOST_UNAVAILABLE) {
          refreshRequired.set(true);
          throw Error("The outcome is unknown. Refresh plugins before repeating the change.");
        }
        throw error;
      }
      if (!active()) return;
      const installing = method === "plugin.install";
      const installedSelector = result.plugin?.selector ?? result.selector;
      if (result.ok !== true && !(installing && installedSelector)) throw Error("Core did not confirm the change.");
      refreshRequired.set(true);
      await readInventory();
      if (!active()) return;
      if (installing) {
        if (!installedSelector || !plugins().some((plugin) => plugin.selector === installedSelector)) {
          throw Error("Core did not confirm the installed plugin in the inventory.");
        }
        installSource.set("");
      }
      message.set(result.runtimeError || (result.updated === false ? "Already on the latest version." : label));
      if (browse() && active()) await readOffers();
    });
  }

  function confirm(method: string, params: Record<string, unknown>, label: string, receipt: string) {
    confirmation.set({ label, run: () => write(method, params, receipt) });
  }

  void perform(readInventory);

  return (
    <View class="gap-3">
      <Text class="text-lg text-foreground">Plugins and marketplaces</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={pending()} onPress={() => void perform(readInventory)}><Text>Refresh plugins</Text></Button>
      </View>
      <If when={failure()}>{value => <Text accessibilityLiveRegion="polite" class="text-destructive">{value()}</Text>}</If>
      <If when={message()}>{value => <Text accessibilityLiveRegion="polite" class="text-foreground">{value()}</Text>}</If>
      <If when={confirmation()}>{value => (
        <View class="gap-2 rounded-(--radius) border border-border p-2">
          <Text class="text-foreground">{value().label}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={blocked()} onPress={() => value().run()}><Text>Confirm plugin change</Text></Button>
            <Button onPress={() => confirmation.set(null)}><Text>Cancel</Text></Button>
          </View>
        </View>
      )}</If>
      <Text class="text-foreground">Installed plugins</Text>
      <Input accessibilityLabel="Plugin install source" placeholder="Git URL or marketplace name" value={installSource()}
        autoCorrect={false} onChange={({ value }) => installSource.set(value)} />
      <Button disabled={blocked() || !installSource().trim()} onPress={() => {
        const target = installSource().trim();
        confirm("plugin.install", { source: target }, `Install ${target}?`, "Plugin installed.");
      }}><Text>Install from source</Text></Button>
      <Each of={plugins()} key={plugin => plugin.selector ?? `${plugin.origin}/${plugin.name}`}>
        {plugin => {
          const target = () => ({ name: plugin().name, selector: plugin().selector });
          return (
            <View class="gap-1 rounded-(--radius) border border-border p-2">
              <Text class="text-foreground">{plugin().name} {plugin().version}</Text>
              <Text class="text-muted-foreground">{plugin().status_detail ?? plugin().status}</Text>
              <If when={capabilitySettings && plugin().selector}>
                {() => capabilitySettings && <CapabilityActivation model={capabilitySettings} kinds={["plugin"]} filter={(item) => item.id === `plugin:${plugin().selector}`} />}
              </If>
              <If when={plugin().selector && plugin().origin !== "claude_cache"}>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={blocked()} accessibilityLabel={`Update plugin ${plugin().name}`} onPress={() => confirm("plugin.update", target(), `Update ${plugin().name}?`, "Plugin updated.")}><Text>Update</Text></Button>
                  <If when={!capabilitySettings || capabilitySettings.unsupported()}>
                    <Button disabled={blocked()} onPress={() => write(plugin().enabled ? "plugins.disable" : "plugins.enable", target(), "Plugin state saved.")}><Text>{plugin().enabled ? "Disable" : "Enable"}</Text></Button>
                  </If>
                  <Button disabled={blocked()} onPress={() => confirm("plugins.uninstall", target(), `Remove ${plugin().name}?`, "Plugin removed.")}><Text>Remove</Text></Button>
                </View>
              </If>
            </View>
          );
        }}
      </Each>
      <Text class="text-foreground">Marketplaces</Text>
      <Each of={market()} key={row => row.name}>{row => (
        <View class="gap-1 rounded-(--radius) border border-border p-2">
          <Text class="text-foreground">{row().name}</Text>
          <Text class="text-muted-foreground">{row().source}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={blocked()} accessibilityLabel={`Sync marketplace ${row().name}`} onPress={() => write("plugin.marketplace.update", { name: row().name }, "Marketplace synced.")}><Text>Sync</Text></Button>
            <If when={row().removable}>
              <Button disabled={blocked()} onPress={() => confirm("plugin.marketplace.remove", { name: row().name }, `Remove marketplace ${row().name}?`, "Marketplace removed.")}><Text>Remove marketplace</Text></Button>
            </If>
          </View>
        </View>
      )}</Each>
      <Input accessibilityLabel="Marketplace source" placeholder="Repository or local directory" value={source()} onChange={({ value }) => source.set(value)} />
      <Button disabled={blocked() || !source().trim()} onPress={() => write("plugin.marketplace.add", { source: source().trim() }, "Marketplace added.")}><Text>Add marketplace</Text></Button>
      <Input accessibilityLabel="Search marketplace plugins" placeholder="Plugin name or description" value={query()} onChange={({ value }) => query.set(value)} />
      <Button disabled={pending()} onPress={() => void perform(readOffers)}><Text>Search marketplaces</Text></Button>
      <If when={browse()}>{result => (
        <View class="gap-2">
          <Each of={result().problems} key={problem => problem.marketplace}>{problem => <Text class="text-destructive">{problem().marketplace} · {problem().reason}</Text>}</Each>
          <Each of={result().plugins} key={offer => `${offer.marketplace}/${offer.name}`}>
            {offer => (
              <View class="gap-1 rounded-(--radius) border border-border p-2">
                <Text class="text-foreground">{offer().name} {offer().version}</Text>
                <Text class="text-muted-foreground">{offer().marketplace} · {offer().description}</Text>
                <If when={offer().installable} else={<Text class="text-muted-foreground">{offer().unavailable_reason}</Text>}>
                  <Button disabled={blocked()} accessibilityLabel={`Install plugin ${offer().name} from ${offer().marketplace}`}
                    onPress={() => confirm("plugin.marketplace.install", { name: offer().name, marketplace: offer().marketplace }, `Install ${offer().name} from ${offer().marketplace}?`, "Plugin installed.")}>
                    <Text>Install plugin</Text>
                  </Button>
                </If>
              </View>
            )}
          </Each>
          <If when={result().plugins.length === 0 && result().problems.length === 0}><Text>No matching plugins.</Text></If>
        </View>
      )}</If>
    </View>
  );
}
