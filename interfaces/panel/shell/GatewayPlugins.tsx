import { computed, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import type { PanelSdk } from "./sdk";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import type { CapabilitySetting } from "./capabilitySettings";
import { createGatewayPluginSettings, offerKey, type PluginOperation } from "./gatewayPluginSettings";

export function GatewayPlugins(props: { sdk: PanelSdk; capabilitySettings?: CapabilitySettingsModel | null }) {
  const settings = createGatewayPluginSettings(props.sdk, async () => {
    const capability = props.capabilitySettings;
    return !capability || await capability.refresh() || capability.unsupported();
  });
  const capabilityById = computed(() => new Map(props.capabilitySettings?.items().map((item) => [item.id, item])));
  const plugins = () => settings.plugins.data() ?? [];
  const market = () => {
    const rows = settings.markets.data() ?? [];
    return [...rows, ...settings.savedMarkets().filter((saved) => !rows.some((row) => row.name === saved.name))];
  };
  const query = signal("");
  const source = signal("");
  const installSource = signal("");
  const message = signal("");
  const failure = signal("");
  const confirmation = signal<{ label: string; run(): void } | null>(null);
  const pending = settings.writing;
  const blocked = () => pending() || settings.recovery().length > 0;

  async function write(operation: PluginOperation, label: string) {
    if (blocked() || !settings.active()) return;
    confirmation.set(null);
    failure.set("");
    message.set("");
    const result = await settings.write(operation);
    if (!settings.active() || result.kind === "ignored") return;
    if (result.kind === "unknown") {
      failure.set("The outcome is unknown. Refresh plugins before repeating the change.");
    } else if (result.kind === "rejected") {
      failure.set(result.error);
    } else {
      if (result.refreshIssue === "selector") {
        failure.set("Core did not confirm the installed plugin in the inventory.");
        return;
      }
      if (operation.kind === "install") installSource.set("");
      if (operation.kind === "addMarket") source.set("");
      message.set(result.receipt.runtimeError || (result.receipt.updated === false ? "Already on the latest version." : label));
      if (result.syncError) failure.set(result.syncError);
      else if (result.refreshIssue) failure.set("Core confirmed the change, but the latest state could not be read.");
    }
  }

  function confirm(operation: PluginOperation, label: string, receipt: string) {
    confirmation.set({ label, run: () => void write(operation, receipt) });
  }

  async function activate(item: CapabilitySetting, enabled: boolean) {
    const capability = props.capabilitySettings;
    if (!capability) return;
    await settings.withWrite(async () => {
      const result = await capability.set(item, enabled);
      if (result.kind !== "ignored") await settings.reconcileActivation(result.kind === "unknown");
      if (result.kind === "unknown" && settings.active()) {
        failure.set("The outcome is unknown. Refresh plugins before repeating the change.");
      }
    });
  }

  void settings.refresh(false);

  return (
    <View class="gap-3">
      <Text class="text-lg text-foreground">Plugins and marketplaces</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={pending()} onPress={() => void settings.refresh()}><Text>Refresh plugins</Text></Button>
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
      <If when={settings.plugins.error()}>{error => <Text class="text-destructive">{error()}</Text>}</If>
      <If when={props.capabilitySettings?.loading()}><Text class="text-muted-foreground">Loading capability settings…</Text></If>
      <If when={props.capabilitySettings?.loadError() && !props.capabilitySettings?.unsupported()}>
        <View class="gap-1">
          <Text class="text-destructive">{props.capabilitySettings?.loadError()}</Text>
          <Button disabled={pending()} onPress={() => void settings.refresh()}><Text>Retry capability settings</Text></Button>
        </View>
      </If>
      <Input accessibilityLabel="Plugin install source" placeholder="Git URL or marketplace name" value={installSource()}
        autoCorrect={false} onChange={({ value }) => installSource.set(value)} />
      <Button disabled={blocked() || !installSource().trim()} onPress={() => {
        const target = installSource().trim();
        confirm({ kind: "install", source: target }, `Install ${target}?`, "Plugin installed.");
      }}><Text>Install from source</Text></Button>
      <Each of={plugins()} key={plugin => plugin.selector ?? `${plugin.origin}/${plugin.name}`}>
        {plugin => {
          const target = () => ({ name: plugin().name, selector: plugin().selector });
          return (
            <View class="gap-1 rounded-(--radius) border border-border p-2">
              <Text class="text-foreground">{plugin().name} {plugin().version}</Text>
              <Text class="text-muted-foreground">{plugin().status_detail ?? plugin().status}</Text>
              <If when={props.capabilitySettings && plugin().selector}>
                {() => {
                  const item = () => props.capabilitySettings?.unsupported() ? undefined : capabilityById().get(`plugin:${plugin().selector}`);
                  return <If when={item()}>
                    {current => <View class="gap-1">
                      <Checkbox accessibilityLabel={current().label} checked={current().configured_enabled}
                        disabled={blocked() || !current().editable || !!props.capabilitySettings?.loadError()}
                        onChange={({ checked }) => void activate(current(), checked)}><Text>{current().label}</Text></Checkbox>
                      <If when={current().blocked_reason}>{reason => <Text class="text-muted-foreground">{reason()}</Text>}</If>
                      <If when={props.capabilitySettings?.notice()?.id === current().id}>
                        <Text class="text-muted-foreground">{props.capabilitySettings?.notice()?.text}</Text>
                      </If>
                    </View>}
                  </If>;
                }}
              </If>
              <If when={plugin().selector && plugin().origin !== "claude_cache"}>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={blocked()} accessibilityLabel={`Update plugin ${plugin().name}`} onPress={() => confirm({ kind: "update", target: target() }, `Update ${plugin().name}?`, "Plugin updated.")}><Text>Update</Text></Button>
                  <If when={props.capabilitySettings?.unsupported()}>
                    <Button disabled={blocked()} onPress={() => void write({ kind: "legacyActivation", target: target(), enabled: !plugin().enabled }, "Plugin state saved.")}><Text>{plugin().enabled ? "Disable" : "Enable"}</Text></Button>
                  </If>
                  <Button disabled={blocked()} onPress={() => confirm({ kind: "uninstall", target: target() }, `Remove ${plugin().name}?`, "Plugin removed.")}><Text>Remove</Text></Button>
                </View>
              </If>
            </View>
          );
        }}
      </Each>
      <Text class="text-foreground">Marketplaces</Text>
      <If when={settings.markets.error()}>{error => <Text class="text-destructive">{error()}</Text>}</If>
      <Each of={market()} key={row => row.name}>{row => (
        <View class="gap-1 rounded-(--radius) border border-border p-2">
          <Text class="text-foreground">{row().name}</Text>
          <Text class="text-muted-foreground">{row().source}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={blocked()} accessibilityLabel={`Sync marketplace ${row().name}`} onPress={() => void write({ kind: "syncMarket", name: row().name }, "Marketplace synced.")}><Text>Sync</Text></Button>
            <If when={row().removable === true}>
              <Button disabled={blocked()} onPress={() => confirm({ kind: "removeMarket", name: row().name }, `Remove marketplace ${row().name}?`, "Marketplace removed.")}><Text>Remove marketplace</Text></Button>
            </If>
          </View>
        </View>
      )}</Each>
      <Input accessibilityLabel="Marketplace source" placeholder="Repository or local directory" value={source()} onChange={({ value }) => source.set(value)} />
      <Button disabled={blocked() || !source().trim()} onPress={() => void write({ kind: "addMarket", source: source().trim() }, "Marketplace added.")}><Text>Add marketplace</Text></Button>
      <Input accessibilityLabel="Search marketplace plugins" placeholder="Plugin name or description" value={query()} onChange={({ value }) => query.set(value)} />
      <Button onPress={() => void settings.search(query())}><Text>Search marketplaces</Text></Button>
      <If when={settings.catalog.error()}>{error => <Text class="text-destructive">{error()}</Text>}</If>
      <If when={settings.catalog.data()}>{result => (
        <View class="gap-2">
          <Each of={result().problems} key={problem => problem.marketplace}>{problem => <Text class="text-destructive">{problem().marketplace} · {problem().reason}</Text>}</Each>
          <Each of={result().plugins} key={offerKey}>
            {offer => (
              <View class="gap-1 rounded-(--radius) border border-border p-2">
                <Text class="text-foreground">{offer().name} {offer().version}</Text>
                <Text class="text-muted-foreground">{offer().marketplace} · {offer().description}</Text>
                <If when={offer().installable} else={<Text class="text-muted-foreground">{offer().unavailable_reason}</Text>}>
                  <Button disabled={blocked()} accessibilityLabel={`Install plugin ${offer().name} from ${offer().marketplace}`}
                    onPress={() => confirm({ kind: "installOffer", name: offer().name, marketplace: offer().marketplace }, `Install ${offer().name} from ${offer().marketplace}?`, "Plugin installed.")}>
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
