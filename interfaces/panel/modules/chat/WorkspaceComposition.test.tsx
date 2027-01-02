import { canQuote, designPick } from "./workspaceSelection";
import { evidenceLines, type EvidenceOwner } from "./workspaceReferences";
import { containsLines, evidenceChanges } from "./EvidenceView";
import { expect, test } from "nsh/test";
import { indexComposition } from "./WorkspaceComposition";
import type { Surface } from "./CatalogView";

const ref = { id: "ref", key: { kind: "document" as const, session: "s", id: "doc" }, revision: "2", available: true };
const source = { ...ref, rows: [["private"]] };
const surface: Surface = { kind: "surface", catalog_version: 2, complete: true, surface_kind: "dashboard", layout: [{ id: "p" }],
  inputs: {}, references: [ref], components: [{ id: "p", type: "embed", role: "paragraph", reference: "ref" }] };

test("composition validates current role, version and source before rendering", () => {
  expect(indexComposition(surface, [source]).canMove("p")).toBe(true);
  expect(indexComposition(surface, [source]).items.get("p")?.source?.rows).toEqual(source.rows);
  for (const sources of [[], [{ ...source, revision: "1" }], [{ ...source, key: { ...ref.key, session: "other" } }]]) {
    expect(indexComposition(surface, sources).canMove("p")).toBe(false);
    expect(indexComposition(surface, sources).items.get("p")?.source).toBe(undefined);
  }
  for (const change of [{ catalog_version: 1 }, { references: [{ ...ref, available: false }] }, ...["grid", "unknown", "price_chart", "diagnostic", "diff", "verification", "design"].map(role => ({ components: [{ ...surface.components[0], role }] }))]) {
    const index = indexComposition({ ...surface, ...change } as Surface, [source]);
    expect(index.items.get("p")?.source).toBe(undefined);
    expect(index.blocked).toBe(true);
  }
});

test("composition rejects mismatched host bindings even when the projection is current", () => {
  const binding = { ...ref.key, endpoint: "local", subject: "me", project: "p", generation: "one", instance: "i", revision: "3" };
  const index = indexComposition(surface, [{ ...source, binding }]);
  expect(index.blocked).toBe(true);
  expect(index.items.get("p")?.source).toBe(undefined);
});

test("composition limits simulated summaries to matching simulation data", () => {
  const simulation = { ...ref, key: { ...ref.key, kind: "simulation" as const } };
  for (const role of ["price_chart", "risk_table"] as const) {
    const view: Surface = { ...surface, references: [simulation], components: [{ id: "p", type: "embed", role, reference: ref.id }] };
    const summary = { ...simulation, rows: [["ABC", "1", "10"]] };
    expect(indexComposition(view, [summary]).items.get("p")?.source).toEqual(summary);
    expect(indexComposition(view, [source]).items.get("p")?.source).toBe(undefined);
  }
});


test("workspace evidence keeps run and line", () => {
  const owner: EvidenceOwner = { session: "s", message: "s:21", call: "c", run: "second" };
  const versions = { before: "a".repeat(64), after: "b".repeat(64) };
  const change = { path: "src/login.rs", kind: "modified", versions, added: 1, removed: 1,
    hunks: [{ old_start: 42, new_start: 43, lines: [{ tag: "del", text: "old" }, { tag: "add", text: "new" }] }] };
  for (const split of [true, false]) {
    const records = evidenceChanges(owner, [change, { ...change, path: "test/login.rs" }], false, split);
    const late = evidenceChanges({ ...owner, run: "first" }, [change], false, split);
    const all = [...records, ...late];
    const record = evidenceLines(owner, all, change.path)!;
    expect(record.owner.run).toBe("second");
    expect(record.versions).toEqual(versions);
    expect(split ? record.change.pairs[0].old?.old_no : record.change.lines[0].old_no).toBe(42);
    expect(split ? record.change.pairs[0].new?.new_no : record.change.lines[1].new_no).toBe(43);
    for (const field of ["session", "message", "call", "run"]) {
      expect(evidenceLines({ ...owner, [field]: "other" }, all, change.path)).toBe(null);
    }
    expect(evidenceLines(owner, all, "login.rs")).toBe(null);
    expect(evidenceLines(owner, [...all, record], change.path)).toBe(null);
    expect(evidenceChanges(owner, [{ ...change, versions: undefined }], false, split)).toEqual([]);
    expect(evidenceChanges(owner, [change, change], false, split)).toEqual([]);
  }
});

test("workspace evidence requires a complete current v2 binding and a unique source", () => {
  const reference = { ...ref, key: { ...ref.key, kind: "evidence" as const } };
  const body: Surface = { ...surface, references: [reference], components: [{ id: "p", type: "embed", role: "diff", reference: "ref" }] };
  const owner = { session: "s", run: "r", message: "doc", call: "c" };
  const item = { ...reference, owner };
  for (const change of [{ complete: false }, { catalog_version: 1 as const }, { references: [reference, reference] },
    { references: [{ ...reference, available: false }] }]) {
    expect(indexComposition({ ...body, ...change }, [item]).items.get("p")?.source).toBe(undefined);
  }
  for (const sources of [[], [item, item], [{ ...item, available: false }], [{ ...item, revision: "1" }],
    ...[{ session: "different" }, { run: "" }, { call: " " }, { message: "different" }].map(fields => [{ ...item, owner: { ...owner, ...fields } }])]) {
    expect(indexComposition(body, sources).items.get("p")?.source).toBe(undefined);
  }
  expect(indexComposition(body, [item]).items.get("p")?.source).toEqual(item);
});

test("workspace evidence verifies side coordinates after an earlier insertion", () => {
  const owner = { session: "s", run: "second", message: "s:21", call: "c" };
  const versions = { before: "a".repeat(64), after: "b".repeat(64) };
  const change = { path: "src/login.rs", kind: "modified", versions, added: 2, removed: 1, hunks: [
    { old_start: 2, new_start: 2, lines: [{ tag: "add", text: "inserted" }] },
    { old_start: 42, new_start: 43, lines: [{ tag: "del", text: "old" }, { tag: "add", text: "new" }] },
  ] };
  const source = { owner, changes: [change] };
  const before = { type: "lines", reference: "r0", owner, path: change.path, side: "before", version: versions.before, start: 42, end: 42 } as const;
  const after = { ...before, side: "after", version: versions.after, start: 43, end: 43 } as const;
  expect(containsLines(source, before)).toBe(true);
  expect(containsLines(source, after)).toBe(true);
  expect(containsLines(source, { ...after, start: 42 })).toBe(false);
  expect(containsLines(source, { ...before, version: versions.after })).toBe(false);
  expect(containsLines(source, { ...before, path: "login.rs" })).toBe(false);
  expect(containsLines(source, { ...before, owner: { ...owner, run: "first" } })).toBe(false);
  expect(containsLines({ owner, changes: [{ ...change, hunks: change.hunks.slice(1), added: 1 }] }, after)).toBe(false);
});

test("design selection remains bound to one saved element in the original draft", () => {
  const a = { endpoint: "local", subject: "user", project: "p", generation: "1", session: "s", instance: "i",
    kind: "design_draft", id: "A", revision: "2" };
  const pick = designPick(a, "main", ["title"]);
  expect(canQuote(pick, a)).toBe(true);
  for (const change of [{ id: "B" }, { revision: "3" }, { instance: "new" }, { endpoint: "remote" }]) {
    expect(canQuote(pick, { ...a, ...change })).toBe(false);
  }
  for (const ids of [[], [" "], ["title", "other"]]) expect(canQuote(designPick(a, "main", ids), a)).toBe(false);
});
