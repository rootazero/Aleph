import { cleanup, signal } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

export type Plugin = {
  name: string;
  selector?: string;
  scope_kind?: string;
  version: string;
  description?: string;
  enabled: boolean;
  origin: string;
  status: string;
  status_detail?: string;
  import_diagnostics?: { message: string }[];
  usage?: { calls?: number | null; last_used_at?: string | null };
};

export type Marketplace = {
  name: string;
  source: string;
  type?: string;
  removable?: boolean;
  unremovable_reason?: string;
};

export type Offer = {
  marketplace: string;
  name: string;
  version: string;
  description: string;
  installable: boolean;
  unavailable_reason?: string;
};

type Browse = { plugins: Offer[]; problems: { marketplace: string; reason: string }[] };
type Target = { name: string; selector?: string };

export type PluginOperation =
  | { kind: "install"; source: string }
  | { kind: "installOffer"; name: string; marketplace: string }
  | { kind: "update"; target: Target & { marketplace?: string } }
  | { kind: "uninstall"; target: Target }
  | { kind: "legacyActivation"; target: Target; enabled: boolean }
  | { kind: "addMarket"; source: string }
  | { kind: "removeMarket"; name: string }
  | { kind: "syncMarket"; name?: string };

type Receipt = {
  ok?: boolean;
  name?: string;
  source?: string;
  updated?: boolean;
  runtimeError?: string | null;
  warnings?: string[];
  selector?: string;
  plugin?: Plugin;
};

export type PluginWriteResult =
  | { kind: "ignored" }
  | { kind: "unknown" }
  | { kind: "rejected"; error: string }
  | { kind: "confirmed"; receipt: Receipt; syncError?: string; refreshIssue?: "read" | "selector" };

type ResourceKey = "plugins" | "markets" | "catalog" | "capabilities";

const errorText = (error: unknown) => error instanceof Error ? error.message : String(error);
const unknownWrite = (error: unknown) => !(error instanceof RpcError) || error.code === HOST_UNAVAILABLE;
export const offerKey = (offer: { marketplace: string; name: string }) => JSON.stringify([offer.marketplace, offer.name]);

function inventory<T>(read: () => Promise<T>, active: () => boolean) {
  const data = signal<T | null>(null);
  const error = signal("");
  const reading = signal(false);
  let revision = 0;

  const refresh = async () => {
    if (!active()) return false;
    const request = ++revision;
    reading.set(true);
    try {
      const value = await read();
      if (!active() || request !== revision) return false;
      data.set(value);
      error.set("");
      return true;
    } catch (failure) {
      if (active() && request === revision) error.set(errorText(failure));
      return false;
    } finally {
      if (active() && request === revision) reading.set(false);
    }
  };
  return { data, error, reading, refresh };
}

function command(operation: PluginOperation): [string, Record<string, unknown>, ResourceKey[]] {
  switch (operation.kind) {
    case "install": return ["plugin.install", { source: operation.source }, ["plugins"]];
    case "installOffer": return ["plugin.marketplace.install", { name: operation.name, marketplace: operation.marketplace }, ["plugins"]];
    case "update": return ["plugin.update", operation.target, ["plugins"]];
    case "uninstall": return ["plugins.uninstall", operation.target, ["plugins"]];
    case "legacyActivation": return [operation.enabled ? "plugins.enable" : "plugins.disable", operation.target, ["plugins"]];
    case "addMarket": return ["plugin.marketplace.add", { source: operation.source }, ["markets", "catalog"]];
    case "removeMarket": return ["plugin.marketplace.remove", { name: operation.name }, ["markets", "catalog"]];
    case "syncMarket": return ["plugin.marketplace.update", operation.name ? { name: operation.name } : {}, ["catalog"]];
  }
}

