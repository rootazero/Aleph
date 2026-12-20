import { signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

export type ResourceKey = { session: string; kind: "sheet"; id: string };
export type Grid = { kind: "sheet"; rows: string[]; columns: string[]; cells: Record<string, Record<string, string>> };
export type Document = { key: ResourceKey; revision: string; body: Grid };
export type Op = { op: "set_cell"; row_id: string; column_id: string; text: string };
export type Receipt = { key: ResourceKey; request_id: string; revision: string };
type Presentation = { session_instance?: string; document: Document; can_edit: boolean; preview_html?: string };
type Change = { forward: Op[]; inverse: Op[] };
type Pending = { edit: { key: ResourceKey; request_id: string; base_revision: string; ops: Op[] };
  change: Change; direction: "edit" | "undo" | "redo" };
// Only confirmed local input survives a remount. Authority always comes from a new read.
export type SheetMemory = {
  creation?: { session_instance: string; request_id: string; document: Document };
  instance?: string; rejected?: boolean; pending?: Pending; staged: Op[]; base?: string;
  selected?: [string, string]; selectionRevision?: string; owner?: object;
};
export type Draft = ReturnType<typeof createDraft>;
export function sameKey(a: ResourceKey | undefined, b: ResourceKey) {
  return a?.kind === b.kind && a.id === b.id && a.session === b.session;
}
export function sheetAvailable(sdk: PanelSdk, session: string) {
  const state = sdk.connection();
  return sdk.active() && state.state === "connected" && !!state.subject && state.workspace_v1 === true &&
    sdk.workspaceViews().some(view => view.id === "sheet" && view.status === "enabled" && (!view.room || view.room.sessionKey === session));
}
export function sheetPermission(sdk: PanelSdk, session: string, method: "workbench.apply" | "workbench.create") {
  return sheetAvailable(sdk, session) && sdk.workspaceViews().some(view => view.id === "sheet" && view.permissions?.includes(method));
}
export async function readSheet(sdk: PanelSdk, key: ResourceKey, presentation: "editor" | "preview") {
  if (!sheetAvailable(sdk, key.session)) throw new Error("Sheet unavailable");
  const result = await sdk.invokeOnConnection("workbench.get", { key, presentation }) as Presentation;
  const doc = result?.document;
  if (!sameKey(doc?.key, key) || doc.body?.kind !== "sheet" || typeof doc.revision !== "string" || !/^[1-9]\d*$/.test(doc.revision)) throw new Error("Invalid sheet");
  return result;
}
export function createDraft(sdk: PanelSdk, key: ResourceKey) {
  const { endpoint, subject } = sdk.connection();
  const generation = sdk.workspaceGeneration();
  const memory: SheetMemory = sdk.sheetMemory?.(key.session, key.id) ?? { staged: [] };
  const owner = memory.owner = {};
  const current = () => memory.owner === owner && sdk.connection().endpoint === endpoint && sdk.connection().subject === subject &&
    sdk.workspaceGeneration() === generation && sheetAvailable(sdk, key.session);
  const document = signal<Document | null>(null);
  const editable = signal(false);
  let instance: string | undefined;
  const status = signal<"loading" | "saved" | "saving" | "unknown" | "conflict" | "denied" | "replaced" | "rejected">("loading");
  const undo = signal<Change[]>([]);
  const redo = signal<Change[]>([]);
  const selected = signal(memory.selected);
  const writable = () => current() && sheetPermission(sdk, key.session, "workbench.apply") && editable() && (status() === "saved" || status() === "saving" || status() === "rejected");
  function text(row: string, column: string) {
    const doc = document();
    if (status() === "replaced") return doc?.body.cells[row]?.[column] ?? "";
    const pending = [...(memory.pending?.edit.ops ?? []), ...memory.staged].reverse().find(o => o.row_id === row && o.column_id === column);
    return pending?.text ?? doc?.body.cells[row]?.[column] ?? "";
  }
  function stage(ops: Op[], base = document()?.revision) {
    if (!writable()) return;
    for (const op of ops) {
      if (op.text === text(op.row_id, op.column_id)) continue;
      if (memory.rejected) {
        // Only an explicit correction starts a new request for rejected text.
        memory.staged = [...(memory.pending?.edit.ops ?? []), ...memory.staged];
        memory.pending = undefined;
        memory.rejected = false;
      }
      memory.base ??= base;
      memory.staged = memory.staged.filter(o => o.row_id !== op.row_id || o.column_id !== op.column_id);
      memory.staged.push({ ...op });
      status.set("saving");
    }
  }
  function forgetHistory() { undo.set([]); redo.set([]); }
  function clearLocal() {
    memory.pending = undefined; memory.staged = []; memory.base = undefined; memory.rejected = false;
    memory.selected = undefined; memory.selectionRevision = undefined; selected.set(undefined);
    forgetHistory();
  }
  function failure(error: unknown) {
    if (!current()) return;
    if ([-32008, -32009, -32601].includes((error as {code?: number})?.code ?? 0)) {
      clearLocal(); document.set(null); editable.set(false); status.set("denied");
    } else status.set("unknown");
  }
  async function refresh(receipt?: Receipt) {
    const next = await readSheet(sdk, key, "editor");
    if (!current()) return;
    const revision = next.document.revision;
    instance = typeof next.session_instance === "string" && next.session_instance.trim() ? next.session_instance : undefined;
    const dirty = !!memory.pending || !!memory.staged.length;
    const allowed = next.can_edit === true && sheetPermission(sdk, key.session, "workbench.apply");
    if (!allowed) clearLocal();
    if (!instance || memory.instance !== instance) {
      forgetHistory();
      memory.selected = undefined; memory.selectionRevision = undefined; selected.set(undefined);
      if (dirty && allowed) {
        editable.set(false); document.set(next.document); status.set("replaced");
        return;
      }
      memory.instance = instance;
    }
    if (receipt && revision === receipt.revision && memory.pending) {
      const { change, direction } = memory.pending;
      if (direction === "undo") {
        undo.set(undo().slice(0, -1)); redo.set([...redo(), change]);
      } else {
        undo.set([...undo(), change]); redo.set(direction === "redo" ? redo().slice(0, -1) : []);
      }
      if (memory.selectionRevision === memory.pending.edit.base_revision) memory.selectionRevision = revision;
    } else if (document()?.revision !== revision) forgetHistory();
    if (receipt) {
      memory.pending = undefined;
      memory.base = memory.staged.length ? receipt.revision : undefined;
    }
    editable.set(allowed && !!instance);
    document.set(next.document);
    if (memory.base && memory.base !== revision) status.set("conflict");
    else if (memory.rejected) status.set("rejected");
    else if (memory.pending) status.set("unknown");
    else status.set(memory.staged.length ? "saving" : "saved");
  }
  function checkReceipt(value: Receipt, pending: Pending) {
    if (!sameKey(value?.key, key) || value.request_id !== pending.edit.request_id || typeof value.revision !== "string" || !/^[1-9]\d*$/.test(value.revision)) throw new Error("Invalid receipt");
    return value;
  }
  let running: Promise<Receipt | null> | null = null;
  async function send(direction: Pending["direction"], history?: Change): Promise<Receipt | null> {
    let result: Receipt | null = null;
    while (writable() && !memory.rejected && instance && instance === memory.instance && (memory.staged.length || history || memory.pending)) {
      if (memory.base && memory.base !== document()!.revision) { status.set("conflict"); return null; }
      if (!memory.pending) {
        const ops = history ? direction === "undo" ? history.inverse : history.forward : memory.staged;
        const change = history ?? { forward: ops, inverse: ops.map(op => ({ ...op, text: document()!.body.cells[op.row_id]?.[op.column_id] ?? "" })) };
        const base_revision = memory.base = document()!.revision;
        memory.pending = { edit: { key, request_id: newIdempotencyKey(), base_revision, ops }, change, direction };
        memory.staged = [];
      }
      const pending = memory.pending;
      status.set("saving");
      try {
        const response = await sdk.invokeOnConnection("workbench.apply", { edit: pending.edit, session_instance: instance }) as Receipt;
        if (!current()) return null;
        result = checkReceipt(response, pending);
        await refresh(result);
      } catch (error) {
        const code = (error as {code?: number})?.code;
        if (current() && code === -32602 && result?.request_id !== pending.edit.request_id) {
          memory.rejected = true;
          status.set("rejected");
        } else if (current() && code === -32031) {
          try { await refresh(); } catch (cause) { failure(cause); }
        } else failure(error);
        return null;
      }
      history = undefined; direction = "edit";
    }
    return result;
  }
  function flush(direction: Pending["direction"] = "edit", history?: Change): Promise<Receipt | null> {
    if (running) return running;
    running = send(direction, history).finally(() => { running = null; });
    return running;
  }
  async function recover(retry = true): Promise<void> {
    while (running) await running;
    if (!current()) return;
    if (!sheetPermission(sdk, key.session, "workbench.apply")) clearLocal();
    running = (async () => {
      try {
        const pending = memory.pending;
        const receipt = pending && !memory.rejected ? await sdk.invokeOnConnection("workbench.receipt", { key, request_id: pending.edit.request_id }) as Receipt | null : null;
        if (!current()) return null;
        await refresh(receipt && pending ? checkReceipt(receipt, pending) : undefined);
        if (!current() || memory.rejected || status() === "replaced") return null;
        // A passive read must drain fresh input, but never replay an uncertain request.
        if (!retry && pending && memory.pending === pending && !receipt) return null;
        if (status() === "unknown" && !receipt && pending && editable()) status.set("saving");
        return await send("edit");
      } catch (error) { failure(error); return null; }
    })().finally(() => { running = null; });
    await running;
  }
  function resolve(reapply: boolean) {
    if (!current() || !["conflict", "unknown", "rejected", "replaced"].includes(status())) return;
    if (reapply && (status() !== "conflict" || !editable() || instance !== memory.instance)) return;
    const ops = [...(memory.pending?.edit.ops ?? []), ...memory.staged];
    memory.pending = undefined; memory.staged = []; memory.base = undefined; memory.rejected = false;
    if (status() === "replaced" || status() === "unknown") {
      clearLocal(); status.set("loading"); void recover(false); return;
    }
    forgetHistory(); status.set("saved");
    if (reapply) { stage(ops); void flush(); } else document.set({ ...document()! });
  }
  return { key, document, selected, current, editable, writable, status, stage, flush, recover, resolve, text,
    instance: () => instance, selectionRevision: () => memory.selectionRevision,
    select(row: string, column: string) {
      memory.selected = [row, column]; memory.selectionRevision = document()?.revision; selected.set(memory.selected);
    },
    local: () => [...(memory.pending?.edit.ops ?? []), ...memory.staged],
    canUndo: () => undo().length > 0 && status() === "saved" && writable(), canRedo: () => redo().length > 0 && status() === "saved" && writable(),
    undo: () => undo().length && flush("undo", undo().at(-1)), redo: () => redo().length && flush("redo", redo().at(-1)) };
}
