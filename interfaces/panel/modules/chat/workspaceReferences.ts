import type { Change } from "./Diff";
import type { CellRange, EvidenceRange, ParagraphRange, TimeRange } from "./workspaceSelection";
import { signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { outputReader } from "./output";
import type { ResourceKey } from "./Workbench";
import { validApplicationId, validApplicationInstance, validApplicationRevision } from "./ApplicationView";
import { isRevision } from "./workspaceReads";

export type ApplicationRef = { type: "application"; key: ResourceKey & { kind: "application" }; revision: string };
export type ResultRef = ApplicationRef | { type: "object"; key: ResourceKey; revision?: string } |
  { type: "evidence"; session: string; run: string; message: string; call: string };
export type ObjectRef = Extract<ResultRef, { type: "object" }>;
export type EvidenceRef = Extract<ResultRef, { type: "evidence" }>;
export type EvidenceOwner = Omit<EvidenceRef, "type">;
export type EvidenceChange = { owner: EvidenceOwner; versions: { before: string; after: string }; change: Change };
export type Source = { key: string; run_id: string; tool_call_id: string };
export type ResultLink = { ref: ObjectRef | ApplicationRef; instance?: string; current?(): boolean };
export type ResultActions = {
  review?(key: string): { open(): void; failed: boolean; changed: boolean } | null;
  answerSheets?: import("./AnswerSheets").AnswerSheets;
  history(run: string): string[];
  restore(run: string, call: string): void;
  links(run: string, call?: string): ResultLink[];
  open(link: ResultLink): void;
  evidence(row: Source): void;
  available(): boolean;
};

export function referenceState(ref: ResultRef, current: string | null): "missing" | "evidence" | "current" | "changed" {
  if (ref.type === "evidence") return "evidence";
  if (current === null) return "missing";
  return ref.revision !== undefined && ref.revision !== current ? "changed" : "current";
}

export function appendFeedback(draft: string, note: string): string {
  return draft && note ? `${draft}\n${note}` : draft || note;
}

function validId(id: unknown): id is string {
  return typeof id === "string" && !!id.trim() && !/\*\*\*REDACTED\*\*\*|\[REDACTED\]/i.test(id);
}

// Match the address syntax of safe_tool_address. Core owns secret masking and authorization.
function validToolAddress(id: unknown): boolean {
  return validId(id) && id.length <= 256 && !/[^A-Za-z0-9_:.-]/.test(id);
}

export function completeOwner(owner?: EvidenceOwner): owner is EvidenceOwner {
  return !!owner && validId(owner.session) && validId(owner.message) && validToolAddress(owner.run) && validToolAddress(owner.call);
}

export function evidenceLines(ref: EvidenceOwner, changes: readonly EvidenceChange[], path: string): EvidenceChange | null {
  if (!completeOwner(ref) || !path.trim()) return null;
  const matches = changes.filter(({ owner, change }) => owner.session === ref.session && owner.run === ref.run &&
    owner.message === ref.message && owner.call === ref.call && change.path === path);
  return matches.length === 1 ? matches[0] : null;
}

export function evidenceRow<T extends Source>(ref: EvidenceRef, session: string | null, rows: T[]): T | null {
  if (ref?.type !== "evidence" || !completeOwner(ref) || session !== ref.session || !Array.isArray(rows)) return null;
  const candidates = rows.filter(row => row?.run_id === ref.run && row.key === ref.message && row.tool_call_id === ref.call);
  return candidates.length === 1 ? candidates[0] : null;
}

type ApplicationAccess = { grant: string; instance: string };
export function applicationReceipt(session: string, tool: string, run: string, call: unknown, output: unknown,
  access: ApplicationAccess | null, current: () => ApplicationAccess | null) {
  if (!access || tool !== "workspace_document" || !validToolAddress(run) || !validToolAddress(call)) return null;
  if (typeof output === "string") {
    try { output = JSON.parse(output); } catch { return null; }
  }
  if (!output || typeof output !== "object" || Array.isArray(output) || Object.keys(output).length !== 4) return null;
  const { key, revision, request_id, session_instance } = output as Record<string, unknown>;
  if (!key || typeof key !== "object" || Array.isArray(key) || Object.keys(key).length !== 3 ||
      !validApplicationId(request_id) || !validApplicationRevision(revision) || !validId(session_instance) ||
      !validApplicationInstance(session_instance) || session_instance !== access.instance) return null;
  const { kind, id, session: owner } = key as Record<string, unknown>;
  if (owner !== session || kind !== "application" || !validApplicationId(id)) return null;
  const ref: ApplicationRef = { type: "application", key: { session, kind, id }, revision };
  return { ref, instance: session_instance, requestId: request_id, current: () => {
    const active = current();
    return active?.grant === access.grant && active.instance === session_instance;
  } };
}

// Only successful Core trace payloads reach this decoder. Message text and display names are never inputs.
export function toolObjects(session: string, tool: string, output: unknown): ObjectRef[] {
  if (!session || (tool !== "canvas" && tool !== "workspace_document")) return [];
  if (typeof output === "string") {
    try { output = JSON.parse(output); } catch { return []; }
  }
  if (!output || typeof output !== "object") return [];
  if (tool === "canvas") {
    const { action, canvas_id, revision } = output as { action?: string; canvas_id?: string; revision?: number };
    if (!action || !["create", "apply", "insert_image", "insert_html"].includes(action) || !validId(canvas_id)) return [];
    const ref: ObjectRef = { type: "object", key: { kind: "canvas", id: canvas_id, session } };
    if (revision !== undefined && Number.isSafeInteger(revision) && revision >= 0) ref.revision = String(revision);
    return [ref];
  }
  const document = output as { key?: ResourceKey; revision?: string };
  const keys: ResourceKey[] = Array.isArray(output) ? output : document.key ? [document.key] : [];
  return keys.flatMap(key => {
    if (key?.session !== session || !validId(key.id) ||
        !["sheet", "document", "surface", "simulation", "design_draft"].includes(key.kind)) return [];
    const ref: ObjectRef = { type: "object", key: { session, kind: key.kind, id: key.id } };
    if (isRevision(document.revision)) ref.revision = document.revision;
    return [ref];
  });
}

export function sameResource(a: ResourceKey | undefined, b: ResourceKey) {
  return a?.session === b.session && a.kind === b.kind && a.id === b.id;
}

export type LineRange = {
  type: "lines"; reference: string; owner: EvidenceOwner; path: string;
  side: "before" | "after"; version: string; start: number; end: number;
};
export type SelectionRef = {
  key: ResourceKey;
  revision: string;
  selection: CellRange | LineRange | ParagraphRange | TimeRange | EvidenceRange | { shape_id: string };
};
export type SelectionFeedback = { ref: SelectionRef; instance?: string; summary: string; note: string };

export type HistoryResult = {
  message_id?: string;
  tool_call?: { run_id: string; call_id: string; name: string; status: string; delivery_missing: boolean; observed_through: number };
};

// History contains addresses, not outputs. Read one complete, authorized page only on an explicit click.
export function createHistoryResults(sdk: PanelSdk, session: () => string | null, scope: () => object | null,
  open: (value: ResultLink) => void, missing: () => void, navigation: () => number,
  applicationAccess: () => ApplicationAccess | null = () => null, historyInstance: () => string | undefined = () => undefined,
  blockedLive: (run: string, call: string) => boolean = () => false) {
  type Record = NonNullable<HistoryResult["tool_call"]>;
  const records = signal(new Map<string, Record>());
  // Keep a rejection for exactly as long as its history window, independent of live cache eviction.
  const address = (run: string, call: string) => JSON.stringify([run, call]);
  const blocked = new Set<string>();
  // Only confirmed conflicts need to bridge a late history delivery beyond the live cache.
  const pending = new Map<string, string>();
  const blockedRuns = new Set<string>();
  let saturated = false;
  const rejected = (run: string, call: string) => saturated || blockedRuns.has(run) || blocked.has(address(run, call));
  // Losing an exact address must widen the rejection, never reopen a conflicting call.
  function retireOldestRun(limit: number) {
    const oldest = pending.values().next().value!;
    if (blockedRuns.size >= limit) {
      saturated = true;
      pending.clear();
    } else {
      blockedRuns.add(oldest);
      for (const [id, run] of pending) if (run === oldest) pending.delete(id);
    }
    records.set(new Map(records()));
  }
  function block(run: string, call: string, pendingLimit = 0) {
    const id = address(run, call);
    if (rejected(run, call)) return;
    if (!forRun(run).some(row => row.call_id === call)) {
      if (pendingLimit > 0 && !pending.has(id)) {
        if (pending.size >= pendingLimit) retireOldestRun(pendingLimit);
        if (!rejected(run, call)) pending.set(id, run);
      }
      return;
    }
    blocked.add(id);
    records.set(new Map(records()));
  }
  let request = 0;
  function add(messages: HistoryResult[]) {
    const next = new Map(records());
    for (const { message_id, tool_call } of messages) {
      // Keep other tools for collision detection, but never offer them as workspace actions.
      if (!message_id || !tool_call?.call_id || !tool_call.run_id) continue;
      const id = address(tool_call.run_id, tool_call.call_id);
      if (!rejected(tool_call.run_id, tool_call.call_id) && (pending.delete(id) || blockedLive(tool_call.run_id, tool_call.call_id))) blocked.add(id);
      const previous = next.get(message_id);
      if (!previous || previous.observed_through < tool_call.observed_through) next.set(message_id, tool_call);
    }
    records.set(next);
  }
  const forRun = (run: string) => [...records().values()].filter(record => record.run_id === run);
  const supported = (row: Record) => row.name === "workspace_document" || row.name === "canvas";
  async function restore(run: string, call: string) {
    const key = session(), origin = scope(), version = navigation(), token = ++request;
    // Core can stamp both request and delivery with the same authorized call snapshot.
    const matches = () => forRun(run).filter(row => row.call_id === call);
    const record = matches()[0];
    const unique = () => {
      const rows = matches();
      return !rejected(run, call) && rows.includes(record) && rows.every(row => row.name === record.name && row.status === record.status &&
        row.delivery_missing === record.delivery_missing && row.observed_through === record.observed_through);
    };
    if (!key || !origin || !record || !supported(record) || !unique() || record.status !== "succeeded" || record.delivery_missing !== false) return missing();
    const current = () => sdk.active() && token === request && version === navigation() && origin === scope() && session() === key && unique();
    const reader = outputReader(sdk, session, current);
    try {
      const access = applicationAccess(), original = historyInstance() ?? access?.instance;
      const list = () => sdk.invokeOnConnection("workbench.list", { session: key, presentation: "editor" }) as
        Promise<{ keys: ResourceKey[]; session_instance: string }>;
      // Legacy history has no instance. Bind its directory before yielding to the output read.
      const document = record.name === "workspace_document";
      const legacy = document && !original ? await list() : undefined;
      if (!current()) return;
      if (document && !original && !legacy?.session_instance) return missing();
      await reader.load({ run_id: run, tool_call_id: call });
      if (!current()) return;
      const state = reader.state();
      if (state.error || state.expired || state.limited || state.total !== state.next) return missing();
      const application = applicationReceipt(key, record.name, run, call, state.text, access, applicationAccess);
      if (application) {
        if ((original && application.instance !== original) || !application.current()) return missing();
        return open({ ref: application.ref, instance: application.instance, current: () => token === request && unique() && application.current() });
      }
      const objects = toolObjects(key, record.name, state.text);
      if (objects.length !== 1) return missing();
      const ref = objects[0];
      const directory = document && original ? await list() : legacy;
      if (!current()) return;
      if (document && (!directory?.session_instance || (original && directory.session_instance !== original) ||
          !directory.keys.some(item => sameResource(item, ref.key)))) return missing();
      open({ ref, instance: directory?.session_instance });
    } catch { if (current()) missing(); }
  }
  function clear() {
    ++request;
    pending.clear();
    blocked.clear();
    blockedRuns.clear();
    saturated = false;
    records.set(new Map());
  }
  return { add, block, restore, clear,
    calls: (run: string) => [...new Set(forRun(run).filter(row => supported(row) && !rejected(run, row.call_id)).map(row => row.call_id))] };
}
