import { completeOwner, sameResource, type SelectionRef } from "./workspaceReferences";
import { isRevision } from "./workspaceReads";
import type { ConnectionState, PanelSdk } from "../../shell/sdk";
import type { DraftFile } from "./draftAttachments";
import { readSheet, type Grid } from "./workbenchDraft";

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
export type SourceFeedback = (ref: SelectionRef, summary: string, current: () => boolean) => void;
export type ParagraphRange = Extract<Range, { type: "paragraph" }>;
export type TimeRange = Extract<Range, { type: "time" }>;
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
function uint64(value: string) {
  return isRevision(value) && (value.length < 20 || (value.length === 20 && value <= "18446744073709551615"));
}
export function validTime({ symbol, start, end }: TimeRange) {
  return typeof symbol === "string" && !!symbol && symbol.trim() === symbol && !/["\x00-\x1f\x7f-\x9f]/.test(symbol) &&
    uint64(start) && uint64(end) && (start.length < end.length || (start.length === end.length && start <= end));
}
const nonblank = (value: string) => typeof value === "string" && !!value.trim();
export function canQuote(pick: Selection, current: Binding | null): boolean {
  if (!current || !pick.component || !sameBinding(pick.source, current)) return false;
  const r = pick.range;
  switch (r.type) {
    case "cells": return current.kind === "sheet" && validIds(r.rows) && validIds(r.columns);
    case "time": return current.kind === "simulation" && validTime(r);
    case "paragraph": return current.kind === "document" && nonblank(r.block);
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

export type SelectionView = "sheet" | "catalog" | "document" | "trade";
export function selectionView(entry: DraftFile): SelectionView | undefined {
  if (!("selection" in entry)) return;
  switch (entry.selection.ref.key.kind) {
    case "sheet": return "sheet";
    case "surface": return "catalog";
    case "document": return "document";
    case "simulation": return "trade";
  }
}
export const isSheetSelection = (entry: DraftFile) => selectionView(entry) === "sheet";
export const isLineSelection = (entry: DraftFile) => selectionView(entry) === "catalog";
export const isWorkspaceSelection = (entry: DraftFile) => !!selectionView(entry);

function supportsSelection(state: ConnectionState, view: "document" | "trade") {
  return state.state === "connected" && state.live_events === true && !!state.endpoint && !!state.subject && state.workspace_v1 === true && state.workspace_selection_v3 === true &&
    (view === "document" ? state.workspace_selection_v3_paragraph : state.workspace_selection_v3_time) === true;
}

export function sourceGrant(sdk: PanelSdk, session: string, view: "document" | "trade") {
  const state = sdk.connection();
  if (!sdk.active() || !supportsSelection(state, view) || !sdk.workspaceViews().some(row => row.id === view &&
      row.status === "enabled" && (!row.room || row.room.sessionKey === session))) return null;
  return JSON.stringify([state.endpoint, state.subject, sdk.generation, sdk.workspaceGeneration(), session, view, sdk.sourceGrantGeneration(view)]);
}

export async function currentSource(sdk: PanelSdk, { key, revision, selection }: SelectionRef, instance: string) {
  const { session, id, kind } = key;
  const view = kind === "document" ? "document" : kind === "simulation" ? "trade" : null;
  const grant = view && sourceGrant(sdk, session, view);
  if (!view || !grant || !nonblank(instance)) return false;
  const current = () => sourceGrant(sdk, session, view) === grant;
  if (key.kind === "document" && "type" in selection && selection.type === "paragraph") {
    const read = await readSheet(sdk, { session, id, kind: "document" }, "editor");
    const body = read.document.body;
    return current() && read.session_instance === instance && read.document.revision === revision && body.kind === "document" &&
      body.blocks.some(block => block.kind === "paragraph" && block.id === selection.block && !!block.text.trim());
  }
  if (key.kind !== "simulation" || !("type" in selection) || selection.type !== "time") return false;
  const read = await sdk.invokeOnConnection("workbench.get", { key: { session, id, kind }, presentation: "editor" }) as {
    session_instance: string; document: { key: SelectionRef["key"]; revision: string;
      body: { kind: string; cursor: number; bars: { symbol: string; timestamp: string }[] } } };
  const { document } = read;
  if (!current() || !sameResource(document.key, key) || read.session_instance !== instance || document.revision !== revision ||
      document.body.kind !== "simulation") return false;
  const { bars, cursor } = document.body;
  if (!Number.isSafeInteger(cursor) || cursor < 1 || cursor > bars.length) return false;
  const has = (time: string) => bars.some((bar, i) => i < cursor && bar.symbol === selection.symbol && bar.timestamp === time);
  return has(selection.start) && has(selection.end);
}

export function workspaceFeedback(files: DraftFile[], text: string, session: string | null, owner?: string | null) {
  if (!session || !owner || !files.length || files.length > 8 || !text.trim() || text.trimStart().startsWith("/")) return;
  const view = selectionView(files[0]);
  if (!view) return;
  const version = view === "catalog" ? 2 : view === "sheet" ? 1 : 3;
  const seen = new Set<string>();
  let remaining = 256, instance: string | undefined;
  const items = [];
  for (const file of files) {
    if (!("selection" in file) || file.owner !== owner || selectionView(file) !== view) return;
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
    } else if (version === 3) {
      if (!nonblank(session) || !nonblank(session_instance) || !nonblank(key.id) || !uint64(revision) || revision === "0") return;
      const selection = key.kind === "document" && range.type === "paragraph" && nonblank(range.block)
        ? { component: "paragraph", range: { type: "paragraph", block: range.block } }
        : key.kind === "simulation" && range.type === "time" && validTime(range)
          ? { component: "chart", range: { type: "time", symbol: range.symbol, start: range.start, end: range.end } } : null;
      if (!selection) return;
      const identity = JSON.stringify([key.id, selection.range]);
      if (seen.has(identity)) return;
      seen.add(identity);
      items.push({ ...locator, ...selection });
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
          ("owner" in range && range.owner && event.kind === "evidence" && event.id === range.owner.message)))) changed = true;
  });
  return { changed: () => changed, release };
}
