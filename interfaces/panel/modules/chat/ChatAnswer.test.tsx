import { expect, test } from "nsh/test";
import { answerFactor, scaleRows, withAnswerEdits, type AnswerRow } from "./ChatAnswer";
import { drawSeries } from "./TradeChart";

test("structured chat answer admits only safe decimal trial values", () => {
  for (const value of ["", "-1", "1.2", "1e2", "+1", " 1", "1\n", "10001", "９", "9".repeat(400)]) {
    expect(answerFactor(value)).toBe(null);
  }
  expect(answerFactor("00000")).toBe(0);
  expect(answerFactor("10000")).toBe(10000);
  const rows = [{ label: "A", value: -7 }, { label: "A", value: 0 }];
  expect(scaleRows(rows, 3).map(row => row.value)).toEqual([-21, 0]);
  expect(scaleRows(rows, null)).toEqual([]);
  expect(scaleRows([{ label: "max", value: Number.MAX_SAFE_INTEGER }], 2)).toEqual([]);
});

test("structured chat answer plots centered singletons, zero and negative values in reading order", () => {
  const points: number[][] = [];
  const record = (x: number, y: number) => points.push([x, y]);
  const pen = { beginPath() {}, moveTo: record, lineTo: record, fillRect() {}, stroke() {} };
  drawSeries(pen, [], 90, 100);
  drawSeries(pen, [0], 90, 100);
  drawSeries(pen, [-4, 0, 4], 90, 100);
  expect(points).toEqual([[45, 50], [15, 90], [45, 50], [75, 10]]);
});

test("structured chat answer retains drafts through commit but isolates distinct history messages", () => {
  const row: AnswerRow = { kind: "answer", key: "answer/one", answer: {
    run_id: "run", revision: "1", session_instance: "one", block: {
      id: "estimate", catalog_version: 2, complete: true, fallback: "Estimate", series: [],
      inputs: {}, layout: [{ id: "qty" }], components: [{ id: "qty", type: "input", label: "Quantity" }],
    },
  } };
  const live = withAnswerEdits(row);
  live.edits!.set(new Map([["qty", { text: "7", accepted: "7" }]]));
  const changed = (component: AnswerRow["answer"]["block"]["components"][number]) => ({ ...row, source_seq: "42",
    answer: { ...row.answer, block: { ...row.answer.block, components: [component] } } });
  expect(withAnswerEdits(changed({ id: "qty", type: "input", label: "Duration" }), live).edits!().size).toBe(0);
  const table = withAnswerEdits(changed({ id: "qty", type: "table", reference: "prices" }));
  expect(withAnswerEdits(changed({ id: "qty", type: "table", reference: "costs" }), table).edits === table.edits).toBe(false);
  const other = { ...row, key: "answer/two", answer: { ...row.answer, session_instance: "two" } };
  expect(withAnswerEdits(other, live).edits!().size).toBe(0);
  const committed = withAnswerEdits({ ...row, source_seq: "42" }, live);
  expect(committed.edits!().get("qty")?.text).toBe("7");
  expect(withAnswerEdits({ ...row, source_seq: "43" }, committed).edits!().size).toBe(0);
});
