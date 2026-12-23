import { type MessageRef, type Translator, resolveMessage } from "../i18n";
import { computed, signal, Text, View, type ViewRef } from "nsh";
import type { PanelSdk } from "./sdk";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import type { CapabilitySetting } from "./capabilitySettings";
import { createGatewayPluginSettings, offerKey, type PluginOperation } from "./gatewayPluginSettings";
import {
  PanelAction, PanelDialog, PanelEmpty, PanelSheet, PanelHeading, PanelInput, PanelRow, PanelSection, PanelStatus, PanelSwitch,
  type PanelActionTone,
} from "../ui";

type Copy = MessageRef;
type Confirmation = { title: Copy; operation: PluginOperation; receipt: Copy };
const MUTED = "text-sm text-muted-foreground";
// The install dialog is a form (sources, search, results), not a confirm, so
// it frames a floating surface itself instead of using `PanelDialog`.
const DESTRUCTIVE: ReadonlySet<PluginOperation["kind"]> = new Set(["uninstall", "removeMarket"]);
const INSTALLED: Copy = ({ key: "extensions.panel.plugin_installed", args: undefined } as const);
const UNKNOWN: Copy = ({ key: "extensions.panel.the_outcome_is_unknown_refresh_plugins_before_repeating_the", args: undefined } as const);
const RUNTIME_STATUS: Record<string, Copy> = {
  cold: ({ key: "extensions.panel.inactive", args: undefined } as const), starting: ({ key: "extensions.panel.starting", args: undefined } as const),
  blocked: ({ key: "extensions.panel.blocked", args: undefined } as const), pending: ({ key: "extensions.panel.waiting_for_dependencies", args: undefined } as const), error: ({ key: "extensions.panel.error", args: undefined } as const),
};
const MARKET_TYPE: Record<string, Copy> = { local: ({ key: "extensions.panel.local", args: undefined } as const), bundled: ({ key: "extensions.panel.built_in", args: undefined } as const) };

