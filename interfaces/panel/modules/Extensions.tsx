import { cleanup, List, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, HOST_UNAVAILABLE, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type SchemaField = { title?: string; description?: string; default?: string };
type Extension = {
  id: string;
  name: string;
  description?: string;
  kind: string;
  version?: string;
  source_label?: string;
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
type WriteLane = "extensions" | "provider";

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

export function Extensions(props: { sdk: PanelSdk; onClose: () => void }) {
  const installed = signal<Extension[]>([]);
  const provider = signal<ProviderStatus | null>(null);
  const installedError = signal<string | null>(null);
  const providerError = signal<string | null>(null);
  const catalogError = signal<string | null>(null);
  const actionStore = providerActionStore(props.sdk.connectionScope());
  const locks = connectionLocks(props.sdk.connectionScope());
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
  if (action()?.phase === "unknown" || action()?.phase === "pending" || action()?.method === "config.patch") {
    setProviderWritesPaused(true);
  }
  const storedStatus = action()?.status;
  if (storedStatus) {
    provider.set(storedStatus);
    providerError.set(null);
    setProviderWritesPaused(false);
  }
  const updateAction = () => action.set(actionStore.action);
  actionStore.listeners.add(updateAction);
  cleanup(() => { actionStore.listeners.delete(updateAction); });
  const catalog = signal<Extension[]>([]);
  const showCatalog = signal(false);
  const query = signal("");
  const pending = signal(false);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const review = signal<{ entry: Extension; detail: Disclosure; missing: string[] } | null>(null);
  const remove = signal<Extension | null>(null);
  const values = signal<Record<string, string>>({});
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();

  async function refresh() {
    const providerRead = props.sdk.invoke("mcp_config.provider_status") as Promise<ProviderStatus>;
    const installedRead = props.sdk.invoke("extensions.installed") as Promise<{ extensions: Extension[] }>;
    const installedUpdate = installedRead.then((result) => {
      if (!active()) return;
      if (Array.isArray(result?.extensions)) {
        installed.set(result.extensions);
        installedError.set(null);
        setExtensionWritesPaused(false);
      } else {
        installedError.set("Core returned an invalid installed extensions response.");
      }
    }, (failure: unknown) => {
      if (active()) installedError.set((failure as Error).message);
    });
    const providerUpdate = providerRead.then((result) => {
      if (!active()) return;
      if (isProviderStatus(result)) {
        provider.set(result);
        providerError.set(null);
        setProviderWritesPaused(false);
      } else {
        providerError.set("Core returned an invalid MCP Provider status.");
      }
    }, (failure: unknown) => {
      if (active()) providerError.set((failure as Error).message);
    });
    await Promise.all([installedUpdate, providerUpdate]);
    if (showCatalog()) await readCatalog();
  }

  async function refreshAfterWrite() {
    try {
      await refresh();
    } catch (failure) {
      if (active()) error.set(`Core confirmed the change. Refresh failed: ${(failure as Error).message}`);
    }
  }

  async function readCatalog() {
    try {
      const result = await props.sdk.invoke("extensions.catalog", { query: query().trim() }) as { extensions: Extension[] };
      if (!active()) return;
      catalog.set(result.extensions);
      catalogError.set(null);
    } catch (failure) {
      if (active()) catalogError.set((failure as Error).message);
    }
  }

  async function perform(operation: () => Promise<void>, write?: WriteLane) {
    const paused = write === "extensions" ? extensionWritesPaused() : write === "provider" ? providerWritesPaused() : false;
    if (pending() || !active() || paused) return;
    if (write === "extensions") setExtensionWritesPaused(true);
    if (write === "provider") setProviderWritesPaused(true);
    pending.set(true);
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!active()) return;
      if (write && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        if (write === "extensions") setExtensionWritesPaused(true);
        if (write === "provider") setProviderWritesPaused(true);
        closeReview();
        remove.set(null);
        error.set("The outcome is unknown. Refresh installed extensions before repeating the action.");
      } else {
        error.set((failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  function closeReview() {
    review.set(null);
    values.set({});
  }

  function openReview(entry: Extension) {
    void perform(async () => {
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
    void perform(async () => {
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
      await refreshAfterWrite();
    }, "extensions");
  }

  async function updateProviderEnabled(enabled: boolean) {
    if (action()?.phase === "pending") return;
    await perform(async () => {
      notice.set(null);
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
        const completed: ProviderAction = { ...attempt, phase: result?.success === true ? "confirmed" : "failed", message };
        publishProviderAction(actionStore, completed);
        if (active()) {
          if (result?.success !== true) error.set(message);
          await refresh();
        }
      } catch (failure) {
        const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
        const message = unknown
          ? "The configuration outcome is unknown. Refresh provider status before retrying."
          : `Provider configuration failed: ${(failure as Error).message}`;
        publishProviderAction(actionStore, { ...attempt, phase: unknown ? "unknown" : "failed", message });
        if (active()) {
          error.set(message);
          if (unknown) setProviderWritesPaused(true);
        }
      }
    }, "provider");
  }

  async function controlProvider(method: "mcp_config.provider_start" | "mcp_config.provider_stop") {
    if (action()?.phase === "pending") return;
    await perform(async () => {
      notice.set(null);
      const params = {};
      const attempt = newProviderAction(actionStore, method, params);
      publishProviderAction(actionStore, attempt);
      try {
        const receipt = await props.sdk.invokeOnConnection(method, {
          idempotency_key: attempt.idempotencyKey,
        }) as ProviderStatus;
        const hasStatus = isProviderStatus(receipt);
        const status = hasStatus ? receipt : undefined;
        if (status && active()) provider.set(status);
        const receiptError = typeof receipt?.error === "string" && receipt.error.length > 0 ? receipt.error : null;
        const label = method.endsWith("provider_start") ? "Start" : "Stop";
        const message = !hasStatus
          ? `Provider ${label.toLowerCase()} returned an invalid receipt.`
          : receiptError ? `Provider ${label.toLowerCase()} reported an error: ${receiptError}`
          : `Provider ${label.toLowerCase()} completed.`;
        publishProviderAction(actionStore, {
          ...attempt, phase: hasStatus ? "confirmed" : "failed", status, message,
        });
        if (active()) await refresh();
      } catch (failure) {
        const unknown = failure instanceof RpcError && failure.code === HOST_UNAVAILABLE;
        const message = unknown
          ? "The provider action outcome is unknown. Refresh provider status before retrying."
          : `Provider action failed: ${(failure as Error).message}`;
        publishProviderAction(actionStore, { ...attempt, phase: unknown ? "unknown" : "failed", message });
        if (active()) {
          error.set(message);
          if (unknown) setProviderWritesPaused(true);
        }
      }
    }, "provider");
  }

  function change(entry: Extension, method: "extensions.toggle" | "extensions.uninstall") {
    void perform(async () => {
      notice.set(null);
      const params = method === "extensions.toggle" ? { id: entry.id, enabled: !entry.enabled } : { id: entry.id };
      const result = await props.sdk.invoke(method, params) as { ok: boolean };
      if (!active()) return;
      if (result.ok !== true) throw new Error("Core did not confirm the change.");
      remove.set(null);
      await refreshAfterWrite();
    }, "extensions");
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

  void perform(refresh);

  return (
    <View class="flex-1 gap-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <Button onPress={props.onClose}><Text>Back to Overview</Text></Button>
        <Text class="text-lg font-semibold text-foreground">Extensions</Text>
        <Button disabled={pending()} onPress={() => void perform(refresh)}><Text>Refresh extensions</Text></Button>
      </View>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={notice()}>{(message) => <Text class="text-foreground">{message()}</Text>}</If>
      <If when={action()?.message}>{(message) => <Text class={action()?.phase === "failed" || action()?.phase === "unknown" ? "text-destructive" : "text-foreground"}>{message()}</Text>}</If>
      <If when={pending()}><Text class="text-muted-foreground">Working…</Text></If>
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
              <Button disabled={pending() || providerWritesPaused() || action()?.phase === "pending"} accessibilityLabel={`${status().enabled ? "Disable" : "Enable"} MCP Provider`}
                onPress={() => void updateProviderEnabled(!status().enabled)}>
                <Text>{status().enabled ? "Disable" : "Enable"} Provider</Text>
              </Button>
              <Button disabled={pending() || providerWritesPaused() || !status().enabled || action()?.phase === "pending"} accessibilityLabel="Start MCP Provider"
                onPress={() => void controlProvider("mcp_config.provider_start")}><Text>Start Provider</Text></Button>
              <Button disabled={pending() || providerWritesPaused() || action()?.phase === "pending"} accessibilityLabel="Stop MCP Provider"
                onPress={() => void controlProvider("mcp_config.provider_stop")}><Text>Stop Provider</Text></Button>
              <Button disabled={pending()} accessibilityLabel="Refresh MCP Provider status" onPress={() => void perform(refresh)}>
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
                    masked={field().secret?.sensitive ?? false} disabled={pending()}
                    onChange={({ value }) => values.set({ ...values(), [field().name]: value })} />
                </View>
              )}
            </List>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={pending()} onPress={closeReview}><Text>Cancel installation</Text></Button>
              <Button disabled={pending() || extensionWritesPaused()} onPress={install}><Text>{current().detail.disclosure.ack_required ? "Accept risk and install" : "Install extension"}</Text></Button>
            </View>
          </View>
        )}
      </If>
      <If when={!review()}>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={pending()} onPress={() => { showCatalog.set(false); remove.set(null); }}><Text>Installed extensions</Text></Button>
          <Button disabled={pending()} onPress={() => {
            remove.set(null);
            showCatalog.set(true);
            void perform(readCatalog);
          }}><Text>Browse catalog</Text></Button>
        </View>
        <If when={showCatalog()}>
          <View class="flex-row gap-2">
            <Input class="flex-1" accessibilityLabel="Search extension catalog" value={query()} onChange={({ value }) => query.set(value)} />
            <Button disabled={pending()} onPress={() => void perform(readCatalog)}><Text>Search</Text></Button>
          </View>
          <If when={catalogError()}>{(message) => <Text class="text-destructive">Extension catalog unavailable · {message()}</Text>}</If>
          <List each={catalog()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<Text class="text-muted-foreground">No catalog matches</Text>}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().kind}{entry().source_label ? ` · ${entry().source_label}` : ""}</Text>
                <If when={entry().description}>{(description) => <Text class="text-foreground">{description()}</Text>}</If>
                <If when={!entry().installed} else={<Text class="text-muted-foreground">Installed</Text>}>
                  <Button disabled={pending() || extensionWritesPaused()} accessibilityLabel={`Review extension ${entry().name}`} onPress={() => openReview(entry())}>
                    <Text>Review installation</Text>
                  </Button>
                </If>
              </View>
            )}
          </List>
        </If>
        <If when={!showCatalog()}>
          <List each={installed()} keyExtractor={entry => entry.id} class="flex-1"
            empty={<If when={!error() && !pending()}><Text class="text-muted-foreground">No installed extensions</Text></If>}>
            {(entry) => (
              <View class="gap-1 pb-3">
                <Text class="font-semibold text-foreground">{entry().name}</Text>
                <Text class="text-muted-foreground">{entry().enabled ? "Enabled" : "Disabled"}{entry().version ? ` · ${entry().version}` : ""}</Text>
                <If when={entry().update_available}><Text class="text-muted-foreground">Update available</Text></If>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={pending() || extensionWritesPaused()} accessibilityLabel={`${entry().enabled ? "Disable" : "Enable"} ${entry().name}`}
                    onPress={() => change(entry(), "extensions.toggle")}><Text>{entry().enabled ? "Disable" : "Enable"}</Text></Button>
                  <Button disabled={pending() || extensionWritesPaused()} accessibilityLabel={`Remove ${entry().name}`} onPress={() => remove.set(entry())}><Text>Remove</Text></Button>
                </View>
              </View>
            )}
          </List>
          <If when={remove()}>
            {(entry) => (
              <View class="gap-2">
                <Text class="text-foreground">Remove {entry().name}?</Text>
                <View class="flex-row gap-2">
                  <Button disabled={pending()} onPress={() => remove.set(null)}><Text>Cancel removal</Text></Button>
                  <Button disabled={pending() || extensionWritesPaused()} onPress={() => change(entry(), "extensions.uninstall")}><Text>Confirm removal</Text></Button>
                </View>
              </View>
            )}
          </If>
        </If>
      </If>
    </View>
  );
}
