import { signal } from "nsh";
import { RpcError, type PanelSdk } from "./sdk";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { createCapabilitySettings } from "./CapabilityActivation";

export type SkillScope = "system" | "tool" | "standalone" | "disabled";
export type SkillStatus = {
  id: string;
  name: string;
  description: string;
  source_label: string;
  scope: SkillScope;
  disabled: boolean;
  eligible: boolean;
  api_key_set?: boolean;
  install_options?: { id: string; label: string }[];
  [key: string]: unknown;
};
type CatalogResult = { skills: SkillStatus[]; catalog?: string; catalog_revision?: number | null };
type CatalogEvent = { scope?: string; detail?: { state?: string; catalog_revision?: number } };
type Change = { enabled: boolean } | { scope: SkillScope } | { api_key: string };
type Transaction = { id: number; connection: object };

export function createSkillSettings(sdk: PanelSdk) {
  const catalog = signal<string | null>(null);
  const skills = signal<SkillStatus[]>([]);
  const busy = signal(false);
  const issue = signal("");
  const manageable = () => sdk.active() && catalog() === "ready" && skills().length > 0;
  const activation = createCapabilitySettings(sdk, manageable, false);
  let disposed = false;
  let epoch = 0;
  let transaction: Transaction | null = null;
  let queuedRead: boolean | null = null;
  let eventPending: boolean | number = false;
  let coveredRevision: number | null = null;

  const active = () => !disposed && sdk.active();
  const current = (request: Transaction) => active() && transaction === request &&
    request.id === epoch && request.connection === sdk.connectionScope();

  function apply(result: CatalogResult) {
    if (!Array.isArray(result?.skills)) throw new Error("Invalid skill status");
    skills.set(result.skills);
    catalog.set(result.catalog ?? "ready");
    coveredRevision = catalog() === "ready" && Number.isSafeInteger(result.catalog_revision)
      ? result.catalog_revision! : null;
    if (manageable()) void activation.refresh();
  }

  function project(row: SkillStatus) {
    skills.set(skills().map((item) => item.id === row.id ? { ...item, ...row } : item));
  }

  async function performRead(request: Transaction, refresh: boolean) {
    try {
      const result = await sdk.invokeOnConnection(
        refresh ? "skills.refresh" : "skills.status",
        refresh ? { idempotency_key: newIdempotencyKey() } : {},
      ) as CatalogResult;
      if (!current(request)) return;
      apply(result);
      return result;
    } catch (error) {
      if (!current(request)) return;
      issue.set(error instanceof RpcError && error.code === -32000
        ? "Skills require administrator permission." : "Skill status is unavailable.");
      if (catalog() === null) catalog.set("error");
    }
  }

  function begin(clearIssue = true): Transaction | null {
    if (!active() || transaction) return null;
    const request = { id: ++epoch, connection: sdk.connectionScope() };
    transaction = request;
    busy.set(true);
    if (clearIssue) issue.set("");
    return request;
  }

  function release(request: Transaction) {
    if (transaction !== request || request.id !== epoch) return;
    transaction = null;
    busy.set(false);
    if (!active()) return;
    const nextRead = queuedRead;
    queuedRead = null;
    const nextEvent = eventPending === true ||
      (typeof eventPending === "number" && (coveredRevision === null || eventPending > coveredRevision));
    eventPending = false;
    // One authoritative read covers every passive event observed by this transaction.
    if (nextRead !== null) void read(nextRead);
    else if (nextEvent) void read(false);
  }

  async function read(refresh: boolean) {
    if (!active()) return;
    if (transaction) {
      queuedRead = queuedRead === null ? refresh : queuedRead || refresh;
      return;
    }
    const request = begin(refresh);
    if (!request) return;
    try {
      await performRead(request, refresh);
    } finally {
      release(request);
    }
  }

  function matchingReceipt(row: SkillStatus | undefined, skillId: string, change: Change): row is SkillStatus {
    if (row?.id !== skillId) return false;
    if ("scope" in change) return row.scope === change.scope;
    // Core accepts nonempty credential saves only; there is no clear operation.
    if ("api_key" in change) return change.api_key.trim().length > 0 && row.api_key_set === true;
    // Prompt scope (including "disabled") is independent of configured activation.
    return row.disabled === !change.enabled;
  }

  async function update(request: Transaction, skillId: string, change: Change) {
    const params = "enabled" in change ? { enabled: change.enabled }
      : "scope" in change ? { scope: change.scope } : { api_key: change.api_key };
    const result = await sdk.invokeOnConnection("skills.update", {
      skill_id: skillId, ...params, idempotency_key: newIdempotencyKey(),
    }) as { skill?: SkillStatus };
    if (!current(request)) return;
    if (matchingReceipt(result?.skill, skillId, change)) {
      project(result.skill);
      return;
    }
    // Read from Core after all events received so far. Later events retain their revisions.
    eventPending = false;
    const snapshot = await performRead(request, false);
    if (!current(request)) return;
    const confirmed = snapshot?.skills.find((row) => row.id === skillId);
    if (!matchingReceipt(confirmed, skillId, change)) {
      throw new Error("The Gateway did not confirm the requested skill setting.");
    }
  }

  async function mutate(skillId: string, change: Change) {
    const before = skills().find((item) => item.id === skillId);
    if (!before) return;
    if ("api_key" in change && !change.api_key.trim()) {
      issue.set("API key cannot be empty.");
      return;
    }
    const request = begin();
    if (!request) return;
    try {
      if ("enabled" in change) {
        const item = activation.items().find((entry) => entry.id === `skill:${skillId}`);
        if (item && !activation.unsupported()) {
          if (!item.editable) throw new Error("This skill has no editable activation setting.");
          const receipt = await activation.setWithReceipt(item, change.enabled);
          if (!current(request)) return;
          project({ ...before, disabled: !receipt.item.configured_enabled });
          return;
        } else if (!activation.unsupported()) {
          if (activation.loadError()) throw new Error(activation.loadError());
          throw new Error("This skill has no editable activation setting.");
        }
        await update(request, skillId, change);
      } else {
        await update(request, skillId, change);
      }
    } catch (error) {
      if (current(request)) issue.set(error instanceof Error ? error.message : String(error));
    } finally {
      release(request);
    }
  }

  async function manage(
    method: "skills.install" | "skills.remove" | "skills.install_dep",
    params: Record<string, string>,
  ) {
    const request = begin();
    if (!request) return;
    try {
      const result = await sdk.invokeOnConnection(method, {
        ...params, idempotency_key: newIdempotencyKey(),
      }) as { count?: number; ok?: boolean; result?: { success: boolean; message: string }; skill?: SkillStatus };
      if (!current(request)) return;
      if (method === "skills.install" && (!Number.isInteger(result?.count) || result.count! < 1)) {
        throw new Error("The Gateway did not confirm an installed skill.");
      }
      if (method === "skills.remove" && result?.ok !== true) {
        throw new Error("The Gateway did not confirm skill removal.");
      }
      if (method === "skills.install_dep" && result.result?.success !== true) {
        throw new Error(result.result?.message || "The Gateway did not confirm the dependency installation.");
      }
      if (method === "skills.install_dep" && result.skill?.id === params.skill_id) {
        project(result.skill);
      } else {
        // Membership, precedence, or an incomplete receipt requires one full snapshot.
        await performRead(request, method !== "skills.install_dep");
      }
    } catch (error) {
      if (current(request)) issue.set(error instanceof Error ? error.message : String(error));
    } finally {
      release(request);
    }
  }

  const off = sdk.on("tools.changed", ({ topic, data }) => {
    const event = data as CatalogEvent | null;
    if (topic !== "tools.changed" || event?.scope !== "skills" || event.detail?.state === "Starting") return;
    const revision = event.detail?.catalog_revision;
    const versioned = event.detail?.state === "Ready" && typeof revision === "number" && Number.isSafeInteger(revision);
    if (versioned && coveredRevision !== null && revision <= coveredRevision) return;
    if (!transaction) {
      if (event.detail?.state || catalog() === "ready") void read(false);
    } else if (!versioned) {
      eventPending = true;
    } else if (eventPending !== true) {
      eventPending = Math.max(eventPending || 0, revision);
    }
  });
  const offStale = sdk.on("connection.stale", () => {
    // A passive status read is safe in every catalog state and is required to
    // establish the replacement connection before any activation list read.
    if (!active()) return;
    coveredRevision = null;
    if (transaction) {
      queuedRead = queuedRead === null ? false : queuedRead;
      eventPending = false;
    } else {
      void read(false);
    }
  });
  const offInvalid = sdk.onInvalidate(() => {
    ++epoch;
    transaction = null;
    queuedRead = null;
    eventPending = false;
    coveredRevision = null;
    busy.set(false);
  });
  void read(false);

  return {
    catalog, skills, busy, issue, activation,
    refresh: () => read(true),
    setEnabled: (skill: SkillStatus, enabled: boolean) => mutate(skill.id, { enabled }),
    setScope: (id: string, scope: SkillScope) => mutate(id, { scope }),
    saveApiKey: (id: string, apiKey: string) => mutate(id, { api_key: apiKey }),
    install: (source: string) => manage("skills.install", { url: source }),
    installDependency: (id: string, specId: string) => manage("skills.install_dep", { skill_id: id, spec_id: specId }),
    remove: (id: string) => manage("skills.remove", { skill_id: id }),
    dispose: () => {
      disposed = true;
      ++epoch;
      transaction = null;
      queuedRead = null;
      eventPending = false;
      busy.set(false);
      off();
      offStale();
      offInvalid();
    },
  };
}

export type SkillSettingsModel = ReturnType<typeof createSkillSettings>;
