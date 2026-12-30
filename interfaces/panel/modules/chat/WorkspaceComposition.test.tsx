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
