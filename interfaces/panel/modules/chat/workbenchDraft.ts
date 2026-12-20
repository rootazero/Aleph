import { signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

export type ResourceKey = { session: string; kind: "sheet"; id: string };
type Cells<T> = Record<string, Record<string, T>>;
export type CellValue = string | { number: string } | { formula: string };
type Style = { bold: boolean; italic: boolean };
export type Grid = { kind: "sheet"; rows: string[]; columns: string[]; cells: Cells<string>; sources?: Cells<CellValue>; styles?: Cells<Style> };
export type Document = { key: ResourceKey; revision: string; body: Grid };
type Cell = { row_id: string; column_id: string };
export type Op = Cell & ({ op: "set_cell"; text: string } | { op: "paste"; values: CellValue[][] } | { op: "set_style"; style: Style })
  | { op: "insert_row" | "insert_column"; index: number; id: string }
  | { op: "delete_row" | "delete_column"; id: string };

export function source(grid: Grid, row: string, column: string): CellValue {
  return grid.sources?.[row]?.[column] ?? grid.cells[row]?.[column] ?? "";
}
export function cellStyle(grid: Grid, row: string, column: string): Style {
  return grid.styles?.[row]?.[column] ?? { bold: false, italic: false };
}
export function legacyGrid(grid: Grid) {
  return grid.rows.length > 4096 || grid.columns.length > 256 || grid.rows.length * grid.columns.length > 16384 ||
    [...grid.rows, ...grid.columns].some(id => id.length > 32 && new TextEncoder().encode(id).length > 128);
}

type AxisOp = Extract<Op, { id: string }>;
function axisInverse(grid: Grid, op: AxisOp, updated?: Grid): Op[] {
  const rows = op.op === "insert_row" || op.op === "delete_row";
  const deleting = !("index" in op);
  const axis = rows ? grid.rows : grid.columns;
  const restore: Op[] = deleting
    ? [{ op: rows ? "insert_row" : "insert_column", id: op.id, index: axis.indexOf(op.id) }]
    : [{ op: rows ? "delete_row" : "delete_column", id: op.id }];
  // Core references resolve inside the old axes. Appending beyond their last
  // member cannot expand a range or move any existing coordinate.
  if ("index" in op && op.index === axis.length) return restore;
  // Each source occurs once. The stored and edited grids each passed Core's
  // 65,536-unit evaluation bound. Binding both plus scanning at most 16,384
  // cells and validating literal inputs fits the 262,144-unit edit budget.
  // The preflight bounds all formula candidates. After confirmation keep only
  // changed sources, including ranges that expanded across an inserted axis.
  for (const row_id of grid.rows) {
    let run: CellValue[] | undefined;
    for (const column_id of grid.columns) {
      const removed = deleting && (rows ? row_id : column_id) === op.id;
      const value = source(grid, row_id, column_id);
      const next = updated?.sources?.[row_id]?.[column_id];
      const changed = typeof value !== "string" && "formula" in value &&
        (!updated || !next || typeof next === "string" || !("formula" in next) || next.formula !== value.formula);
      if ((removed && value !== "") || changed) {
        if (!run) {
          run = [];
          restore.push({ op: "paste", row_id, column_id, values: [run] });
        }
        run.push(value);
      } else run = undefined;
      const style = grid.styles?.[row_id]?.[column_id];
      if (removed && style) restore.push({ op: "set_style", row_id, column_id, style });
    }
  }
  return restore;
}

function fits(ops: Op[], key: ResourceKey, session_instance: string, limit: number) {
  if (ops.length > 16384) return false;
  // Bound RPC framing using full-width IDs, including a future undo revision.
  const edit = { key, request_id: "0".repeat(36), base_revision: "0".repeat(20), ops };
  const frame = { jsonrpc: "2.0", id: "0".repeat(36), method: "workbench.apply", params: { edit, session_instance } };
  return new TextEncoder().encode(JSON.stringify(frame)).length <= limit;
}

type Input = Extract<Op, { op: "set_cell" | "paste" }>;
function inputAt(grid: Grid, op: Op, row: string, column: string): CellValue | undefined {
  if (op.op === "set_cell") return op.row_id === row && op.column_id === column ? op.text : undefined;
  if (op.op !== "paste") return;
  const r = grid.rows.indexOf(row) - grid.rows.indexOf(op.row_id);
  const c = grid.columns.indexOf(column) - grid.columns.indexOf(op.column_id);
  return op.values[r]?.[c];
}

function correct(grid: Grid, prior: Op[], input: Input): Op[] | undefined {
  let overlap = false;
  const edits: Op[] = [];
  for (const old of prior) {
    if (old.op === "set_cell" && inputAt(grid, input, old.row_id, old.column_id) !== undefined) {
      overlap = true;
    } else if (old.op === "paste") {
      const r = grid.rows.indexOf(old.row_id), c = grid.columns.indexOf(old.column_id);
      if (r + old.values.length > grid.rows.length || old.values.some(line => c + line.length > grid.columns.length)) {
        if (old.row_id === input.row_id && old.column_id === input.column_id) overlap = true;
        else edits.push(old);
        continue;
      }
      // Split around the corrected cells. Never send a bad value before its
      // replacement: Core validates every operation, even overwritten ones.
      old.values.forEach((line, i) => {
        let run: CellValue[] | undefined;
        line.forEach((value, j) => {
          const row_id = grid.rows[r + i], column_id = grid.columns[c + j];
          if (inputAt(grid, input, row_id, column_id) !== undefined) { overlap = true; run = undefined; return; }
          if (!run) { run = []; edits.push({ op: "paste", row_id, column_id, values: [run] }); }
          run.push(value);
        });
      });
    } else edits.push(old);
  }
  return overlap ? edits : undefined;
}

function inverse(grid: Grid, op: Op): Op[] {
  switch (op.op) {
    case "set_cell": {
      const value = source(grid, op.row_id, op.column_id);
      return typeof value === "string" ? [{ ...op, text: value }] : [{ op: "paste", row_id: op.row_id, column_id: op.column_id, values: [[value]] }];
    }
    case "set_style": return [{ ...op, style: cellStyle(grid, op.row_id, op.column_id) }];
    case "paste": {
      const r = grid.rows.indexOf(op.row_id), c = grid.columns.indexOf(op.column_id);
      return [{ ...op, values: op.values.map((row, i) => row.map((_, j) => source(grid, grid.rows[r + i], grid.columns[c + j]))) }];
    }
    default: return axisInverse(grid, op);
  }
}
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
  const discardOnly = () => status() === "rejected" && (memory.pending?.edit.ops ?? memory.staged)
    .some(op => op.op !== "paste" && op.op !== "set_cell");
  const writable = () => current() && sheetPermission(sdk, key.session, "workbench.apply") && editable() &&
    (status() === "saved" || status() === "saving" || (status() === "rejected" && !discardOnly()));
  const blocked = signal<"legacy" | "size" | undefined>(memory.rejected && !memory.pending ? "size" : undefined);
  const limit = () => {
    const state = sdk.connection();
    return Math.min(state.max_message_bytes ?? Infinity, state.endpoint === "desktop-ipc" ? 8388608 : 1048576);
  };
  function latest(row: string, column: string) {
    const grid = document()?.body;
    if (!grid || status() === "replaced") return;
    for (const op of [...(memory.pending?.edit.ops ?? []), ...memory.staged].reverse()) {
      const value = inputAt(grid, op, row, column);
      if (value !== undefined) return value;
    }
  }
  function text(row: string, column: string) {
    const local = latest(row, column);
    return local === undefined ? document()?.body.cells[row]?.[column] ?? "" : typeof local === "string" ? local : "formula" in local ? local.formula : local.number;
  }
  function stage(ops: Op[], base = document()?.revision) {
    if (!writable()) return;
    const grid = document()!.body;
    if (ops.some(op => op.op !== "set_cell") && legacyGrid(grid)) { blocked.set("legacy"); return; }
    for (const op of ops) {
      if (memory.rejected) {
        if (op.op !== "set_cell" && op.op !== "paste") return;
        const rejected = memory.pending?.edit.ops ?? memory.staged;
        const remaining = correct(grid, rejected, op);
        if (!remaining) { memory.staged.push(op); continue; }
        memory.staged = memory.pending ? [...remaining, ...memory.staged] : remaining;
        memory.pending = undefined;
        memory.rejected = false;
      } else if (op.op === "set_cell" && op.text === (latest(op.row_id, op.column_id) ?? source(grid, op.row_id, op.column_id))) continue;
      blocked.set(undefined);
      memory.base ??= base;
      if (op.op === "set_cell") memory.staged = memory.staged.filter(o => o.op !== "set_cell" || o.row_id !== op.row_id || o.column_id !== op.column_id);
      memory.staged.push({ ...op });
      status.set("saving");
    }
  }
  function forgetHistory() { undo.set([]); redo.set([]); }
  function clearLocal() {
    blocked.set(undefined);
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
    if (memory.selected && (!next.document.body.rows.includes(memory.selected[0]) || !next.document.body.columns.includes(memory.selected[1]))) {
      memory.selected = undefined; memory.selectionRevision = undefined; selected.set(undefined);
    }
    if (receipt && revision === receipt.revision && memory.pending) {
      const { change, direction } = memory.pending;
      const axis = change.forward[0];
      if (direction === "edit" && change.forward.length === 1 && "id" in axis && document()?.revision === memory.pending.edit.base_revision) {
        const compact = axisInverse(document()!.body, axis, next.document.body);
        if (fits(compact, key, instance!, limit())) change.inverse = compact;
      }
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
        const change = fits(ops, key, instance, limit())
          ? history ?? { forward: ops, inverse: ops.slice().reverse().flatMap(op => inverse(document()!.body, op)) }
          : undefined;
        if (!change || (!history && !fits(change.inverse, key, instance, limit()))) {
          blocked.set("size");
          // No request exists. Retain the local batch and its base across
          // remounts, but do not query a receipt or retry it on refresh.
          if (!history) { memory.rejected = true; status.set("rejected"); }
          return null;
        }
        blocked.set(undefined);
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
    if (status() !== "rejected") forgetHistory();
    blocked.set(undefined); status.set("saved");
    if (reapply) { stage(ops); void flush(); } else document.set({ ...document()! });
  }
  return { key, document, selected, blocked, discardOnly, current, editable, writable, status, stage, flush, recover, resolve, text,
    instance: () => instance, selectionRevision: () => memory.selectionRevision,
    select(row: string, column: string) {
      memory.selected = [row, column]; memory.selectionRevision = document()?.revision; selected.set(memory.selected);
    },
    local: () => [...(memory.pending?.edit.ops ?? []), ...memory.staged],
    canUndo: () => undo().length > 0 && status() === "saved" && writable(), canRedo: () => redo().length > 0 && status() === "saved" && writable(),
    undo: () => undo().length && flush("undo", undo().at(-1)), redo: () => redo().length && flush("redo", redo().at(-1)) };
}
