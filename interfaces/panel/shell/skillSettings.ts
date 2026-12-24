import { type MessageRef, type Translator, MessageError, messageSignal } from "../i18n";
import { signal } from "nsh";
import { RpcError, type PanelSdk } from "./sdk";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { createCapabilitySettings } from "./CapabilityActivation";
import { capabilityReceiptMessage, capabilityRevisionConflict } from "./capabilitySettings";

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
  primary_env?: string | null;
  emoji?: string | null;
  homepage?: string | null;
  source?: { type: string };
  user_invocable?: boolean;
  missing?: Partial<Record<"bins" | "env" | "config" | "os", string[]>>;
  install_options?: { id: string; label: string; bins?: string[] }[];
};

export const skillTabs = ["all", "ready", "setup", "disabled"] as const;
export type SkillTab = typeof skillTabs[number];
export type SkillReadiness = Exclude<SkillTab, "all">;
export const skillRequirements = ["bins", "env", "config", "os"] as const;
const sourceOrder = ["Official", "Aleph", "Agents", "Claude", "Workspace"];

export function projectSkills(skills: readonly SkillStatus[]) {
  const counts = { all: skills.length, ready: 0, setup: 0, disabled: 0 };
  const byId = new Map<string, SkillReadiness>();
  const bySource = new Map<string, { skill: SkillStatus; readiness: SkillReadiness }[]>();
  for (const skill of skills) {
    const readiness = skill.disabled ? "disabled"
      : !skill.eligible || skillRequirements.some((key) => skill.missing?.[key]?.length) ? "setup"
      : "ready";
    counts[readiness] += 1;
    byId.set(skill.id, readiness);
    const rows = bySource.get(skill.source_label);
    if (rows) rows.push({ skill, readiness });
    else bySource.set(skill.source_label, [{ skill, readiness }]);
  }
  function rank(source: string) {
    const index = sourceOrder.indexOf(source);
    if (index >= 0) return index;
    return source.startsWith("Plugin: ") ? sourceOrder.length : sourceOrder.length + 1;
  }
  const groups = Array.from(bySource, ([source, rows]) => ({ source, rows }));
  groups.sort((left, right) => rank(left.source) - rank(right.source) || left.source.localeCompare(right.source));
  return { counts, groups, byId };
}
type CatalogResult = { skills: SkillStatus[]; catalog?: string; catalog_revision?: number | null };
type CatalogEvent = { scope?: string; detail?: { state?: string; catalog_revision?: number } };
type Change = { enabled: boolean } | { scope: SkillScope } | { api_key: string };
type Transaction = { id: number; connection: object };

export function createSkillSettings(sdk: PanelSdk, t: Translator) {
  const catalog = signal<string | null>(null);
  const skills = signal<SkillStatus[]>([]);
  const busy = signal(false);
  const issue = messageSignal(t);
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
        ? { key: "extensions.panel.skills_require_administrator_permission", args: undefined } : { key: "extensions.panel.skill_status_is_unavailable", args: undefined });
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
    if (!current(request)) return false;
    if (matchingReceipt(result?.skill, skillId, change)) {
      project(result.skill);
      return true;
    }
    // Read from Core after all events received so far. Later events retain their revisions.
    eventPending = false;
    const snapshot = await performRead(request, false);
    if (!current(request)) return false;
    const confirmed = snapshot?.skills.find((row) => row.id === skillId);
    if (!matchingReceipt(confirmed, skillId, change)) {
      throw new MessageError(t, { key: "extensions.panel.the_gateway_did_not_confirm_the_requested_skill_setting", args: undefined });
    }
    return true;
  }

  async function mutate(skillId: string, change: Change) {
    const before = skills().find((item) => item.id === skillId);
    if (!before) return false;
    if ("api_key" in change && !change.api_key.trim()) {
      issue.set({ key: "extensions.panel.api_key_cannot_be_empty", args: undefined });
      return false;
    }
    const request = begin();
    if (!request) return false;
    try {
      if ("enabled" in change) {
        const item = activation.items().find((entry) => entry.id === `skill:${skillId}`);
        if (item && !activation.unsupported()) {
          if (!item.editable) throw new MessageError(t, { key: "extensions.panel.this_skill_has_no_editable_activation_setting", args: undefined });
          const result = await activation.set(item, change.enabled);
          if (!current(request) || result.kind === "ignored") return false;
          if (result.kind !== "confirmed") {
            issue.set(result.error);
            return false;
          }
          const { receipt } = result;
          project({ ...before, disabled: !receipt.item.configured_enabled });
          if (receipt.outcome === "apply_failed" || receipt.outcome === "restart_required") {
            issue.set(capabilityReceiptMessage(receipt));
            return false;
          }
          return true;
        }
        if (!activation.unsupported()) {
          if (activation.loadError()) throw new Error(activation.loadError());
          throw new MessageError(t, { key: "extensions.panel.this_skill_has_no_editable_activation_setting", args: undefined });
        }
      }
      return await update(request, skillId, change);
    } catch (error) {
      if (current(request)) {
        const message: MessageRef | string = capabilityRevisionConflict(error)
          ? { key: "extensions.panel.this_setting_changed_review_its_current_value_and_try", args: undefined }
          : error instanceof Error ? error.message : String(error);
        issue.set(typeof message !== "string" ? message : error instanceof MessageError ? error.ref : "api_key" in change ? message.replaceAll(change.api_key, "[redacted]") : message);
      }
      return false;
    } finally {
      release(request);
    }
  }

  async function manage(
    method: "skills.install" | "skills.remove" | "skills.install_dep",
    params: Record<string, string>,
  ) {
    const request = begin();
    if (!request) return false;
    try {
      const result = await sdk.invokeOnConnection(method, {
        ...params, idempotency_key: newIdempotencyKey(),
      }) as { count?: number; ok?: boolean; result?: { success: boolean; message: string }; skill?: SkillStatus };
      if (!current(request)) return false;
      if (method === "skills.install" && (!Number.isInteger(result?.count) || result.count! < 1)) {
        throw new MessageError(t, { key: "extensions.panel.the_gateway_did_not_confirm_an_installed_skill", args: undefined });
      }
      if (method === "skills.remove" && result?.ok !== true) {
        throw new MessageError(t, { key: "extensions.panel.the_gateway_did_not_confirm_skill_removal", args: undefined });
      }
      if (method === "skills.install_dep" && result.result?.success !== true) {
        throw result.result?.message ? new Error(result.result.message) : new MessageError(t, { key: "extensions.panel.the_gateway_did_not_confirm_the_dependency_installation", args: undefined });
      }
      if (method === "skills.install_dep" && result.skill?.id === params.skill_id) {
        project(result.skill);
      } else {
        // Membership, precedence, or an incomplete receipt requires one full snapshot.
        return Boolean(await performRead(request, method !== "skills.install_dep"));
      }
      return true;
    } catch (error) {
      if (current(request)) issue.set(error instanceof MessageError ? error.ref : error instanceof Error ? error.message : String(error));
      return false;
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
