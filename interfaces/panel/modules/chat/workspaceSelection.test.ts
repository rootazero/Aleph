import { expect, test } from "nsh/test";
import { createTranslator } from "../../i18n";
import { canQuote, sameBinding, type Selection, workspaceFeedback, selectedCells, includesRange } from "./workspaceSelection";
import { withDesignFeedback, type DraftFile } from "./draftAttachments";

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

const grid = { rows: ["r1", "r2", "r3"], columns: ["a", "b", "c"] };
const single = { type: "cells" as const, rows: ["r1"], columns: ["a"] };
const key = { session: "s", kind: "sheet" as const, id: "test" };
const file = (count: number, instance = "one"): DraftFile => ({ id: 1, owner: "owner", selection: {
  instance, summary: "A1", ref: { key, revision: "1", selection: { ...single, rows: Array.from({ length: count }, (_, i) => `r${i + 1}`) } },
} });

test("sheet feedback preserves single and reversed ranges without cell contents", () => {
  expect(selectedCells(grid, ["r1", "a"])).toEqual(single);
  expect(selectedCells(grid, ["r1", "a"], ["r2", "b"])).toEqual({ type: "cells", rows: ["r1", "r2"], columns: ["a", "b"] });
  expect(selectedCells(grid, ["r1", "a"], ["missing", "b"])).toBe(undefined);
  expect(includesRange(grid, { ...single, columns: ["a", "c"] })).toBe(false);
  expect(withDesignFeedback("正文", [file(1)])).toBe("正文");
  expect(workspaceFeedback([file(1)], "正文", "s", "owner")).toEqual({ type: "workspace_feedback", text: "正文", selection: { version: 1,
    items: [{ key, revision: "1", session_instance: "one", component: "grid", range: single }] } });
});

test("sheet feedback rejects a whole stale, mixed or oversized batch", () => {
  const batch = Array.from({ length: 8 }, () => file(32));
  expect(workspaceFeedback(batch, "Review", "s", "owner")?.selection.items.length).toBe(8);
  for (const files of [[...batch, file(1)], [file(255), file(2)], [file(1), file(1, "two")], [file(1), { id: 2, size: 0, encoded: { name: "a", mime_type: "text/plain", data: "" } }]]) {
    expect(workspaceFeedback(files, "Review", "s", "owner")).toBe(undefined);
  }
  expect(workspaceFeedback(batch, "Review", "s", "other")).toBe(undefined);
  expect(workspaceFeedback(batch, "Review", "other", "owner")).toBe(undefined);
});


test("sheet feedback localizes the range, receipt and expired selection", () => {
  const en = createTranslator(() => "en"), zh = createTranslator(() => "zh-Hans");
  const args = { id: "weekly", cell: "A1:B2", revision: "7" };
  expect(en("workbench.panel.sheet_reference", args)).toBe("Sheet · weekly · A1:B2 · v7");
  expect(zh("workbench.panel.sheet_reference", args)).toBe("表格 · weekly · A1:B2 · v7");
  expect(zh("chat.panel.team_check_receipt")).toBe("查询回执");
  expect(zh("workbench.panel.selection_unavailable")).toBe("选区已失效，请重新选择。");
});

test("diff feedback rejects mixed versions, wrong owners and oversized ranges", () => {
  const diff = (end: number, session = "s"): DraftFile => ({ id: 2, owner: "owner", selection: {
    instance: "one", summary: "After", ref: { key: { ...key, kind: "surface" }, revision: "1", selection: {
      type: "lines", owner: { session, run: "run", message: "s:2", call: "call" }, reference: "r0",
      side: "after", path: "src/login.rs", version: "a".repeat(64), start: 1, end,
    } },
  } });
  expect(workspaceFeedback([diff(256)], "Review", "s", "owner")?.selection.version).toBe(2);
  for (const files of [[diff(1), file(1)], [file(1), diff(1)], [diff(256), diff(1)], [diff(0)], [diff(1, "other")]]) {
    expect(workspaceFeedback(files, "Review", "s", "owner")).toBe(undefined);
  }
  expect(workspaceFeedback([diff(1)], "/run", "s", "owner")).toBe(undefined);
  expect(workspaceFeedback([diff(1)], "Review", "s", "revoked")).toBe(undefined);
});
