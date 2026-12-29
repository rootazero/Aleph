import { expect, test } from "nsh/test";
import type { PanelSdk } from "../../shell/sdk";
import { createHistoryResults, appendFeedback, evidenceRow, referenceState, toolObjects, type ResultRef } from "./workspaceReferences";

const key = { session: "s", kind: "sheet" as const, id: "original" };
test("historical result keeps provenance", () => {
  expect(referenceState({type:"object", key, revision:"3"}, "5")).toBe("changed");
  expect(referenceState({type:"object", key}, null)).toBe("missing");
  expect(referenceState({type:"object", key}, "5")).toBe("current");
  expect(referenceState({type:"object", key, revision:"5"}, "5")).toBe("current");
  const result = { key, request_id: "request", revision: "3", title: "Budget" };
  expect(toolObjects("s", "workspace_document", JSON.stringify(result))).toEqual([{ type: "object", key, revision: "3" }]);
  expect(toolObjects("another", "workspace_document", result)).toEqual([]);
  expect(toolObjects("s", "shell", result)).toEqual([]);
  expect(toolObjects("s", "workspace_document", { title: "Budget" })).toEqual([]);
  expect(toolObjects("s", "canvas", { action: "apply", canvas_id: "art" })).toEqual([
    { type: "object", key: { session: "s", kind: "canvas", id: "art" } },
  ]);
});

test("workspace evidence requires the original message, run, session and unique call", () => {
  const ref: ResultRef = { type: "evidence", session: "s", run: "run", message: "msg" };
  const a = { key: "msg", run_id: "run", tool_call_id: "a" };
  const b = { ...a, tool_call_id: "b" };
  expect(referenceState(ref, null)).toBe("evidence");
  expect(evidenceRow(ref, "s", [a, b])).toBe(null);
  expect(evidenceRow({ ...ref, call: "b" }, "s", [a, b])).toBe(b);
  expect(evidenceRow(ref, "other", [a])).toBe(null);
  expect(evidenceRow(ref, "s", [{ ...a, run_id: "next" }])).toBe(null);
  expect(evidenceRow(ref, "s", [{ ...a, key: "new" }])).toBe(null);
});

test("workspace selection keeps composer", () => {
  expect(appendFeedback("未发", "A1")).toBe("未发\nA1");
  expect(appendFeedback("", "A1")).toBe("A1");
  expect(appendFeedback("未发", "")).toBe("未发");
});


for (const change of ["none", "manual navigation", "close"]) test(`history restore respects navigation during output read · ${change}`, async () => {
  let navigation = 1;
  const scope = {};
  const output = JSON.stringify({ action: "create", canvas_id: "A" });
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const sdk = { active: () => true, invoke: async () => {
    await pending;
    return { tool_call_id: "draw", offset: 0, text: output, total_bytes: output.length, source: "inline", truncated: false };
  } } as unknown as PanelSdk;
  const opened: string[] = [];
  const history = createHistoryResults(sdk, () => "s", () => scope, link => opened.push(link.ref.key.id), () => opened.push("missing"), () => navigation);
  history.add([{ message_id: "message", tool_call: { run_id: "run", call_id: "draw", name: "canvas", status: "succeeded", delivery_missing: false, observed_through: 4 } }]);
  const request = history.restore("run", "draw");
  if (change !== "none") navigation++;
  release();
  await request;
  expect(opened).toEqual(change === "none" ? ["A"] : []);
});
