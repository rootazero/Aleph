import { expect, test } from "nsh/test";
import { canQuote, sameBinding, type Selection } from "./workspaceSelection";

test("selection_stays_with_source", () => {
  const source = { endpoint: "local", subject: "me", project: "p", generation: "g1", session: "s", instance: "i", kind: "sheet", id: "a", revision: "5" };
  const pick: Selection = { source, component: "table", range: { type: "cells", rows: ["r"], columns: ["c"] } };
  expect(canQuote(pick, null)).toBe(false);
  for (const key of Object.keys(source)) {
    const changed = { ...source, [key]: "6" };
    expect(sameBinding(source, changed)).toBe(false);
    expect(canQuote(pick, changed)).toBe(false);
  }
  expect(canQuote(pick, { ...source })).toBe(true);
  expect(canQuote({ ...pick, range: { type: "cells", rows: [], columns: ["c"] } }, source)).toBe(false);
});

test("ranges keep decimal precision and reject malformed or unrelated targets", () => {
  const base = { endpoint: "local", subject: "me", project: "p", generation: "g1", session: "s", instance: "i", id: "a", revision: "5" };
  const valid = (kind: string, range: Selection["range"]) => {
    const source = { ...base, kind };
    return canQuote({ source, component: "c", range }, source);
  };
  const time = { type: "time" as const, symbol: "ABC", start: "9007199254740992", end: "9007199254740993" };
  expect(valid("simulation", time)).toBe(true);
  expect(valid("simulation", { ...time, start: time.end, end: time.start })).toBe(false);
  expect(valid("sheet", time)).toBe(false);
  expect(valid("document", { type: "paragraph", block: "p" })).toBe(true);
  expect(valid("design_draft", { type: "shape", elements: [""] })).toBe(false);
  expect(valid("evidence", { type: "lines", file: "a", side: "new", first: 8, last: 7 })).toBe(false);
});
