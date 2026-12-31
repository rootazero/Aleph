import { completeOwner } from "./workspaceReferences";
import { isRevision } from "./workspaceReads";
import type { PanelSdk } from "../../shell/sdk";
import type { DraftFile } from "./draftAttachments";
import type { Grid } from "./workbenchDraft";

export type Binding = {
  endpoint: string; subject: string; project: string; generation: string;
  session: string; instance: string; kind: string; id: string; revision: string;
};
export type Range =
  | { type: "cells"; rows: string[]; columns: string[] }
  | { type: "time"; symbol: string; start: string; end: string }
  | { type: "paragraph"; block: string }
  | { type: "lines"; file: string; side: "old" | "new"; first: number; last: number }
  | { type: "shape"; elements: string[] };
export type Selection = { source: Binding; component: string; range: Range };

export function sameBinding(a: Binding, b: Binding): boolean {
  return a.endpoint === b.endpoint && a.subject === b.subject && a.project === b.project &&
    a.generation === b.generation && a.session === b.session && a.instance === b.instance &&
    a.kind === b.kind && a.id === b.id && a.revision === b.revision;
}

export function designPick(source: Binding, component: string, ids: readonly string[]): Selection {
  return { source, component, range: { type: "shape", elements: [...ids] } };
}

function validIds(ids: string[]) {
  return ids.length > 0 && ids.every(id => id.length > 0);
}
export function canQuote(pick: Selection, current: Binding | null): boolean {
  if (!current || !pick.component || !sameBinding(pick.source, current)) return false;
  const r = pick.range;
  switch (r.type) {
    case "cells": return current.kind === "sheet" && validIds(r.rows) && validIds(r.columns);
    case "time": return current.kind === "simulation" && !!r.symbol && /^(0|[1-9]\d*)$/.test(r.start) &&
      /^(0|[1-9]\d*)$/.test(r.end) && (r.start.length < r.end.length || (r.start.length === r.end.length && r.start <= r.end));
    case "paragraph": return current.kind === "document" && !!r.block;
    case "lines": return current.kind === "evidence" && !!r.file && (r.side === "old" || r.side === "new") &&
      Number.isSafeInteger(r.first) && Number.isSafeInteger(r.last) && r.first > 0 && r.first <= r.last;
    case "shape": return current.kind === "design_draft" && r.elements.length === 1 && !!r.elements[0]?.trim();
    default: return false;
  }
}

type Axes = Pick<Grid, "rows" | "columns">;
type Cell = [string, string];
export type CellRange = Extract<Range, { type: "cells" }>;

export function selectionBox(grid: Axes, cell: Cell, anchor = cell) {
  const r = grid.rows.indexOf(cell[0]), c = grid.columns.indexOf(cell[1]);
  const a = grid.rows.indexOf(anchor[0]), b = grid.columns.indexOf(anchor[1]);
  if (Math.min(r, c, a, b) < 0) return;
  return { top: Math.min(r, a), bottom: Math.max(r, a), left: Math.min(c, b), right: Math.max(c, b) };
}

export function selectedCells(grid: Axes, cell: Cell, anchor?: Cell): CellRange | undefined {
  const box = selectionBox(grid, cell, anchor);
  if (box) return { type: "cells", rows: grid.rows.slice(box.top, box.bottom + 1), columns: grid.columns.slice(box.left, box.right + 1) };
}

export function includesRange(grid: Axes, range: CellRange) {
  const matches = (axis: string[], ids: string[]) => {
    const start = axis.indexOf(ids[0]);
    return start >= 0 && ids.length > 0 && ids.every((id, i) => axis[start + i] === id);
  };
  return matches(grid.rows, range.rows) && matches(grid.columns, range.columns);
}

export const isSheetSelection = (entry: DraftFile) => "selection" in entry && entry.selection.ref.key.kind === "sheet";

export const isLineSelection = (entry: DraftFile) => "selection" in entry && entry.selection.ref.key.kind === "surface";
export const isWorkspaceSelection = (entry: DraftFile) => isSheetSelection(entry) || isLineSelection(entry);

export function workspaceFeedback(files: DraftFile[], text: string, session: string | null, owner?: string | null) {
  if (!session || !owner || !files.length || files.length > 8 || !text.trim() || text.trimStart().startsWith("/")) return;
  const version = isLineSelection(files[0]) ? 2 : 1;
  let remaining = 256, instance: string | undefined;
  const items = [];
  for (const file of files) {
    if (!("selection" in file) || file.owner !== owner) return;
    const { ref, instance: session_instance } = file.selection;
    const { key, revision, selection: range } = ref;
    if (!session_instance || (instance && instance !== session_instance) || key.session !== session || !("type" in range)) return;
    instance = session_instance;
    const locator = { key: { session, kind: key.kind, id: key.id }, revision, session_instance };
    if (version === 1 && key.kind === "sheet" && range.type === "cells") {
      if (!validIds(range.rows) || !validIds(range.columns)) return;
      remaining -= range.rows.length * range.columns.length;
      items.push({ ...locator, component: "grid", range: { type: "cells", rows: range.rows, columns: range.columns } });
    } else if (version === 2 && key.kind === "surface" && range.type === "lines") {
      const { owner, path, side, start, end, reference, version } = range;
      if (!isRevision(revision) || revision === "0" || !key.id.trim() || !session_instance.trim() || !completeOwner(owner) || owner.session !== session ||
          !reference.trim() || !path.trim() || !/^[a-f0-9]{64}$/.test(version) || (side !== "before" && side !== "after") ||
          !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start <= 0 || start > end || end > 0xffffffff) return;
      remaining -= end - start + 1;
      const { run, message, call } = owner;
      items.push({ ...locator, component: "diff", range: { type: "lines", reference, owner: { session, run, message, call }, path, side, version, start, end } });
    } else return;
    if (remaining < 0) return;
  }
  return { type: "workspace_feedback", text, selection: { version, items } };
}

export function watchSelectionRevisions(sdk: PanelSdk, feedback: NonNullable<ReturnType<typeof workspaceFeedback>>) {
  let changed = false;
  const release = sdk.on("workbench.changed", ({ topic, data }) => {
    const event = data as { kind?: string; session_key?: string; id?: string; revision?: string } | null;
    if (topic !== "workbench.changed" || !event) return;
    if (feedback.selection.items.some(({ key, revision, range }) => key.session === event.session_key &&
        ((key.kind === event.kind && key.id === event.id && (key.kind === "surface" || revision !== event.revision)) ||
          (range.owner && event.kind === "evidence" && event.id === range.owner.message)))) changed = true;
  });
  return { changed: () => changed, release };
}