export function GatewayPlugins(props: { sdk: PanelSdk; capabilitySettings: CapabilitySettingsModel; t: Translator }) {
  const settings = createGatewayPluginSettings(props.sdk, async () =>
    await props.capabilitySettings.refresh() || props.capabilitySettings.unsupported());
  const capabilityById = computed(() => new Map(props.capabilitySettings.items().map((item) => [item.id, item])));
  const plugins = () => settings.plugins.data() ?? [];
  const installedSelectors = computed(() => new Set(plugins().map((plugin) => plugin.selector)));
  const markets = computed(() => {
    const rows = settings.markets.data() ?? [];
    const names = new Set(rows.map((row) => row.name));
    return [...rows, ...settings.savedMarkets().filter((saved) => !names.has(saved.name))];
  });
  const query = signal("");
  const source = signal("");
  const installSource = signal("");
  const installOpen = signal(false);
  let installTrigger: ViewRef | undefined;
  const message = signal<Copy | null>(null);
  const failure = signal<Copy | string | null>(null);
  const confirmation = signal<Confirmation | null>(null);
  const pending = settings.writing;
  const blocked = () => pending() || settings.recovery().length > 0;
  const installTitle = () => props.t("extensions.panel.heading_install_plugin");
  const cancelLabel = () => props.t("common.cancel");
  const marketType = (type: string) => MARKET_TYPE[type] ? props.t(MARKET_TYPE[type]) : type;

  function openInstall() {
    message.set(null);
    failure.set(null);
    installOpen.set(true);
    if (!settings.catalog.data() || settings.catalog.error()) void settings.search(query());
  }

  function closeInstall() {
    if (!installOpen()) return;
    confirmation.set(null);
    installSource.set("");
    installOpen.set(false);
    requestAnimationFrame(() => {
      if (!installOpen() && settings.active()) installTrigger?.focus();
    });
  }

  function handleInstallKey({ key }: { key: string }) {
    if (key === "Escape" && !pending()) closeInstall();
  }

  async function write(operation: PluginOperation, label: Copy) {
    if (blocked() || !settings.active()) return;
    confirmation.set(null);
    failure.set(null);
    message.set(null);
    const result = await settings.write(operation);
    if (!settings.active() || result.kind === "ignored") return;
    if (result.kind === "unknown") {
      failure.set(UNKNOWN);
    } else if (result.kind === "rejected") {
      failure.set(result.error);
    } else {
      if (result.refreshIssue === "selector") {
        failure.set(({ key: "extensions.panel.core_confirmed_the_install_request_the_installed_instance_is", args: undefined } as const));
        return;
      }
      if (operation.kind === "install" || operation.kind === "installOffer") closeInstall();
      if (operation.kind === "addMarket") source.set("");
      message.set(result.receipt.updated === false ? ({ key: "extensions.panel.already_on_the_latest_version", args: undefined } as const) : label);
      if (result.receipt.runtimeError) {
        const reason = result.receipt.runtimeError;
        failure.set(({ key: "extensions.panel.runtime_reason", args: { reason: String(reason) } } as const));
      }
      if (result.syncError) {
        failure.set(({ key: "extensions.panel.marketplace_added_initial_sync_failed_sync_error", args: { sync_error: String(result.syncError) } } as const));
      } else if (result.refreshIssue) {
        failure.set(({ key: "extensions.panel.core_confirmed_the_change_but_the_latest_state_could", args: undefined } as const));
      }
    }
  }

  function requestConfirmation(operation: PluginOperation, title: Copy, receipt: Copy) {
    if (!blocked()) confirmation.set({ title, operation, receipt });
  }

  function confirmSource(source: string) {
    const target = source.trim();
    if (target) requestConfirmation({ kind: "install", source: target }, ({ key: "extensions.panel.confirm_install_target", args: { target: String(target) } } as const), INSTALLED);
  }

  async function activate(item: CapabilitySetting, enabled: boolean) {
    const capability = props.capabilitySettings;
    await settings.withWrite(async () => {
      failure.set(null);
      message.set(null);
      const result = await capability.set(item, enabled);
      if (result.kind !== "ignored") await settings.reconcileActivation(result.kind === "unknown");
      if (result.kind === "unknown" && settings.active()) failure.set(UNKNOWN);
    });
  }

  const feedback = () => <>
    <If when={failure()}>{value => <PanelStatus error message={resolveMessage(props.t, value())} />}</If>
    <If when={message()}>{value => <PanelStatus message={props.t(value())} />}</If>
  </>;
  const confirmLabel = () => props.t("extensions.panel.confirm_plugin_change");
  const confirmTone = (current: Confirmation): PanelActionTone => DESTRUCTIVE.has(current.operation.kind) ? "danger" : "primary";
  const confirmButtons = (current: () => Confirmation) => <PanelRow>
    <PanelAction tone="quiet" label={cancelLabel()} onPress={() => confirmation.set(null)} />
    <PanelAction tone={confirmTone(current())} label={confirmLabel()} disabled={blocked()}
      onPress={() => void write(current().operation, current().receipt)} />
  </PanelRow>;

  void settings.refresh(false);

  return <View class="min-w-0 gap-5">
    <View class="gap-2">
      <Text class={MUTED}>{props.t("extensions.panel.manage_installed_plugins_and_discover_more_in_marketplaces")}</Text>
      <PanelRow>
        <PanelAction label={props.t("extensions.panel.refresh_plugins")} disabled={pending()} onPress={() => void settings.refresh()} />
        <PanelAction ref={ref => { installTrigger = ref; }} label={installTitle()} disabled={pending()} onPress={openInstall} />
      </PanelRow>
      <If when={!installOpen()}>{feedback()}</If>
    </View>

    <View class="gap-2">
      <PanelHeading level={2}>{settings.plugins.data()
        ? props.t("extensions.panel.installed_plugins_length", { length: String(plugins().length) })
        : props.t("extensions.panel.installed_plugins")}</PanelHeading>
      <If when={settings.plugins.reading()}><PanelStatus message={props.t("extensions.panel.loading_installed_plugins")} /></If>
      <If when={settings.plugins.error()}>{error => <PanelStatus error message={error()} />}</If>
      <If when={settings.plugins.data()?.length === 0 && !settings.plugins.error() && !settings.plugins.reading()}>
        <PanelEmpty text={props.t("extensions.panel.no_plugins_installed")} />
      </If>
      <If when={props.capabilitySettings.loading()}><PanelStatus message={props.t("extensions.panel.loading_capability_settings")} /></If>
      <If when={props.capabilitySettings.loadError() && !props.capabilitySettings.unsupported()}>
        <PanelStatus error message={props.capabilitySettings.loadError() ?? ""} />
        <PanelAction class="self-start" label={props.t("extensions.panel.retry_capability_settings")} disabled={pending()} onPress={() => void settings.refresh()} />
      </If>
      <Each of={plugins()} key={plugin => plugin.selector ?? `${plugin.origin}/${plugin.name}`}>
        {plugin => {
          const target = () => ({ name: plugin().name, selector: plugin().selector });
          const item = () => props.capabilitySettings.unsupported() ? undefined : capabilityById().get(`plugin:${plugin().selector}`);
          const scope = () => plugin().scope_kind === "project" ? props.t("extensions.panel.project") : plugin().scope_kind === "global" ? props.t("extensions.panel.global") : plugin().scope_kind;
          const runtime = () => RUNTIME_STATUS[plugin().status];
          const metadata = () => [
            scope(), plugin().origin === "claude_cache" ? "Claude Code" : undefined,
            plugin().usage?.calls != null ? props.t("extensions.panel.calls_calls", { calls: String(plugin().usage?.calls) }) : undefined,
            plugin().usage?.last_used_at ? props.t("extensions.panel.last_used_last_used_at", { last_used_at: String(plugin().usage?.last_used_at) }) : undefined,
          ].filter(Boolean).join(" · ");
          return <PanelSection title={[plugin().name, plugin().version].filter(Boolean).join(" ")}>
            <If when={plugin().description}>{description => <Text class={MUTED}>{description()}</Text>}</If>
            <If when={metadata()}>{detail => <Text class={MUTED}>{detail()}</Text>}</If>
            <If when={plugin().status_detail || (runtime() && props.t(runtime()))}>
              {detail => <Text class={MUTED}>{props.t("extensions.panel.runtime")} · {detail()}</Text>}
            </If>
            <Each of={plugin().import_diagnostics ?? []}>{diagnostic => <Text class={MUTED}>{diagnostic().message}</Text>}</Each>
            <If when={item()}>{current => <View class="gap-1">
              <PanelSwitch class="self-start" caption={props.t("extensions.panel.enabled")}
                label={scope() ? props.t("extensions.panel.enable_plugin_name_scope", { name: String(plugin().name), scope: String(scope()) }) : props.t("extensions.panel.enable_plugin_name", { name: String(plugin().name) })} checked={current().configured_enabled}
                disabled={blocked() || !current().editable || !!props.capabilitySettings.loadError()}
                change={(checked) => activate(current(), checked)} />
              <If when={current().label !== plugin().name && current().label !== plugin().description}>
                <Text class={MUTED}>{current().label}</Text>
              </If>
              <If when={current().description && current().description !== plugin().description && current().description !== current().label}>
                <Text class={MUTED}>{current().description}</Text>
              </If>
              <If when={current().blocked_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
              <If when={props.capabilitySettings.notice()?.id === current().id}>
                <Text accessibilityLiveRegion="polite" class={MUTED}>{props.capabilitySettings.notice()?.text(props.t)}</Text>
              </If>
            </View>}</If>
            <If when={plugin().origin !== "claude_cache"}>
              <PanelRow>
                <PanelAction label={props.t("extensions.panel.update")} disabled={blocked()} accessibilityLabel={props.t("extensions.panel.update_plugin_name", { name: String(plugin().name) })}
                  onPress={() => requestConfirmation({ kind: "update", target: { ...target(), marketplace: settings.marketplaceFor(plugin().selector) } },
                    ({ key: "extensions.panel.confirm_update_name", args: { name: String(plugin().name) } } as const), ({ key: "extensions.panel.plugin_updated", args: undefined } as const))} />
                <If when={props.capabilitySettings.unsupported()}>
                  <PanelAction label={plugin().enabled ? props.t("extensions.panel.disable") : props.t("extensions.panel.enable")} disabled={blocked()}
                    onPress={() => void write({ kind: "legacyActivation", target: target(), enabled: !plugin().enabled }, ({ key: "extensions.panel.plugin_state_saved", args: undefined } as const))} />
                </If>
                <PanelAction tone="danger" label={props.t("extensions.panel.remove")} disabled={blocked()} accessibilityLabel={props.t("extensions.panel.remove_plugin_name", { name: String(plugin().name) })}
                  onPress={() => requestConfirmation({ kind: "uninstall", target: target() }, ({ key: "extensions.panel.confirm_remove_name", args: { name: String(plugin().name) } } as const), ({ key: "extensions.panel.plugin_removed", args: undefined } as const))} />
              </PanelRow>
            </If>
          </PanelSection>;
        }}
      </Each>
    </View>

    <View class="gap-2">
      <PanelHeading level={2}>{props.t("extensions.panel.marketplaces")}</PanelHeading>
      <If when={settings.markets.reading()}><PanelStatus message={props.t("extensions.panel.loading_marketplaces")} /></If>
      <If when={settings.markets.error()}>{error => <PanelStatus error message={error()} />}</If>
      <If when={settings.markets.data()?.length === 0 && !settings.markets.error() && !settings.markets.reading()}>
        <PanelEmpty text={props.t("extensions.panel.no_marketplaces_registered")} />
      </If>
      <Each of={markets()} key={row => row.name}>{row => <PanelSection title={row().name}>
        <Text class={MUTED}>{[marketType(row().type ?? ""), row().source].filter(Boolean).join(" · ")}</Text>
        <If when={row().unremovable_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
        <PanelRow>
          <PanelAction label={props.t("extensions.panel.sync")} disabled={blocked()} accessibilityLabel={props.t("extensions.panel.sync_marketplace_name", { name: String(row().name) })}
            onPress={() => void write({ kind: "syncMarket", name: row().name }, ({ key: "extensions.panel.marketplace_synced", args: undefined } as const))} />
          <If when={row().removable === true}>
            <PanelAction tone="danger" label={props.t("extensions.panel.remove_marketplace")} disabled={blocked()} accessibilityLabel={props.t("extensions.panel.remove_marketplace_name", { name: String(row().name) })}
              onPress={() => requestConfirmation({ kind: "removeMarket", name: row().name }, ({ key: "extensions.panel.confirm_remove_marketplace_name", args: { name: String(row().name) } } as const), ({ key: "extensions.panel.marketplace_removed", args: undefined } as const))} />
          </If>
        </PanelRow>
      </PanelSection>}</Each>
      <PanelInput accessibilityLabel={props.t("extensions.panel.marketplace_source")} placeholder={props.t("extensions.panel.repository_or_local_directory")}
        autoCorrect={false} value={source()} onChange={({ value }) => source.set(value)} />
      <PanelAction class="self-start" label={props.t("extensions.panel.add_marketplace")} disabled={blocked() || !source().trim()}
        onPress={() => void write({ kind: "addMarket", source: source().trim() }, ({ key: "extensions.panel.marketplace_added", args: undefined } as const))} />
    </View>

    <If when={installOpen()}>
      <PanelSheet testID="plugin-install-dialog" title={installTitle()} busy={pending()} close={closeInstall} footer={
        <If when={confirmation()} else={<PanelRow><PanelAction tone="quiet" label={cancelLabel()} disabled={pending()} onPress={closeInstall} /></PanelRow>}>
          {current => <View class="gap-2 border-t border-border pt-3">
            <PanelHeading level={2}>{props.t(current().title)}</PanelHeading>
            {confirmButtons(current)}
          </View>}
        </If>
      }>
        {feedback()}
        <If when={settings.recovery().length > 0}>
          <PanelAction class="self-start" label={props.t("extensions.panel.refresh_plugins")} disabled={pending()} onPress={() => void settings.refresh()} />
        </If>
        <PanelInput accessibilityLabel={props.t("extensions.panel.plugin_install_source")} value={installSource()}
          placeholder={props.t("extensions.panel.git_url_or_marketplace_name")} autoFocus autoCorrect={false}
          onKeyPress={handleInstallKey} onChange={({ value }) => installSource.set(value)}
          onSubmit={({ text }) => confirmSource(text)} />
        <PanelAction class="self-start" label={props.t("extensions.panel.install_from_source")} disabled={blocked() || !installSource().trim()} onPress={() => confirmSource(installSource())} />
        <PanelHeading level={2}>{props.t("extensions.panel.browse_marketplaces")}</PanelHeading>
        <PanelInput accessibilityLabel={props.t("extensions.panel.search_marketplace_plugins")} value={query()}
          placeholder={props.t("extensions.panel.plugin_name_or_description")} onKeyPress={handleInstallKey} onChange={({ value }) => query.set(value)}
          onSubmit={() => void settings.search(query())} />
        <PanelRow>
          <PanelAction label={props.t("extensions.panel.search_marketplaces")} onPress={() => void settings.search(query())} />
          <PanelAction label={props.t("extensions.panel.sync_all_marketplaces")} disabled={blocked()} onPress={() => void write({ kind: "syncMarket" }, ({ key: "extensions.panel.marketplaces_synced", args: undefined } as const))} />
        </PanelRow>
        <If when={settings.catalog.reading()}><PanelStatus message={props.t("extensions.panel.loading_marketplace_catalog")} /></If>
        <If when={settings.catalog.error()}>{error => <PanelStatus error message={error()} />}</If>
        <If when={settings.catalog.data()}>{result => <View class="gap-2">
          <Each of={result().problems} key={problem => problem.marketplace}>{problem => <Text class="text-sm text-destructive">{problem().marketplace} · {problem().reason}</Text>}</Each>
          <Each of={result().plugins} key={offerKey}>{offer => {
            const installed = () => installedSelectors().has(settings.installedOffers()[offerKey(offer())]?.selector ?? "");
            return <PanelSection title={[offer().name, offer().version].filter(Boolean).join(" ")}>
              <Text class={MUTED}>{[offer().marketplace, offer().description].filter(Boolean).join(" · ")}</Text>
              <If when={installed()} else={<If when={offer().installable} else={<Text class={MUTED}>{offer().unavailable_reason}</Text>}>
                <PanelAction class="self-start" label={props.t("extensions.panel.install_plugin")} disabled={blocked()}
                  accessibilityLabel={props.t("extensions.panel.install_plugin_name_from_marketplace", { name: String(offer().name), marketplace: String(offer().marketplace) })}
                  onPress={() => requestConfirmation({ kind: "installOffer", name: offer().name, marketplace: offer().marketplace },
                    ({ key: "extensions.panel.confirm_install_name_from_marketplace", args: { name: String(offer().name), marketplace: String(offer().marketplace) } } as const), INSTALLED)} />
              </If>}><Text class={MUTED}>{props.t("extensions.panel.installed")}</Text></If>
            </PanelSection>;
          }}</Each>
          <If when={result().plugins.length === 0 && result().problems.length === 0 && !settings.catalog.error() && !settings.catalog.reading()}>
            <PanelEmpty text={props.t("extensions.panel.no_matching_plugins")} />
          </If>
        </View>}</If>
      </PanelSheet>
    </If>
    <If when={!installOpen() ? confirmation() : null}>{current => <PanelDialog title={props.t(current().title)}
      confirm={{ label: confirmLabel(), tone: confirmTone(current()), disabled: blocked(), run: () => write(current().operation, current().receipt) }}
      cancel={{ label: cancelLabel(), run: () => confirmation.set(null) }} />}</If>
  </View>;
}
