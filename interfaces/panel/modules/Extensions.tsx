import type { Density } from "../shell/prefs";
import { type MessageRef, type Translator, MessageError, messageSignal } from "../i18n";
import { cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelDialog, PanelEmpty, PanelInput, PanelSection, PanelStatus } from "../ui";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { RpcError, HOST_UNAVAILABLE, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type SchemaField = { title?: string; description?: string; default?: string };
const CATALOG_CATEGORIES = [
  ["featured", (t: Translator) => t("extensions.panel.category_featured")], ["all", (t: Translator) => t("extensions.panel.all")],
  ["search", (t: Translator) => t("extensions.panel.category_search")], ["developer", (t: Translator) => t("extensions.panel.category_developer")], ["data", (t: Translator) => t("extensions.panel.category_data")],
  ["productivity", (t: Translator) => t("extensions.panel.category_productivity")], ["writing", (t: Translator) => t("extensions.panel.category_writing")],
  ["communication", (t: Translator) => t("extensions.panel.category_communication")], ["knowledge", (t: Translator) => t("extensions.panel.category_knowledge")],
  ["files", (t: Translator) => t("extensions.panel.category_files")], ["design", (t: Translator) => t("extensions.panel.category_design")], ["automation", (t: Translator) => t("extensions.panel.category_automation")],
  ["finance", (t: Translator) => t("extensions.panel.category_finance")], ["utilities", (t: Translator) => t("extensions.panel.category_utilities")], ["other", (t: Translator) => t("extensions.panel.category_other")],
] as const;
type CatalogCategory = (typeof CATALOG_CATEGORIES)[number][0];
type Extension = {
  id: string;
  name: string;
  description?: string;
  kind: string;
  version?: string;
  source_label?: string;
  trust_tier?: string;
  enabled: boolean;
  installed: boolean;
  update_available: boolean;
  config_schema?: { required?: string[]; properties?: Record<string, SchemaField> };
};
type ProviderStatus = {
  state: string;
  enabled: boolean;
  desired_revision: string | null;
  actual_revision: string | null;
  error: string | null;
};
type ProviderAction = {
  method: string;
  params: Record<string, unknown>;
  idempotencyKey: string;
  phase: "pending" | "confirmed" | "failed" | "unknown";
  status?: ProviderStatus;
  message?: MessageRef[];
};
type ProviderActionStore = { action: ProviderAction | null; listeners: Set<() => void> };
type ConnectionWriteLocks = { extensions: boolean; provider: boolean };
type ConfigPatchResult = { success?: boolean; warnings?: string[]; live_applied?: string[] };

function isProviderStatus(value: unknown): value is ProviderStatus {
  if (!value || typeof value !== "object") return false;
  const status = value as Partial<ProviderStatus>;
  return typeof status.state === "string" && typeof status.enabled === "boolean" &&
    (status.desired_revision === null || typeof status.desired_revision === "string") &&
    (status.actual_revision === null || typeof status.actual_revision === "string") &&
    (status.error === null || typeof status.error === "string");
}

const providerActionStores = new WeakMap<object, ProviderActionStore>();
const connectionWriteLocks = new WeakMap<object, ConnectionWriteLocks>();
function providerActionStore(connection: object): ProviderActionStore {
  let store = providerActionStores.get(connection);
  if (!store) {
    store = { action: null, listeners: new Set() };
    providerActionStores.set(connection, store);
  }
  return store;
}
function connectionLocks(connection: object): ConnectionWriteLocks {
  let locks = connectionWriteLocks.get(connection);
  if (!locks) {
    locks = { extensions: false, provider: false };
    connectionWriteLocks.set(connection, locks);
  }
  return locks;
}
function publishProviderAction(store: ProviderActionStore, action: ProviderAction) {
  store.action = action;
  for (const listener of [...store.listeners]) listener();
}
function newProviderAction(store: ProviderActionStore, method: string, params: Record<string, unknown>): ProviderAction {
  const previous = store.action;
  const sameRequest = previous?.method === method && JSON.stringify(previous.params) === JSON.stringify(params);
  const idempotencyKey = sameRequest && previous?.phase === "unknown" ? previous.idempotencyKey : newIdempotencyKey();
  return { method, params, idempotencyKey, phase: "pending", message: [{ key: "extensions.panel.method_in_progress", args: { method: String(method) } }] };
}
type InstallDisclosure = {
  tier: string;
  risk: string;
  one_line: string;
  command_display?: string;
  version?: string;
  sha256?: string;
  ack_required: boolean;
  secrets?: Array<{ name: string; purpose?: string; sensitive?: boolean }>;
};
type Disclosure = {
  disclosure: InstallDisclosure;
  injection_findings?: Array<{ kind: string; detail: string }>;
  post_install?: string;
};
type InstallResult = Partial<Disclosure> & {
  ok: boolean;
  needs_ack?: boolean;
  missing?: string[];
  verify?: { ok?: boolean; detail?: string; error?: string };
};

export function Extensions(props: {
  density?: () => Density;
  sdk: PanelSdk;
  t: Translator;
  setSidebarContent?: SetWorkbenchSidebarContent;
  backToChat?: () => void;
}) {
  const compact = () => horizontalSizeClass() === "compact";
  const installed = signal<Extension[]>([]);
  const provider = signal<ProviderStatus | null>(null);
  const installedError = messageSignal(props.t);
  const providerError = messageSignal(props.t);
  const catalogError = messageSignal(props.t);
  const connection = props.sdk.connectionScope();
  const actionStore = providerActionStore(connection);
  const locks = connectionLocks(connection);
  const extensionWritesPaused = signal(locks.extensions);
  const providerWritesPaused = signal(locks.provider);
  const setExtensionWritesPaused = (paused: boolean) => {
    locks.extensions = paused;
    extensionWritesPaused.set(paused);
  };
  const setProviderWritesPaused = (paused: boolean) => {
    locks.provider = paused;
    providerWritesPaused.set(paused);
  };
  const action = signal(actionStore.action);
  const catalog = signal<Extension[]>([]);
  const category = signal<CatalogCategory>("featured");
  const catalogQuery = signal("");
  const showCatalog = signal(false);
  const query = signal("");
  const visibleCatalog = () => category() === "featured" && !catalogQuery()
    ? catalog().filter(({ trust_tier }) => trust_tier === "official" || trust_tier === "verified")
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" })).slice(0, 3)
    : catalog();
  const extensionsPending = signal(false);
  const providerReadPending = signal(false);
  const providerBusy = () => providerReadPending() || action()?.phase === "pending";
  let providerRead = 0;
  const error = messageSignal(props.t);
  const notice = signal<{ verification: MessageRef; postInstall?: string | null } | null>(null);
  const review = signal<{ entry: Extension; detail: Disclosure; missing: string[] } | null>(null);
  const remove = signal<Extension | null>(null);
  const values = signal<Record<string, string>>({});
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();

  function consumeProviderAction(next: ProviderAction) {
    // A status read started before this transition cannot reconcile this write.
    providerRead += 1;
    providerReadPending.set(false);
    action.set(next);
    setProviderWritesPaused(!next.status);
    if (next.status) {
      provider.set(next.status);
      providerError.set("");
    }
  }

  if (actionStore.action) consumeProviderAction(actionStore.action);
  const updateAction = () => {
    const next = actionStore.action;
    if (!next || !active()) return;
    consumeProviderAction(next);
    if (next.phase === "confirmed" || next.phase === "failed") void refreshProvider();
  };
  actionStore.listeners.add(updateAction);
  cleanup(() => { actionStore.listeners.delete(updateAction); });

  async function refreshProvider() {
    const read = ++providerRead;
    const current = () => active() && read === providerRead;
    providerReadPending.set(true);
    try {
      const result = await props.sdk.invoke("mcp_config.provider_status");
      if (!current()) return;
      if (!isProviderStatus(result)) throw new MessageError(props.t, { key: "extensions.panel.core_returned_an_invalid_mcp_provider_status", args: undefined });
      provider.set(result);
      providerError.set("");
      if (action()?.phase !== "pending") setProviderWritesPaused(false);
    } catch (failure) {
      if (current()) providerError.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (current()) providerReadPending.set(false);
    }
  }

  async function refreshInstalled() {
    try {
      const result = await props.sdk.invoke("extensions.installed") as { extensions: Extension[] };
      if (!active()) return;
      if (!Array.isArray(result?.extensions)) throw new MessageError(props.t, { key: "extensions.panel.core_returned_an_invalid_installed_extensions_response", args: undefined });
      installed.set(result.extensions);
      installedError.set("");
      setExtensionWritesPaused(false);
    } catch (failure) {
      if (active()) installedError.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    }
    if (active() && showCatalog()) await readCatalog();
  }

  function refresh() {
    void performExtension(refreshInstalled);
    if (!providerBusy()) void refreshProvider();
  }

  function openCatalog(next: CatalogCategory) {
    if (extensionsPending() || !active()) return;
    if (category() !== next) catalog.set([]);
    remove.set(null);
    category.set(next);
    showCatalog.set(true);
    void performExtension(readCatalog);
  }

  async function readCatalog() {
    const selected = category();
    const search = query().trim();
    try {
      const result = await props.sdk.invoke("extensions.catalog", {
        query: search,
        ...((selected === "featured" || selected === "all") ? {} : { category: selected }),
      }) as { extensions: Extension[] };
      if (!active()) return;
      if (!Array.isArray(result?.extensions)) throw new MessageError(props.t, { key: "extensions.panel.core_returned_an_invalid_extension_catalog", args: undefined });
      catalogQuery.set(search);
      catalog.set(result.extensions);
      catalogError.set("");
    } catch (failure) {
      if (active()) catalogError.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    }
  }

  async function performExtension(operation: () => Promise<void>, write = false) {
    if (extensionsPending() || !active() || (write && extensionWritesPaused())) return;
    if (write) setExtensionWritesPaused(true);
    extensionsPending.set(true);
    error.set("");
    try {
      await operation();
    } catch (failure) {
      if (!active()) return;
      if (write && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        closeReview();
        remove.set(null);
        error.set({ key: "extensions.panel.the_outcome_is_unknown_refresh_installed_extensions_before_repeating", args: undefined });
      } else {
        error.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
      }
    } finally {
      if (active()) extensionsPending.set(false);
    }
  }

  function closeReview() {
    review.set(null);
    values.set({});
  }

  function openReview(entry: Extension) {
    void performExtension(async () => {
      notice.set(null);
      const detail = await props.sdk.invoke("extensions.disclosure", { id: entry.id }) as Disclosure;
      if (!active()) return;
      if (!detail.disclosure) throw new MessageError(props.t, { key: "extensions.panel.core_returned_no_install_disclosure", args: undefined });
      const defaults = Object.entries(entry.config_schema?.properties ?? {})
        .filter((row): row is [string, SchemaField & { default: string }] => typeof row[1].default === "string")
        .map(([name, field]) => [name, field.default]);
      values.set(Object.fromEntries(defaults));
      review.set({ entry, detail, missing: [] });
    });
  }

  function install() {
    const current = review();
    if (!current) return;
    void performExtension(async () => {
      const result = await props.sdk.invoke("extensions.install", {
        id: current.entry.id, values: values(), acknowledge_risk: current.detail.disclosure.ack_required,
      }) as InstallResult;
      if (!active()) return;
      if (result.needs_ack && result.disclosure) {
        setExtensionWritesPaused(false);
        review.set({ ...current, detail: { ...current.detail, disclosure: result.disclosure,
          injection_findings: result.injection_findings } });
        return;
      }
      if (result.ok === false && result.missing) {
        setExtensionWritesPaused(false);
        review.set({ ...current, missing: result.missing });
        error.set({ key: "extensions.panel.required_values_values", args: { values: String(result.missing.join(", ")) } });
        return;
      }
      if (result.ok !== true) throw new MessageError(props.t, { key: "extensions.panel.core_returned_an_unrecognized_install_result", args: undefined });
      closeReview();
      const verification: MessageRef = result.verify?.ok === false
        ? { key: "extensions.panel.installed_but_verification_failed_detail", args: { detail: String(result.verify.detail ?? result.verify.error ?? "") } }
        : { key: "extensions.panel.name_installed", args: { name: String(current.entry.name) } };
      notice.set({ verification, postInstall: current.detail.post_install });
      await refreshInstalled();
    }, true);
  }

  async function updateProviderEnabled(enabled: boolean) {
    if (!active() || providerBusy() || providerWritesPaused()) return;
    const params = { path: "mcp_provider", patch: { enabled } };
    const attempt = newProviderAction(actionStore, "config.patch", params);
    publishProviderAction(actionStore, attempt);
    try {
      const result = await props.sdk.invokeOnConnection("config.patch", {
        ...params, idempotency_key: attempt.idempotencyKey,
      }) as ConfigPatchResult;
      const warnings = Array.isArray(result?.warnings) ? result.warnings.filter((item) => typeof item === "string") : [];
      const liveApplied = Array.isArray(result?.live_applied) ? result.live_applied.filter((item) => typeof item === "string") : [];
      const message: MessageRef[] = result?.success === true
        ? [{ key: "extensions.panel.provider_configuration_saved", args: undefined }, liveApplied.length ? { key: "extensions.panel.applied_live_items", args: { items: String(liveApplied.join(", ")) } } : { key: "extensions.panel.live_application_was_not_confirmed", args: undefined }]
        : [{ key: "extensions.panel.core_did_not_confirm_the_provider_configuration_change", args: undefined }];
      for (const item of warnings) message.push({ key: "extensions.panel.warning_item", args: { item: String(item) } });
      publishProviderAction(actionStore, { ...attempt, phase: result?.success === true ? "confirmed" : "failed", message });
    } catch (failure) {
      const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
      const message: MessageRef[] = [unknown ? { key: "extensions.panel.the_configuration_outcome_is_unknown_refresh_provider_status_before", args: undefined } : { key: "extensions.panel.provider_configuration_failed_detail", args: { detail: String((failure as Error).message) } }];
      publishProviderAction(actionStore, { ...attempt, phase: unknown ? "unknown" : "failed", message });
    }
  }

  async function controlProvider(method: "mcp_config.provider_start" | "mcp_config.provider_stop") {
    if (!active() || providerBusy() || providerWritesPaused()) return;
    const attempt = newProviderAction(actionStore, method, {});
    publishProviderAction(actionStore, attempt);
    try {
      const receipt = await props.sdk.invokeOnConnection(method, { idempotency_key: attempt.idempotencyKey });
      const status = isProviderStatus(receipt) ? receipt : undefined;
      const message: MessageRef[] = [method === "mcp_config.provider_start"
        ? (!status ? { key: "extensions.panel.provider_start_returned_an_invalid_receipt", args: undefined } : status.error ? { key: "extensions.panel.provider_start_reported_an_error_error", args: { error: String(status.error) } } : { key: "extensions.panel.provider_start_completed", args: undefined })
        : (!status ? { key: "extensions.panel.provider_stop_returned_an_invalid_receipt", args: undefined } : status.error ? { key: "extensions.panel.provider_stop_reported_an_error_error", args: { error: String(status.error) } } : { key: "extensions.panel.provider_stop_completed", args: undefined })];
      publishProviderAction(actionStore, { ...attempt, phase: status ? "confirmed" : "failed", status, message });
    } catch (failure) {
      const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
      const message: MessageRef[] = [unknown ? { key: "extensions.panel.the_provider_action_outcome_is_unknown_refresh_provider_status", args: undefined } : { key: "extensions.panel.provider_action_failed_detail", args: { detail: String((failure as Error).message) } }];
      publishProviderAction(actionStore, { ...attempt, phase: unknown ? "unknown" : "failed", message });
    }
  }

  function change(entry: Extension, method: "extensions.toggle" | "extensions.uninstall") {
    return performExtension(async () => {
      notice.set(null);
      const params = method === "extensions.toggle" ? { id: entry.id, enabled: !entry.enabled } : { id: entry.id };
      const result = await props.sdk.invoke(method, params) as { ok: boolean };
      if (!active()) return;
      if (result.ok !== true) throw new MessageError(props.t, { key: "extensions.panel.core_did_not_confirm_the_change", args: undefined });
      remove.set(null);
      await refreshInstalled();
    }, true);
  }

  const reviewFields = () => {
    const current = review();
    if (!current) return [];
    const schema = current.entry.config_schema;
    const secrets = current.detail.disclosure.secrets ?? [];
    const names = new Set([...secrets.map(item => item.name), ...Object.keys(schema?.properties ?? {}), ...current.missing]);
    return [...names].map(name => ({ name, schema: schema?.properties?.[name], secret: secrets.find(item => item.name === name),
      required: current.missing.includes(name) || (schema?.required?.includes(name) ?? false) }));
  };

  void refreshProvider();
  void performExtension(refreshInstalled);

  const sidebarActive = () => Boolean(props.setSidebarContent) && !compact();
  const facets = (sidebar: boolean) => CATALOG_CATEGORIES.map(([key, title]) => (
    <NavigationRow density={props.density?.()} label={title(props.t)} selected={showCatalog() && category() === key}
      disabled={extensionsPending() || Boolean(review())} onPress={() => openCatalog(key)}
      class={sidebar ? "w-full" : "shrink-0"}>
      <Text class="text-sm text-sidebar-foreground">{title(props.t)}</Text>
    </NavigationRow>
  ));
  effect(() => {
    const publish = props.setSidebarContent;
    if (!publish || !sidebarActive()) return;
    publish(() => <View role="navigation" accessibilityLabel={props.t("extensions.panel.extension_catalog_navigation")} class="min-h-0 flex-1 gap-2 p-3">
      <PanelAction tone="quiet" class="shrink-0 self-start" label={props.t("extensions.panel.back_to_chat")} disabled={extensionsPending()} onPress={props.backToChat} />
      <Scroll class="flex-1" scrollbar><View>{facets(true)}</View></Scroll>
    </View>);
    return () => publish(null);
  });

  return (
    <View class="flex-1 gap-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-lg font-semibold text-foreground">{props.t("extensions.panel.extensions")}</Text>
        <PanelAction label={props.t("extensions.panel.refresh_extensions")} disabled={extensionsPending() && providerBusy()} onPress={refresh} />
      </View>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={notice()}>{(message) => <Text class="text-foreground">{[props.t(message().verification), message().postInstall].filter(Boolean).join("\n")}</Text>}</If>
      <If when={action()?.message}>{(message) => <Text class={action()?.phase === "failed" || action()?.phase === "unknown" ? "text-destructive" : "text-foreground"}>{message().map(item => props.t(item)).join(" ")}</Text>}</If>
      <If when={extensionsPending() || providerBusy()}><PanelStatus message={props.t("extensions.panel.working")} /></If>
      <If when={installedError()}>{(message) => <PanelStatus error message={props.t("extensions.panel.installed_extensions_unavailable_name", { name: String(message()) })} />}</If>
      <If when={providerError()}>{(message) => <PanelStatus error message={props.t("extensions.panel.provider_status_unavailable_name", { name: String(message()) })} />}</If>
      <If when={provider()}>
        {(status) => (
          <PanelSection title={props.t("extensions.panel.mcp_provider")}>
            <Text class="text-foreground">{props.t("extensions.panel.state_value", { value: String(status().state) })}</Text>
            <Text class="text-muted-foreground">{props.t("extensions.panel.desired_revision_value", { value: String(status().desired_revision ?? "—") })}</Text>
            <Text class="text-muted-foreground">{props.t("extensions.panel.actual_revision_value", { value: String(status().actual_revision ?? "—") })}</Text>
            <If when={status().error}>{(message) => <Text class="text-destructive">{props.t("extensions.panel.provider_error_value", { value: String(message()) })}</Text>}</If>
            <View class="flex-row flex-wrap gap-2">
              <PanelAction label={status().enabled ? props.t("extensions.panel.disable_provider") : props.t("extensions.panel.enable_provider")}
                accessibilityLabel={status().enabled ? props.t("extensions.panel.disable_mcp_provider") : props.t("extensions.panel.enable_mcp_provider")}
                disabled={providerBusy() || providerWritesPaused()} onPress={() => void updateProviderEnabled(!status().enabled)} />
              <PanelAction label={props.t("extensions.panel.start_provider")} accessibilityLabel={props.t("extensions.panel.start_mcp_provider")}
                disabled={providerBusy() || providerWritesPaused() || !status().enabled}
                onPress={() => void controlProvider("mcp_config.provider_start")} />
              <PanelAction label={props.t("extensions.panel.stop_provider")} accessibilityLabel={props.t("extensions.panel.stop_mcp_provider")}
                disabled={providerBusy() || providerWritesPaused()} onPress={() => void controlProvider("mcp_config.provider_stop")} />
              <PanelAction tone="quiet" label={props.t("extensions.panel.refresh_provider_status")} accessibilityLabel={props.t("extensions.panel.refresh_mcp_provider_status")}
                disabled={providerBusy()} onPress={() => void refreshProvider()} />
            </View>
          </PanelSection>
        )}
      </If>
      <If when={review()}>
        {(current) => (
          <View class="flex-1 gap-2">
            <Text class="font-semibold text-foreground">{current().entry.name}</Text>
            <Text class="text-foreground">{current().detail.disclosure.one_line}</Text>
            <Text class="text-muted-foreground">{current().detail.disclosure.tier} · {current().detail.disclosure.risk}</Text>
            <If when={current().detail.disclosure.command_display}>{(command) => <Text class="text-foreground">{command()}</Text>}</If>
            <If when={current().detail.disclosure.version}>{(version) => <Text class="text-muted-foreground">{props.t("extensions.panel.version_value", { value: String(version()) })}</Text>}</If>
            <If when={current().detail.disclosure.sha256}>{(digest) => <Text class="text-muted-foreground">{props.t("extensions.panel.sha_256_value", { value: String(digest()) })}</Text>}</If>
            <Each of={current().detail.injection_findings ?? []}>{(finding) => <Text class="text-destructive">{finding().kind} · {finding().detail}</Text>}</Each>
            <List each={reviewFields()} keyExtractor={field => field.name} class="flex-1">
              {(field) => (
                <View class="gap-1 pb-2">
                  <Text class="text-foreground">{field().schema?.title ?? field().name}{field().required ? " (required)" : ""}</Text>
                  <If when={field().schema?.description ?? field().secret?.purpose}>{(help) => <Text class="text-muted-foreground">{help()}</Text>}</If>
                  <PanelInput accessibilityLabel={props.t("extensions.panel.extension_value_name", { name: String(field().name) })} value={values()[field().name] ?? ""}
                    masked={field().secret?.sensitive ?? false} disabled={extensionsPending()}
                    onChange={({ value }) => values.set({ ...values(), [field().name]: value })} />
                </View>
              )}
            </List>
            <View class="flex-row flex-wrap gap-2">
              <PanelAction label={props.t("extensions.panel.cancel_installation")} disabled={extensionsPending()} onPress={closeReview} />
              <PanelAction tone="primary" label={current().detail.disclosure.ack_required ? props.t("extensions.panel.accept_risk_and_install") : props.t("extensions.panel.install_extension")}
                disabled={extensionsPending() || extensionWritesPaused()} onPress={install} />
            </View>
          </View>
        )}
      </If>
      <If when={!review()}>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={props.t("extensions.panel.installed_extensions")} disabled={extensionsPending()} onPress={() => { showCatalog.set(false); remove.set(null); }} />
          <PanelAction label={props.t("extensions.panel.browse_catalog")} disabled={extensionsPending()} onPress={() => openCatalog("all")} />
        </View>
        <If when={props.backToChat && !sidebarActive()}>
          <Scroll horizontal scrollbar style={{ flexGrow: 0 }} accessibilityLabel={props.t("extensions.panel.extension_catalog_navigation")}>
            <View class="flex-row gap-1">{facets(false)}</View>
          </Scroll>
        </If>
        <If when={showCatalog()}>
          <View class="flex-row gap-2">
            <PanelInput class="flex-1" accessibilityLabel={props.t("extensions.panel.search_extension_catalog")} value={query()} onChange={({ value }) => query.set(value)} />
            <PanelAction label={props.t("extensions.panel.category_search")} disabled={extensionsPending()} onPress={() => void performExtension(readCatalog)} />
          </View>
          <If when={catalogError()}>{(message) => <PanelStatus error message={props.t("extensions.panel.extension_catalog_unavailable_name", { name: String(message()) })} />}</If>
          <List each={visibleCatalog()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<PanelEmpty text={props.t("extensions.panel.no_catalog_matches")} />}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().kind}{entry().source_label ? ` · ${entry().source_label}` : ""}</Text>
                <If when={entry().description}>{(description) => <Text class="text-foreground">{description()}</Text>}</If>
                <If when={!entry().installed} else={<Text class="text-muted-foreground">{props.t("extensions.panel.installed")}</Text>}>
                  <PanelAction class="self-start" label={props.t("extensions.panel.review_installation")} accessibilityLabel={props.t("extensions.panel.review_extension_name", { name: String(entry().name) })}
                    disabled={extensionsPending() || extensionWritesPaused()} onPress={() => openReview(entry())} />
                </If>
              </View>
            )}
          </List>
        </If>
        <If when={!showCatalog()}>
          <List each={installed()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<If when={!error() && !extensionsPending()}><PanelEmpty text={props.t("extensions.panel.no_installed_extensions")} /></If>}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().enabled ? props.t("extensions.panel.enabled") : props.t("extensions.panel.disabled")}{entry().version ? ` · ${entry().version}` : ""}</Text>
                <If when={entry().update_available}><Text class="text-muted-foreground">{props.t("extensions.panel.update_available")}</Text></If>
                <View class="flex-row flex-wrap gap-2">
                  <PanelAction label={entry().enabled ? props.t("extensions.panel.disable") : props.t("extensions.panel.enable")} accessibilityLabel={entry().enabled ? props.t("extensions.panel.disable_name", { name: String(entry().name) }) : props.t("extensions.panel.enable_name", { name: String(entry().name) })}
                    disabled={extensionsPending() || extensionWritesPaused()} onPress={() => void change(entry(), "extensions.toggle")} />
                  <PanelAction tone="danger" label={props.t("extensions.panel.remove")} accessibilityLabel={props.t("extensions.panel.remove_entry", { name: String(entry().name) })}
                    disabled={extensionsPending() || extensionWritesPaused()} onPress={() => remove.set(entry())} />
                </View>
              </View>
            )}
          </List>
          <If when={remove()}>
            {(entry) => (
              <PanelDialog title={props.t("extensions.panel.confirm_remove_entry", { name: String(entry().name) })}
                confirm={{ label: props.t("extensions.panel.confirm_removal"), tone: "danger", disabled: extensionsPending() || extensionWritesPaused(),
                  run: () => change(entry(), "extensions.uninstall") }}
                cancel={{ label: props.t("extensions.panel.cancel_removal"), run: () => remove.set(null) }} />
            )}
          </If>
        </If>
      </If>
    </View>
  );
}