export function createGatewayPluginSettings(sdk: PanelSdk, refreshCapabilities?: () => Promise<boolean>) {
  const writing = signal(false);
  const recovery = signal<ResourceKey[]>([]);
  const query = signal("");
  const savedMarkets = signal<Marketplace[]>([]);
  const installedOffers = signal<Record<string, { selector: string; marketplace: string }>>({});
  const marketplaceFor = (selector?: string) => selector
    ? Object.values(installedOffers()).find(offer => offer.selector === selector)?.marketplace
    : undefined;
  let mounted = true;
  const active = () => mounted && sdk.active();
  cleanup(() => { mounted = false; });

  const plugins = inventory(async () => (await sdk.invoke("plugins.list") as { plugins: Plugin[] }).plugins, active);
  const markets = inventory(async () => (await sdk.invoke("plugin.marketplace.list") as { marketplaces: Marketplace[] }).marketplaces, active);
  const catalog = inventory(() => sdk.invoke("plugin.marketplace.browse", { query: query() }) as Promise<Browse>, active);
  let requested: { query: string; result: Promise<boolean> } | undefined;
  let catalogViewed = false;

  async function readMarkets() {
    const ok = await markets.refresh();
    if (ok) {
      const names = new Set(markets.data()?.map((row) => row.name));
      savedMarkets.set(savedMarkets().filter((row) => !names.has(row.name)));
    }
    return ok;
  }

  function search(value: string, fresh = false) {
    const next = value.trim();
    catalogViewed = true;
    if (!fresh && requested?.query === next) return requested.result;
    query.set(next);
    const result = catalog.refresh();
    requested = { query: next, result };
    void result.then(() => { if (requested?.result === result) requested = undefined; });
    return result;
  }

  function read(key: ResourceKey, fresh = false) {
    switch (key) {
      case "plugins": return plugins.refresh();
      case "markets": return readMarkets();
      case "catalog": return search(query(), fresh);
      case "capabilities": return refreshCapabilities?.() ?? Promise.resolve(true);
    }
  }

  async function refresh(includeCapabilities = true) {
    const waiting = recovery();
    const keys: ResourceKey[] = ["plugins", "markets"];
    if (catalogViewed || waiting.includes("catalog")) keys.push("catalog");
    if (includeCapabilities && refreshCapabilities) keys.push("capabilities");
    const results = await Promise.all(keys.map((key) => read(key, waiting.includes(key))));
    if (active() && recovery() === waiting) recovery.set(waiting.filter((key) => !results[keys.indexOf(key)]));
  }

  async function invoke(method: string, params: Record<string, unknown>) {
    return await sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() }) as Receipt;
  }

  async function withWrite<T>(run: () => Promise<T>): Promise<T | undefined> {
    if (!active() || writing() || recovery().length) return;
    writing.set(true);
    try {
      return await run();
    } finally {
      if (active()) writing.set(false);
    }
  }

  async function reconcileActivation(unknown: boolean) {
    if (!active()) return;
    if (unknown) {
      recovery.set(["plugins", "capabilities"]);
    } else if (!(await plugins.refresh()) && active()) {
      recovery.set(["plugins"]);
    }
  }

  async function write(operation: PluginOperation): Promise<PluginWriteResult> {
    return (await withWrite<PluginWriteResult>(async () => {
      const [method, params, affected] = command(operation);
      let receipt: Receipt;
      try {
        receipt = await invoke(method, params);
      } catch (error) {
        if (!active()) return { kind: "ignored" };
        if (!unknownWrite(error)) return { kind: "rejected", error: errorText(error) };
        if (operation.kind === "install" || operation.kind === "installOffer" || operation.kind === "uninstall") {
          installedOffers.set({});
        }
        recovery.set(affected);
        return { kind: "unknown" };
      }
      if (!active()) return { kind: "ignored" };

      const installing = operation.kind === "install" || operation.kind === "installOffer";
      const selector = receipt.plugin?.selector ?? receipt.selector;
      if (receipt.ok !== true && !(installing && selector && receipt.ok !== false)) {
        return { kind: "rejected", error: "Core did not confirm the change." };
      }

      let syncError: string | undefined;
      if (operation.kind === "removeMarket") {
        savedMarkets.set(savedMarkets().filter((row) => row.name !== operation.name));
      }
      if (operation.kind === "addMarket") {
        if (!receipt.name) {
          syncError = "Core did not return the registered marketplace name.";
        } else {
          const name = receipt.name;
          savedMarkets.set([...savedMarkets().filter((row) => row.name !== name), { name, source: receipt.source ?? operation.source }]);
          try {
            if ((await invoke("plugin.marketplace.update", { name })).ok !== true) {
              syncError = "Core did not confirm marketplace sync.";
            }
          } catch (error) {
            syncError = errorText(error);
          }
        }
      }
      if (!active()) return { kind: "ignored" };

      const keys = affected.filter((key) => key !== "catalog" || catalogViewed);
      const replaced = installing ? selector : operation.kind === "uninstall" ? operation.target.selector : undefined;
      if (replaced) {
        const remaining = Object.fromEntries(Object.entries(installedOffers()).filter(([, offer]) => offer.selector !== replaced));
        if (operation.kind === "installOffer") {
          remaining[offerKey(operation)] = { selector: replaced, marketplace: operation.marketplace };
        }
        installedOffers.set(remaining);
      }
      const results = await Promise.all([
        ...keys.map((key) => read(key, true)),
        ...(affected.includes("plugins") && refreshCapabilities ? [refreshCapabilities()] : []),
      ]);
      if (!active()) return { kind: "ignored" };
      const missed = keys.filter((_, index) => !results[index]);
      if (installing && (missed.includes("plugins") || !selector || !plugins.data()?.some((plugin) => plugin.selector === selector))) {
        recovery.set(["plugins"]);
        return { kind: "confirmed", receipt, refreshIssue: "selector" };
      }
      if (missed.length) {
        recovery.set(missed);
        return { kind: "confirmed", receipt, syncError, refreshIssue: "read" };
      }
      return { kind: "confirmed", receipt, syncError };
    })) ?? { kind: "ignored" };
  }

  return { plugins, markets, catalog, writing, recovery, active, savedMarkets, installedOffers, marketplaceFor, refresh, search, write, withWrite, reconcileActivation };
}

export type GatewayPluginSettings = ReturnType<typeof createGatewayPluginSettings>;
