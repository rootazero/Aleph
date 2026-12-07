import { cleanup, effect, horizontalSizeClass, List, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { RpcError, HOST_UNAVAILABLE, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type SchemaField = { title?: string; description?: string; default?: string };
const CATALOG_CATEGORIES = [
  ["featured", "Featured", "推荐"], ["all", "All", "全部"],
  ["search", "Search", "搜索"], ["developer", "Developer", "开发"], ["data", "Data", "数据"],
  ["productivity", "Productivity", "效率"], ["writing", "Writing", "写作"],
  ["communication", "Communication", "沟通"], ["knowledge", "Knowledge", "知识"],
  ["files", "Files", "文件"], ["design", "Design", "设计"], ["automation", "Automation", "自动化"],
  ["finance", "Finance", "金融"], ["utilities", "Utilities", "实用工具"], ["other", "Other", "其他"],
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
  message?: string;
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
  return { method, params, idempotencyKey, phase: "pending", message: `${method} in progress.` };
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
  sdk: PanelSdk;
  chinese?: () => boolean;
  setSidebarContent?: SetWorkbenchSidebarContent;
  backToChat?: () => void;
}) {
  const label = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const compact = () => horizontalSizeClass() === "compact";
  const installed = signal<Extension[]>([]);
  const provider = signal<ProviderStatus | null>(null);
  const installedError = signal<string | null>(null);
  const providerError = signal<string | null>(null);
  const catalogError = signal<string | null>(null);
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
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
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
      providerError.set(null);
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
      if (!isProviderStatus(result)) throw new Error("Core returned an invalid MCP Provider status.");
      provider.set(result);
      providerError.set(null);
      if (action()?.phase !== "pending") setProviderWritesPaused(false);
    } catch (failure) {
      if (current()) providerError.set((failure as Error).message);
    } finally {
      if (current()) providerReadPending.set(false);
    }
  }

  async function refreshInstalled() {
    try {
      const result = await props.sdk.invoke("extensions.installed") as { extensions: Extension[] };
      if (!active()) return;
      if (!Array.isArray(result?.extensions)) throw new Error("Core returned an invalid installed extensions response.");
      installed.set(result.extensions);
      installedError.set(null);
      setExtensionWritesPaused(false);
    } catch (failure) {
      if (active()) installedError.set((failure as Error).message);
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
      if (!Array.isArray(result?.extensions)) throw new Error("Core returned an invalid extension catalog.");
      catalogQuery.set(search);
      catalog.set(result.extensions);
      catalogError.set(null);
    } catch (failure) {
      if (active()) catalogError.set((failure as Error).message);
    }
  }

  async function performExtension(operation: () => Promise<void>, write = false) {
    if (extensionsPending() || !active() || (write && extensionWritesPaused())) return;
    if (write) setExtensionWritesPaused(true);
    extensionsPending.set(true);
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!active()) return;
      if (write && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        closeReview();
        remove.set(null);
        error.set("The outcome is unknown. Refresh installed extensions before repeating the action.");
      } else {
        error.set((failure as Error).message);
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
      if (!detail.disclosure) throw new Error("Core returned no install disclosure.");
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
        error.set(`Required values: ${result.missing.join(", ")}.`);
        return;
      }
      if (result.ok !== true) throw new Error("Core returned an unrecognized install result.");
      closeReview();
      const verification = result.verify?.ok === false
        ? `Installed, but verification failed. ${result.verify.detail ?? result.verify.error ?? ""}`
        : `${current.entry.name} installed.`;
      notice.set([verification, current.detail.post_install].filter(Boolean).join("\n"));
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
      const message = result?.success === true
        ? ["Provider configuration saved.", liveApplied.length ? `Applied live: ${liveApplied.join(", ")}.` : "Live application was not confirmed.", ...warnings.map((item) => `Warning: ${item}`)].join(" ")
        : ["Core did not confirm the provider configuration change.", ...warnings.map((item) => `Warning: ${item}`)].join(" ");
      publishProviderAction(actionStore, { ...attempt, phase: result?.success === true ? "confirmed" : "failed", message });
    } catch (failure) {
      const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
      const message = unknown
        ? "The configuration outcome is unknown. Refresh provider status before retrying."
        : `Provider configuration failed: ${(failure as Error).message}`;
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
      const label = method === "mcp_config.provider_start" ? "start" : "stop";
      const message = !status
        ? `Provider ${label} returned an invalid receipt.`
        : status.error ? `Provider ${label} reported an error: ${status.error}`
        : `Provider ${label} completed.`;
      publishProviderAction(actionStore, { ...attempt, phase: status ? "confirmed" : "failed", status, message });
    } catch (failure) {
      const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
      const message = unknown
        ? "The provider action outcome is unknown. Refresh provider status before retrying."
        : `Provider action failed: ${(failure as Error).message}`;
      publishProviderAction(actionStore, { ...attempt, phase: unknown ? "unknown" : "failed", message });
    }
  }

  function change(entry: Extension, method: "extensions.toggle" | "extensions.uninstall") {
    void performExtension(async () => {
      notice.set(null);
      const params = method === "extensions.toggle" ? { id: entry.id, enabled: !entry.enabled } : { id: entry.id };
      const result = await props.sdk.invoke(method, params) as { ok: boolean };
      if (!active()) return;
      if (result.ok !== true) throw new Error("Core did not confirm the change.");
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
  const facets = (sidebar: boolean) => CATALOG_CATEGORIES.map(([key, en, zh]) => (
    <NavigationRow label={label(en, zh)} selected={showCatalog() && category() === key}
      disabled={extensionsPending() || Boolean(review())} onPress={() => openCatalog(key)}
      class={sidebar ? "w-full" : "shrink-0"}>
      <Text class="text-sm text-sidebar-foreground">{label(en, zh)}</Text>
    </NavigationRow>
  ));
  effect(() => {
    const publish = props.setSidebarContent;
    if (!publish || !sidebarActive()) return;
    publish(() => <View role="navigation" accessibilityLabel={label("Extension catalog navigation", "扩展目录导航")} class="min-h-0 flex-1 gap-2 p-3">
      <Button class="shrink-0" disabled={extensionsPending()} onPress={props.backToChat}><Text>{label("Back to Chat", "返回聊天")}</Text></Button>
      <Scroll class="flex-1" scrollbar><View class="gap-1">{facets(true)}</View></Scroll>
    </View>);
    return () => publish(null);
  });

  return (
    <View class="flex-1 gap-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-lg font-semibold text-foreground">Extensions</Text>
        <Button disabled={extensionsPending() && providerBusy()} onPress={refresh}><Text>Refresh extensions</Text></Button>
      </View>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={notice()}>{(message) => <Text class="text-foreground">{message()}</Text>}</If>
      <If when={action()?.message}>{(message) => <Text class={action()?.phase === "failed" || action()?.phase === "unknown" ? "text-destructive" : "text-foreground"}>{message()}</Text>}</If>
      <If when={extensionsPending() || providerBusy()}><Text class="text-muted-foreground">Working…</Text></If>
      <If when={installedError()}>{(message) => <Text class="text-destructive">Installed extensions unavailable · {message()}</Text>}</If>
      <If when={providerError()}>{(message) => <Text class="text-destructive">Provider status unavailable · {message()}</Text>}</If>
      <If when={provider()}>
        {(status) => (
          <View class="gap-2 rounded border border-border p-3">
            <Text class="font-semibold text-foreground">MCP Provider</Text>
            <Text class="text-foreground">State · {status().state}</Text>
            <Text class="text-muted-foreground">Desired revision · {status().desired_revision ?? "—"}</Text>
            <Text class="text-muted-foreground">Actual revision · {status().actual_revision ?? "—"}</Text>
            <If when={status().error}>{(message) => <Text class="text-destructive">Provider error · {message()}</Text>}</If>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={providerBusy() || providerWritesPaused()} accessibilityLabel={`${status().enabled ? "Disable" : "Enable"} MCP Provider`}
                onPress={() => void updateProviderEnabled(!status().enabled)}>
                <Text>{status().enabled ? "Disable" : "Enable"} Provider</Text>
              </Button>
              <Button disabled={providerBusy() || providerWritesPaused() || !status().enabled} accessibilityLabel="Start MCP Provider"
                onPress={() => void controlProvider("mcp_config.provider_start")}><Text>Start Provider</Text></Button>
              <Button disabled={providerBusy() || providerWritesPaused()} accessibilityLabel="Stop MCP Provider"
                onPress={() => void controlProvider("mcp_config.provider_stop")}><Text>Stop Provider</Text></Button>
              <Button disabled={providerBusy()} accessibilityLabel="Refresh MCP Provider status" onPress={() => void refreshProvider()}>
                <Text>Refresh Provider status</Text>
              </Button>
            </View>
          </View>
        )}
      </If>
      <If when={review()}>
        {(current) => (
          <View class="flex-1 gap-2">
            <Text class="font-semibold text-foreground">{current().entry.name}</Text>
            <Text class="text-foreground">{current().detail.disclosure.one_line}</Text>
            <Text class="text-muted-foreground">{current().detail.disclosure.tier} · {current().detail.disclosure.risk}</Text>
            <If when={current().detail.disclosure.command_display}>{(command) => <Text class="text-foreground">{command()}</Text>}</If>
            <If when={current().detail.disclosure.version}>{(version) => <Text class="text-muted-foreground">Version {version()}</Text>}</If>
            <If when={current().detail.disclosure.sha256}>{(digest) => <Text class="text-muted-foreground">SHA-256 {digest()}</Text>}</If>
            <Each of={current().detail.injection_findings ?? []}>{(finding) => <Text class="text-destructive">{finding().kind} · {finding().detail}</Text>}</Each>
            <List each={reviewFields()} keyExtractor={field => field.name} class="flex-1">
              {(field) => (
                <View class="gap-1 pb-2">
                  <Text class="text-foreground">{field().schema?.title ?? field().name}{field().required ? " (required)" : ""}</Text>
                  <If when={field().schema?.description ?? field().secret?.purpose}>{(help) => <Text class="text-muted-foreground">{help()}</Text>}</If>
                  <Input accessibilityLabel={`Extension value ${field().name}`} value={values()[field().name] ?? ""}
                    masked={field().secret?.sensitive ?? false} disabled={extensionsPending()}
                    onChange={({ value }) => values.set({ ...values(), [field().name]: value })} />
                </View>
              )}
            </List>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={extensionsPending()} onPress={closeReview}><Text>Cancel installation</Text></Button>
              <Button disabled={extensionsPending() || extensionWritesPaused()} onPress={install}><Text>{current().detail.disclosure.ack_required ? "Accept risk and install" : "Install extension"}</Text></Button>
            </View>
          </View>
        )}
      </If>
      <If when={!review()}>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={extensionsPending()} onPress={() => { showCatalog.set(false); remove.set(null); }}><Text>Installed extensions</Text></Button>
          <Button disabled={extensionsPending()} onPress={() => openCatalog("all")}><Text>Browse catalog</Text></Button>
        </View>
        <If when={props.backToChat && !sidebarActive()}>
          <Scroll horizontal scrollbar style={{ flexGrow: 0 }} accessibilityLabel={label("Extension catalog navigation", "扩展目录导航")}>
            <View class="flex-row gap-1">{facets(false)}</View>
          </Scroll>
        </If>
        <If when={showCatalog()}>
          <View class="flex-row gap-2">
            <Input class="flex-1" accessibilityLabel="Search extension catalog" value={query()} onChange={({ value }) => query.set(value)} />
            <Button disabled={extensionsPending()} onPress={() => void performExtension(readCatalog)}><Text>Search</Text></Button>
          </View>
          <If when={catalogError()}>{(message) => <Text class="text-destructive">Extension catalog unavailable · {message()}</Text>}</If>
          <List each={visibleCatalog()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<Text class="text-muted-foreground">No catalog matches</Text>}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().kind}{entry().source_label ? ` · ${entry().source_label}` : ""}</Text>
                <If when={entry().description}>{(description) => <Text class="text-foreground">{description()}</Text>}</If>
                <If when={!entry().installed} else={<Text class="text-muted-foreground">Installed</Text>}>
                  <Button disabled={extensionsPending() || extensionWritesPaused()} accessibilityLabel={`Review extension ${entry().name}`} onPress={() => openReview(entry())}>
                    <Text>Review installation</Text>
                  </Button>
                </If>
              </View>
            )}
          </List>
        </If>
        <If when={!showCatalog()}>
          <List each={installed()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<If when={!error() && !extensionsPending()}><Text class="text-muted-foreground">No installed extensions</Text></If>}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().enabled ? "Enabled" : "Disabled"}{entry().version ? ` · ${entry().version}` : ""}</Text>
                <If when={entry().update_available}><Text class="text-muted-foreground">Update available</Text></If>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={extensionsPending() || extensionWritesPaused()} accessibilityLabel={`${entry().enabled ? "Disable" : "Enable"} ${entry().name}`}
                    onPress={() => change(entry(), "extensions.toggle")}><Text>{entry().enabled ? "Disable" : "Enable"}</Text></Button>
                  <Button disabled={extensionsPending() || extensionWritesPaused()} accessibilityLabel={`Remove ${entry().name}`} onPress={() => remove.set(entry())}><Text>Remove</Text></Button>
                </View>
              </View>
            )}
          </List>
          <If when={remove()}>
            {(entry) => (
              <View class="gap-2">
                <Text class="text-foreground">Remove {entry().name}?</Text>
                <View class="flex-row gap-2">
                  <Button disabled={extensionsPending()} onPress={() => remove.set(null)}><Text>Cancel removal</Text></Button>
                  <Button disabled={extensionsPending() || extensionWritesPaused()} onPress={() => change(entry(), "extensions.uninstall")}><Text>Confirm removal</Text></Button>
                </View>
              </View>
            )}
          </If>
        </If>
      </If>
    </View>
  );
}
