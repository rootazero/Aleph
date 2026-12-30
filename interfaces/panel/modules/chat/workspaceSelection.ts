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
    case "shape": return current.kind === "design_draft" && validIds(r.elements);
    default: return false;
  }
}
