import { covers } from "./workspaceReads";
import { signal } from "nsh";
import type { AgentBinding, PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

export type ResourceKey = { session: string; kind: "sheet" | "document"; id: string };
type Cells<T> = Record<string, Record<string, T>>;
export type CellValue = string | { number: string } | { formula: string };
type Style = { bold: boolean; italic: boolean };
export type Grid = { kind: "sheet"; rows: string[]; columns: string[]; cells: Cells<string>; sources?: Cells<CellValue>; styles?: Cells<Style> };
export type Block = { kind: "title" | "paragraph"; id: string; text: string }
  | { kind: "list"; id: string; items: string[] }
  | { kind: "grid"; id: string; grid: Omit<Grid, "kind"> };
export type Document = { key: ResourceKey; revision: string; body: Grid | { kind: "document"; blocks: Block[] } };
export type Mutation = Op | { op: "put_block"; block: Block } | { op: "remove_block"; block_id: string }
  | { op: "copy_grid"; source: ResourceKey; revision: string; block_id: string }
  | { op: "edit_grid"; block_id: string; edits: Op[] };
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

function fits(ops: Mutation[], key: ResourceKey, session_instance: string, limit: number) {
  const encoder = new TextEncoder();
  function withinLimits(value: unknown, depth = 0): boolean {
    if (typeof value === "string") return encoder.encode(value).length <= 65536;
    if (!value || typeof value !== "object") return true;
    if (depth >= 64) return false;
    if (Array.isArray(value)) return value.length <= 4096 && value.every(item => withinLimits(item, depth + 1));
    const entries = Object.entries(value);
    return entries.length <= 4096 && entries.every(([name, item]) => withinLimits(name) && withinLimits(item, depth + 1));
  }
  // Bound RPC framing using full-width IDs, including a future undo revision.
  const edit = { key, request_id: "0".repeat(36), base_revision: "0".repeat(20), ops };
  const frame = { jsonrpc: "2.0", id: "0".repeat(36), method: "workbench.apply", params: { edit, session_instance } };
  return withinLimits(frame) && encoder.encode(JSON.stringify(frame)).length <= limit;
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
type Presentation = { session_instance?: string; document: Document; can_edit: boolean; preview_html?: string; preview_html_parts?: string[] };
type Change = { forward: Mutation[]; inverse: Mutation[] };
type Pending = { edit: { key: ResourceKey; request_id: string; base_revision: string; ops: Mutation[] };
  change: Change; direction: "edit" | "undo" | "redo" };
export type ExportRequest = { request_id: string; revision: string };
// A late response must not clear a newer request in the same recovery slot.
export function endExportRecovery(memory: SheetMemory, request: ExportRequest) {
  if (memory.exporting !== request) return false;
  memory.exporting = undefined;
  return true;
}
export type CatalogKey = { kind: "surface"; session: string; id: string };
export type CatalogSend = {
  binding?: AgentBinding | null;
  model_override?: { kind: "qualified"; provider: string; model: string };
  session_key: string; project_id?: string; idempotency_key: string; channel: "gui:chat"; stream: true; message: string;
  catalog_submission: { key: CatalogKey; review: CatalogReview };
};
export type CatalogReview = {
  key: CatalogKey; generation: string; session_instance: string; message: string;
  preview: { button_id: string; revision: string; recipient: string; subject: string; project?: string | null;
    fields: Record<string, string>; action: "send_to_chat" | "save_inputs" };
};
export type CatalogOp = { op: "set_input"; id: string; value: string } | { op: "move_component"; id: string; parent?: string; index: number }
  | { op: "refresh_reference"; id: string; revision: string };

type CellDraft = { row: string; column: string; base: string; text: string; op: Op };
const cellKey = (row: string, column: string) => JSON.stringify([row, column]);

// Pending requests survive a remount. Authority always comes from a new read.
export type SheetMemory = {
  view?: import("../../shell/view").ViewId;
  workspace?: { key: import("./Workbench").ResourceKey; view: import("../../shell/view").ViewId; instance: string; pinned: boolean; open: boolean; application?: { revision: string; grant: string } };
  design?: { viewport?: import("./Workbench").Viewport };
  inputs?: Map<string, CellDraft>;
  catalog?: { revision: string; ops: CatalogOp[]; pending?: string; unknownSend?: CatalogSend };
  importing?: { key: ResourceKey; request_id: string; session_instance: string };
  exporting?: ExportRequest;
  codeReview?: import("./codeReview").CodeReview;
  evidenceInstance?: string;
  answerRequest?: string;
  creation?: { session_instance: string; request_id: string; document: Document };
  instance?: string; rejected?: boolean; pending?: Pending; staged: Mutation[]; selectedBlock?: string; base?: string;
  anchor?: [string, string]; selectionNote?: string; selectionAccess?: "editable" | "readOnly" | "noApply";
  selected?: [string, string]; selectionRevision?: string; owner?: object;
};
// Scope recovery to one principal and session incarnation, even after a pane remount.
export function officeMemory(sdk: PanelSdk, session: string, instance: string, operation: "import" | "export", resource: Pick<ResourceKey, "kind" | "id">, format: string) {
  const { endpoint, subject } = sdk.connection();
  if (!subject || !instance) return null;
  const memory = sdk.sheetMemory?.(session, JSON.stringify(["office", endpoint, subject, instance, operation, resource.kind, resource.id, format]));
  if (memory) memory.view = resource.kind;
  return memory;
}
export type Draft = ReturnType<typeof createDraft>;
export function sameKey(a: ResourceKey | undefined, b: ResourceKey) {
  return a?.kind === b.kind && a.id === b.id && a.session === b.session;
}
export function sheetAvailable(sdk: PanelSdk, session: string, kind: ResourceKey["kind"] = "sheet") {
  const state = sdk.connection();
  return sdk.active() && state.state === "connected" && !!state.subject && state.workspace_v1 === true &&
    sdk.workspaceViews().some(view => view.id === kind && view.status === "enabled" && (!view.room || view.room.sessionKey === session));
}
export function sheetPermission(sdk: PanelSdk, session: string, method: "workbench.apply" | "workbench.create" | "workbench.import" | "workbench.export", kind: ResourceKey["kind"] = "sheet") {
  return sheetAvailable(sdk, session, kind) && sdk.workspaceViews().some(view => view.id === kind && view.permissions?.includes(method));
}
export async function readSheet(sdk: PanelSdk, key: ResourceKey, presentation: "editor" | "preview") {
  if (!sheetAvailable(sdk, key.session, key.kind)) throw new Error("Sheet unavailable");
  const result = await sdk.invokeOnConnection("workbench.get", { key, presentation }) as Presentation;
  if (Array.isArray(result?.preview_html_parts) && result.preview_html_parts.every(part => typeof part === "string")) {
    result.preview_html = result.preview_html_parts.join("");
  }
  const doc = result?.document;
  const body = doc?.body as Document["body"] | { kind: "grouped_sheet"; row_groups: string[][]; columns: string[]; cells: Cells<string> };
  if (key.kind === "sheet" && body?.kind === "grouped_sheet") {
    const { row_groups, ...grid } = body;
    if (!Array.isArray(row_groups) || row_groups.length < 2 || !row_groups.every((group, i) =>
      Array.isArray(group) && group.length > 0 && group.length <= 4096 && (i === row_groups.length - 1 || group.length === 4096) &&
      group.every(id => typeof id === "string"))) throw new Error("Invalid sheet row groups");
    doc.body = { ...grid, kind: "sheet", rows: row_groups.flat() };
  }
  if (!sameKey(doc?.key, key) || doc.body?.kind !== key.kind || typeof doc.revision !== "string" || !/^[1-9]\d*$/.test(doc.revision)) throw new Error("Invalid sheet");
  return result;
}
export function createDraft(sdk: PanelSdk, key: ResourceKey, project = "") {
  const { endpoint, subject } = sdk.connection();
  const generation = sdk.workspaceGeneration();
  const memoryId = JSON.stringify([project, key.kind, key.id]);
  const memory: SheetMemory = sdk.sheetMemory?.(key.session, memoryId) ?? { staged: [] };
  memory.view = key.kind;
  const owner = memory.owner = {};
  const current = () => memory.owner === owner && sdk.connection().endpoint === endpoint && sdk.connection().subject === subject &&
    sdk.workspaceGeneration() === generation && sheetAvailable(sdk, key.session, key.kind);
  const document = signal<Document | null>(null);
  const editable = signal(false);
  const composing = signal(false);
  let pinned: string | undefined;
  const remote = signal<Presentation | undefined>(undefined);
  // A receipt confirms operations, not a full document. Never include them in reapply or retry.
  const savedPreview = signal<Mutation[] | undefined>(undefined);
  let instance: string | undefined;
  let invalidated: (() => void) | undefined;
  const status = signal<"loading" | "saved" | "unsaved" | "saving" | "unknown" | "conflict" | "denied" | "rejected">("loading");
  const undo = signal<Change[]>([]);
  const redo = signal<Change[]>([]);
  const selected = signal(memory.selected);
  const anchor = signal(memory.anchor);
  const selectionNote = signal(memory.selectionNote ?? "");
  function clearRange() {
    memory.anchor = undefined; anchor.set(undefined);
    memory.selectionNote = undefined; selectionNote.set("");
  }
  function clearSelection() {
    clearRange();
    memory.selected = undefined; memory.selectionRevision = undefined; selected.set(undefined);
  }
  function currentSelection() {
    return current() && !!memory.selected && memory.selectionRevision === document()?.revision;
  }
  const selectedBlock = signal(memory.selectedBlock);
  const changed = signal(0);
  const inputs = () => Array.from(memory.inputs?.values() ?? []);
  function local() {
    changed(); status();
    if (!document() && !editable()) return [];
    return [...(memory.pending?.edit.ops ?? []), ...memory.staged, ...inputs().map(cell => cell.op)];
  }
  function visibleEdits() {
    const saved = savedPreview();
    return saved ? [...saved, ...local()] : local();
  }
  const canRemoveRejected = () => key.kind === "document" && status() === "rejected" && memory.rejected &&
    (!memory.pending || memory.pending.direction === "edit");
  const discardOnly = () => status() === "rejected" && !canRemoveRejected() && (memory.pending?.edit.ops ?? memory.staged)
    .some(op => op.op !== "paste" && op.op !== "set_cell");
  const writable = () => current() && sheetPermission(sdk, key.session, "workbench.apply", key.kind) && editable() &&
    (status() === "saved" || status() === "unsaved" || status() === "saving" || (status() === "rejected" && !discardOnly()));
  const blocked = signal<"legacy" | "size" | undefined>(memory.rejected && !memory.pending ? "size" : undefined);
  const limit = () => {
    const state = sdk.connection();
    return Math.min(state.max_message_bytes ?? Infinity, 1048576);
  };
  function findGrid(body: Document["body"], id?: string): Grid | undefined {
    if (body.kind === "sheet") return body;
    const block = body.blocks.find(b => b.id === id);
    return block?.kind === "grid" ? { ...block.grid, kind: "sheet" } : undefined;
  }
  function reverse(body: Document["body"], op: Mutation): Mutation[] {
    if (op.op === "copy_grid") return [{ op: "remove_block", block_id: op.block_id }];
    if (op.op === "put_block" || op.op === "remove_block") {
      const id = op.op === "put_block" ? op.block.id : op.block_id;
      const old = body.kind === "document" && body.blocks.find(b => b.id === id);
      return old ? [{ op: "put_block", block: old }] : [{ op: "remove_block", block_id: id }];
    }
    if (op.op === "edit_grid") {
      const grid = findGrid(body, op.block_id);
      if (!grid) return [];
      return [{ ...op, edits: op.edits.slice().reverse().flatMap(edit => inverse(grid, edit)) }];
    }
    return body.kind === "sheet" ? inverse(body, op) : [];
  }
  function latest(grid: Grid, row: string, column: string, block?: string) {
    for (const op of visibleEdits().reverse()) {
      const edits = op.op === "edit_grid" && op.block_id === block ? op.edits : op.op === "paste" || op.op === "set_cell" ? [op] : [];
      for (let i = edits.length - 1; i >= 0; i--) {
        const value = inputAt(grid, edits[i], row, column);
        if (value !== undefined) return value;
      }
    }
  }
  function text(row: string, column: string, block?: string) {
    const doc = document();
    const grid = doc && findGrid(doc.body, block);
    if (!grid) return "";
    const value = latest(grid, row, column, block);
    return value === undefined ? grid.cells[row]?.[column] ?? "" : typeof value === "string" ? value : "formula" in value ? value.formula : value.number;
  }
  function removeRejected(index: number) {
    if (!canRemoveRejected() || !writable()) return;
    const remaining = local();
    if (!remaining[index]) return;
    remaining.splice(index, 1);
    memory.staged = remaining;
    memory.pending = undefined;
    memory.rejected = false;
    if (!remaining.length) memory.base = undefined;
    blocked.set(undefined);
    changed.set(changed() + 1);
    status.set(remaining.length ? "saving" : "saved");
  }
  // Position-dependent edits and an axis mutation must never use different axes.
  function gridBusy(id: string, structural: boolean) {
    return local().some(op => op.op === "edit_grid" && op.block_id === id &&
      (structural || op.edits.some(edit => "id" in edit)));
  }
  function stage(ops: Mutation[], base = document()?.revision) {
    if (!writable()) return false;
    const body = document()!.body;
    if (body.kind === "sheet" && ops.some(op => op.op !== "set_cell") && legacyGrid(body)) { blocked.set("legacy"); return false; }
    let staged = false;
    for (const op of ops) {
      if (op.op === "edit_grid" && gridBusy(op.block_id, op.edits.some(edit => "id" in edit))) continue;
      const grid = findGrid(body, op.op === "edit_grid" ? op.block_id : undefined);
      const input = op.op === "edit_grid" ? op.edits[0] : op;
      if (memory.rejected) {
        const rejected = memory.pending?.edit.ops ?? memory.staged;
        let remaining: Mutation[] | undefined;
        if (op.op === "put_block") {
          if (rejected.some(old => old.op === "put_block" && old.block.id === op.block.id))
            remaining = rejected.filter(old => old.op !== "put_block" || old.block.id !== op.block.id);
        } else if (grid && (input.op === "set_cell" || input.op === "paste")) {
          if (op.op === "edit_grid") {
            let overlap = false;
            const rest = rejected.flatMap((old): Mutation[] => {
              if (old.op !== "edit_grid" || old.block_id !== op.block_id) return [old];
              const edits = correct(grid, old.edits, input);
              if (!edits) return [old];
              overlap = true;
              return edits.length ? [{ ...old, edits }] : [];
            });
            if (overlap) remaining = rest;
          } else remaining = correct(grid, rejected as Op[], input);
        } else return false;
        if (!remaining) { staged = true; memory.staged.push(op); changed.set(changed() + 1); continue; }
        memory.staged = memory.pending ? [...remaining, ...memory.staged] : remaining;
        memory.pending = undefined;
        memory.rejected = false;
      } else if (op.op === "set_cell" && grid && op.text === (latest(grid, op.row_id, op.column_id) ?? source(grid, op.row_id, op.column_id))) continue;
      blocked.set(undefined);
      memory.base ??= base;
      if (op.op === "put_block") memory.staged = memory.staged.filter(old => old.op !== "put_block" || old.block.id !== op.block.id);
      if (op.op === "set_cell") memory.staged = memory.staged.filter(old => old.op !== "set_cell" || old.row_id !== op.row_id || old.column_id !== op.column_id);
      // Inline typing stages partial numbers and formulas before the report is saved.
      if (op.op === "edit_grid" && op.edits.length === 1 && (input.op === "set_cell" || input.op === "paste")) {
        memory.staged = memory.staged.filter(old => {
          if (old.op !== "edit_grid" || old.block_id !== op.block_id || old.edits.length !== 1) return true;
          const prior = old.edits[0];
          if (prior.op !== "set_cell" && !(prior.op === "paste" && prior.values.length === 1 && prior.values[0].length === 1)) return true;
          return prior.row_id !== input.row_id || prior.column_id !== input.column_id;
        });
      }
      staged = true;
      memory.staged.push({ ...op });
      changed.set(changed() + 1);
      status.set("saving");
    }
    return staged;
  }
  function forgetHistory() { undo.set([]); redo.set([]); }
  function clearLocal(keepSelection = false) {
    savedPreview.set(undefined);
    blocked.set(undefined);
    memory.inputs = undefined; memory.pending = undefined; memory.staged = []; memory.base = undefined; memory.rejected = false;
    if (!keepSelection) clearSelection();
    memory.selectedBlock = undefined; selectedBlock.set(undefined);
    forgetHistory();
  }
  function failure(error: unknown) {
    if (!current()) return;
    remote.set(undefined);
    if ([-32008, -32009, -32601].includes((error as {code?: number})?.code ?? 0)) {
      clearLocal(); document.set(null); editable.set(false); status.set("denied");
    } else {
      if ((error as { code?: number })?.code === -32099) {
        document.set(null); editable.set(false);
      }
      status.set("unknown");
    }
  }
  async function refresh(receipt?: Receipt) {
    return accept(await readSheet(sdk, key, "editor"), receipt);
  }
  function selectionAccess(next: Presentation) {
    if (next.can_edit !== true) return "readOnly";
    return sheetPermission(sdk, key.session, "workbench.apply", key.kind) ? "editable" : "noApply";
  }
  function checkSelectionAccess(next: Presentation) {
    if (!currentSelection() || next.session_instance !== instance || next.document.revision !== memory.selectionRevision) return false;
    if (selectionAccess(next) === memory.selectionAccess) return true;
    accept(next);
    return false;
  }
  function accept(next: Presentation, receipt?: Receipt) {
    if (!current()) return;
    const revision = next.document.revision;
    const previous = instance;
    instance = typeof next.session_instance === "string" && next.session_instance.trim() ? next.session_instance : undefined;
    if (previous && previous !== instance) {
      remote.set(undefined);
      // A mounted input may still have a local value. Retire its owner before blur can submit it.
      memory.owner = undefined;
      clearLocal(); editable.set(false); document.set(null); status.set("denied");
      invalidated?.();
      return;
    }
    if (!instance) {
      document.set(null); editable.set(false); status.set("unknown");
      return;
    }
    const access = selectionAccess(next);
    const allowed = access === "editable";
    const sameAccess = key.kind === "sheet" && memory.instance === instance && memory.selectionAccess === access;
    if (!allowed || memory.instance !== instance) clearLocal(sameAccess);
    else if (key.kind === "sheet" && !sameAccess) clearSelection();
    memory.selectionAccess = access;
    memory.instance = instance;
    // A matching receipt advances the editor pin. Other revisions require an explicit conflict decision.
    if (pinned) {
      if (receipt && memory.pending) {
        if (!covers(revision, receipt.revision)) throw new Error("Save revision not confirmed");
        pinned = receipt.revision;
      }
      if (!covers(revision, remote()?.document.revision ?? pinned)) return;
      if (revision !== pinned) {
        if (receipt && memory.pending) {
          savedPreview.set(memory.pending.edit.ops);
          memory.pending = undefined;
          memory.base = memory.staged.length ? receipt.revision : undefined;
        }
        editable.set(allowed);
        remote.set(next);
        status.set("conflict");
        return;
      }
    }
    const selectionGrid = findGrid(next.document.body, memory.selectedBlock);
    const validCell = ([row, column]: [string, string]) => selectionGrid?.rows.includes(row) && selectionGrid.columns.includes(column);
    const confirmed = receipt && revision === receipt.revision && memory.pending;
    if (memory.selected && (!validCell(memory.selected) || (memory.anchor && !validCell(memory.anchor)))) clearSelection();
    if (key.kind === "sheet" && memory.selected && revision !== memory.selectionRevision) {
      if (confirmed && memory.selectionRevision === confirmed.edit.base_revision) {
        // Only a matching save can advance the active cell. A range belongs to its original revision.
        if (memory.anchor) clearRange();
        memory.selectionRevision = revision;
      } else if (document() && !memory.anchor) {
        // Keep the mounted single-cell prompt stale until explicit reselection, never across a reopen.
        memory.selectionNote = undefined;
      } else clearSelection();
    }
    if (confirmed) {
      const { change, direction } = confirmed;
      const axis = change.forward[0];
      if (direction === "edit" && change.forward.length === 1 && "id" in axis && document()?.revision === confirmed.edit.base_revision) {
        const before = document()!.body;
        const compact = before.kind === "sheet" && next.document.body.kind === "sheet" ? axisInverse(before, axis, next.document.body) : change.inverse;
        if (fits(compact, key, instance!, limit())) change.inverse = compact;
      }
      const savedBody = next.document.body;
      // Redo owns the confirmed snapshot, even if the source changes or disappears.
      if (savedBody.kind === "document") change.forward = change.forward.map(op => {
        if (op.op !== "copy_grid") return op;
        const block = savedBody.blocks.find(b => b.id === op.block_id);
        if (!block || block.kind !== "grid") throw new Error("Missing snapshot");
        return { op: "put_block", block };
      });
      if (direction === "undo") {
        undo.set(undo().slice(0, -1)); redo.set([...redo(), change]);
      } else {
        undo.set([...undo(), change]); redo.set(direction === "redo" ? redo().slice(0, -1) : []);
      }
    } else if (document()?.revision !== revision) forgetHistory();
    if (receipt) {
      for (const cell of inputs()) {
        if (cell.base === memory.pending?.edit.base_revision) cell.base = receipt.revision;
      }
      memory.pending = undefined;
      memory.base = memory.staged.length ? receipt.revision : undefined;
    }
    editable.set(allowed && !!instance);
    document.set(next.document);
    if ((memory.base && memory.base !== revision) || inputs().some(cell => cell.base !== revision)) status.set("conflict");
    else if (memory.rejected) status.set("rejected");
    else if (memory.pending) status.set("unknown");
    else status.set(memory.staged.length ? "saving" : memory.inputs?.size ? "unsaved" : "saved");
    return revision;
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
          ? history ?? { forward: ops, inverse: ops.slice().reverse().flatMap(op => reverse(document()!.body, op)) }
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
  async function recover(retry = key.kind === "sheet", passive = false): Promise<string | undefined> {
    let readRevision: string | undefined;
    while (running) await running;
    if (!current()) return;
    // A read-only sheet can still have a selection, but may never recover edits.
    if (!sheetPermission(sdk, key.session, "workbench.apply", key.kind)) clearLocal(key.kind === "sheet" && memory.selectionAccess !== "editable");
    running = (async () => {
      try {
        const pending = memory.pending;
        const receipt = !passive && pending && !memory.rejected ? await sdk.invokeOnConnection("workbench.receipt", { key, request_id: pending.edit.request_id }) as Receipt | null : null;
        if (!current()) return null;
        readRevision = await refresh(receipt && pending ? checkReceipt(receipt, pending) : undefined);
        if (passive || !current() || memory.rejected || !instance) return null;
        // A passive read must drain fresh input, but never replay an uncertain request.
        if (!retry && pending && memory.pending === pending && !receipt) return null;
        if (status() === "unknown" && !receipt && pending && editable()) status.set("saving");
        if (key.kind === "document" && !pending) return null;
        return await send("edit");
      } catch (error) { failure(error); return null; }
    })().finally(() => { running = null; });
    await running;
    return readRevision;
  }
  function inputTargetsExist() {
    const body = (remote()?.document ?? document())?.body;
    return inputs().every(cell => body?.kind === "sheet" && body.rows.includes(cell.row) && body.columns.includes(cell.column));
  }
  const canReapply = () => inputTargetsExist() && status() === "conflict" && editable() && instance === memory.instance &&
    (!memory.pending || memory.pending.direction === "edit");
  function resolve(reapply: boolean) {
    if (!current() || !["conflict", "unknown", "rejected"].includes(status())) return;
    if (reapply && !canReapply()) return;
    const ops = local();
    savedPreview.set(undefined);
    memory.inputs = undefined; memory.pending = undefined; memory.staged = []; memory.base = undefined; memory.rejected = false;
    if (status() === "unknown") {
      clearLocal(); status.set("loading"); void recover(false); return;
    }
    if (!reapply && key.kind === "sheet") clearSelection();
    if (status() !== "rejected") forgetHistory();
    blocked.set(undefined); status.set("saved");
    const next = remote();
    if (next) {
      remote.set(undefined);
      pinned = next.document.revision;
      accept(next);
    }
    if (reapply) { stage(ops); void flush(); } else document.set({ ...document()! });
  }
  // A speculative reopen must neither block flush nor replace input typed during the read.
  async function reopen(valid: () => boolean) {
    const before = document();
    const ready = () => current() && valid() && document() === before && status() === "saved";
    if (!ready()) return;
    try {
      const next = await readSheet(sdk, key, "editor");
      if (ready()) return accept(next);
    } catch (error) {
      if (ready()) failure(error);
    }
  }
  const ownsMemory = (scope: string) => scope === project && current() && sdk.sheetMemory?.(key.session, memoryId) === memory;
  return { key, document, selected, anchor, blocked, reopen, ownsMemory, discardOnly, canRemoveRejected, removeRejected, canReapply, current, editable, writable, status, stage, flush, recover, resolve, text,
    pinRevision() { pinned = document()?.revision; },
    remote, composing,
    canReturn: () => !composing() && (status() === "saved" || (status() === "conflict" && !local().length)),
    onInvalidated(fn: () => void) { invalidated = fn; },
    instance: () => instance, selectionRevision: () => memory.selectionRevision,
    selectionNote, checkSelectionAccess,
    setSelectionNote(value: string) {
      if (!current() || !memory.selected || !document()) return;
      if (memory.selectionRevision === document()?.revision) memory.selectionNote = value;
      selectionNote.set(value);
    },
    setAnchor(cell: [string, string] | undefined) {
      if (!currentSelection() || (!cell && !memory.anchor)) return;
      clearRange();
      if (cell) { memory.anchor = cell; anchor.set(cell); }
    },
    select(row: string, column: string) {
      if (!current() || !document()) return;
      if (memory.selected && (memory.selected[0] !== row || memory.selected[1] !== column)) {
        selectionNote.set("");
      }
      memory.selectionNote = selectionNote();
      memory.selected = [row, column]; memory.selectionRevision = document()?.revision; selected.set(memory.selected);
    },
    local, visibleEdits,
    input(row: string, column: string) {
      return writable() ? memory.inputs?.get(cellKey(row, column)) : undefined;
    },
    rememberInput(input: CellDraft) {
      if (!writable()) return;
      (memory.inputs ??= new Map()).set(cellKey(input.row, input.column), input);
      if (status() === "saved") status.set("unsaved");
      changed.set(changed() + 1);
    },
    forgetInput(row: string, column: string) {
      if (!writable() || !memory.inputs?.delete(cellKey(row, column))) return;
      if (!memory.inputs.size && status() === "unsaved") status.set("saved");
      changed.set(changed() + 1);
    },
    grid(block_id: string) {
      return { document, status, blocked, composing,
        writable: () => writable() && !gridBusy(block_id, false),
        canChangeAxes: () => writable() && !memory.rejected && !gridBusy(block_id, true),
        selected: () => selectedBlock() === block_id ? selected() : undefined,
        select(row: string, column: string) {
          memory.selectedBlock = block_id; selectedBlock.set(block_id);
          memory.selected = [row, column]; selected.set(memory.selected);
        },
        text: (row: string, column: string) => text(row, column, block_id),
        stage: (edits: Op[], base?: string) => stage([{ op: "edit_grid", block_id, edits }], base),
      };
    },
    canUndo: () => undo().length > 0 && status() === "saved" && writable(), canRedo: () => redo().length > 0 && status() === "saved" && writable(),
    undo: () => undo().length && flush("undo", undo().at(-1)), redo: () => redo().length && flush("redo", redo().at(-1)) };
}
