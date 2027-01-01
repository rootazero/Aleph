import { expect, test } from "nsh/test";
import type { PanelSdk } from "../../shell/sdk";
import { applicationReceipt, createHistoryResults, appendFeedback, evidenceRow, referenceState, toolObjects, type EvidenceRef, type ResultLink, type ResultRef } from "./workspaceReferences";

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
  const ref: ResultRef = { type: "evidence", session: "s", run: "run", message: "msg", call: "a" };
  const a = { key: "msg", run_id: "run", tool_call_id: "a" };
  const b = { ...a, tool_call_id: "b" };
  expect(referenceState(ref, null)).toBe("evidence");
  const missing = { type: "evidence", session: "s", run: "run", message: "msg" } as const;
  expect(evidenceRow(missing as EvidenceRef, "s", [a, b])).toBe(null);
  expect(evidenceRow(missing as EvidenceRef, "s", [a])).toBe(null);
  expect(evidenceRow(ref, "s", [])).toBe(null);
  expect(evidenceRow(ref, "s", [b])).toBe(null);
  expect(evidenceRow(ref, "s", [a, { ...a }])).toBe(null);
  expect(evidenceRow({ ...ref, call: "b" }, "s", [a, b])).toBe(b);
  expect(evidenceRow(ref, "other", [a])).toBe(null);
  expect(evidenceRow(ref, "s", [{ ...a, run_id: "next" }])).toBe(null);
  expect(evidenceRow(ref, "s", [{ ...a, key: "new" }])).toBe(null);
});

const owner: EvidenceRef = { type: "evidence", session: "会话/s", run: "r-1:_0.", message: "消息/1", call: "c" };
function matchEvidence(ref: EvidenceRef) {
  const row = { key: ref.message, run_id: ref.run, tool_call_id: ref.call };
  return evidenceRow(ref, ref.session, [row]);
}
for (const field of ["session", "run", "message", "call"] as const) {
  test(`workspace evidence rejects malformed ${field} even when the row agrees`, () => {
    for (const value of [undefined, null, false, 42, {}, ["a"], "", "  ", "id[redacted]", "***REDACTED***"]) {
      expect(matchEvidence({ ...owner, [field]: value } as EvidenceRef)).toBe(null);
    }
  });
}
for (const field of ["run", "call"] as const) {
  test(`workspace evidence validates the exact ${field} address`, () => {
    expect(matchEvidence({ ...owner, [field]: "a".repeat(256) })?.key).toBe(owner.message);
    for (const value of ["a".repeat(257), "a/b", "a ", "a\n", "工具"]) {
      expect(matchEvidence({ ...owner, [field]: value })).toBe(null);
    }
  });
}
test("workspace evidence rejects malformed runtime inputs", () => {
  const row = { key: owner.message, run_id: owner.run, tool_call_id: owner.call };
  expect(evidenceRow(null as unknown as EvidenceRef, owner.session, [row])).toBe(null);
  expect(evidenceRow({ ...owner, type: "object" } as unknown as EvidenceRef, owner.session, [row])).toBe(null);
  expect(evidenceRow(owner, owner.session, [null as unknown as typeof row])).toBe(null);
  expect(evidenceRow(owner, owner.session, {} as typeof row[])).toBe(null);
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
test("application receipt requires a complete original instance and an exact published revision", () => {
  const key = { session: "s", kind: "application", id: "loan" };
  const output = { key, request_id: "publish", revision: "18446744073709551615", session_instance: "one" };
  let access = { grant: "original", instance: "one" };
  const parse = (value: unknown, tool = "workspace_document", call = "call") =>
    applicationReceipt("s", tool, "run", call, value, access, () => access);
  const link = parse(JSON.stringify(output));
  expect(link?.ref).toEqual({ type: "application", key, revision: output.revision });
  expect(link?.instance).toBe("one");
  expect(link?.current?.()).toBe(true);
  access = { ...access, grant: "reissued" };
  expect(link?.current?.()).toBe(false);
  for (const revision of [undefined, 1, "", "0", "01", "+1", "1.0", "1e1", "18446744073709551616"]) expect(parse({ ...output, revision })).toBe(null);
  for (const value of [null, [output], { ...output, truncated: true }, JSON.stringify(output).slice(0, -1),
    { ...output, session_instance: "two" }, { ...output, session_instance: undefined }, { ...output, request_id: "" },
    { ...output, key: { ...key, kind: "sheet" } }, { ...output, key: { ...key, session: "other" } }]) expect(parse(value)).toBe(null);
  expect(parse(output, "shell")).toBe(null);
  expect(parse(output, "workspace_document", "")).toBe(null);
  expect(toolObjects("s", "workspace_document", output)).toEqual([]);
});

for (const mode of ["collision", "revocation", "truncated", "expired", "failed"]) test(`history rejects application receipt after ${mode}`, async () => {
  const output = JSON.stringify({ key: { session: "s", kind: "application", id: "loan" }, request_id: "publish", revision: "1", session_instance: "one" });
  let grant = "original";
  const sdk = { active: () => true, invoke: async () => {
    if (mode === "revocation") grant = "reissued";
    return { tool_call_id: "publish", offset: 0, text: output, total_bytes: output.length + Number(mode === "truncated"),
      source: mode === "expired" ? "expired" : "inline", truncated: mode === "truncated" };
  } } as unknown as PanelSdk;
  const opened: string[] = [];
  const scope = {};
  const history = createHistoryResults(sdk, () => "s", () => scope, link => opened.push(link.ref.key.id), () => opened.push("missing"),
    () => 1, () => ({ grant, instance: "one" }));
  const call = { run_id: "run", call_id: "publish", name: "workspace_document", status: mode === "failed" ? "failed" : "succeeded", delivery_missing: false, observed_through: 4 };
  history.add([{ message_id: "message", tool_call: call }]);
  if (mode === "collision") history.add([{ message_id: "other", tool_call: { ...call, name: "shell" } }]);
  await history.restore("run", "publish");
  expect(opened).toEqual(["missing"]);
});

for (const instance of ["one", undefined]) test(`history binds sheet before delayed output with instance ${instance}`, async () => {
  const output = JSON.stringify({ key, request_id: "write", revision: "1" });
  let live = "one";
  const sdk = { active: () => true, invokeOnConnection: async () => ({ session_instance: live, keys: [key] }), invoke: async () => {
    live = "two";
    return { tool_call_id: "write", offset: 0, text: output, total_bytes: output.length, source: "inline", truncated: false };
  } } as unknown as PanelSdk;
  const opened: string[] = [];
  const scope = {};
  const history = createHistoryResults(sdk, () => "s", () => scope, link => opened.push(link.instance!), () => opened.push("missing"),
    () => 1, () => null, () => instance);
  history.add([{ message_id: "delivery", tool_call: { run_id: "run", call_id: "write", name: "workspace_document", status: "succeeded", delivery_missing: false, observed_through: 4 } }]);
  await history.restore("run", "write");
  expect(opened).toEqual([instance ? "missing" : "one"]);
});

test("history cannot replace a missing legacy directory after reading output", async () => {
  const output = JSON.stringify({ key, revision: "1" });
  let reads = 0;
  const sdk = { active: () => true, invokeOnConnection: async () => ++reads === 1 ? null : { session_instance: "two", keys: [key] },
    invoke: async () => ({ tool_call_id: "write", offset: 0, text: output, total_bytes: output.length, source: "inline", truncated: false }) } as unknown as PanelSdk;
  const scope = {};
  const opened: string[] = [];
  const history = createHistoryResults(sdk, () => "s", () => scope, link => opened.push(link.instance!), () => opened.push("missing"), () => 1);
  history.add([{ message_id: "delivery", tool_call: { run_id: "run", call_id: "write", name: "workspace_document", status: "succeeded", delivery_missing: false, observed_through: 4 } }]);
  await history.restore("run", "write");
  expect(opened).toEqual(["missing"]);
  expect(reads).toBe(1);
});

for (const stage of ["output", "summary"]) for (const cause of ["call", "overflow"]) test(`history conflict invalidates a selection during ${stage} until clear · ${cause}`, async () => {
  const output = JSON.stringify({ key: { session: "s", kind: "application", id: "loan" }, request_id: "publish", revision: "1", session_instance: "one" });
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let reads = 0;
  const sdk = { active: () => true, invoke: async () => {
    reads++;
    await gate;
    return { tool_call_id: "publish", offset: 0, text: output, total_bytes: output.length, source: "inline", truncated: false };
  } } as unknown as PanelSdk;
  const scope = {};
  const opened: ResultLink[] = [];
  const history = createHistoryResults(sdk, () => "s", () => scope, link => opened.push(link), () => {}, () => 1,
    () => ({ grant: "grant", instance: "one" }));
  const call = { run_id: "run", call_id: "publish", name: "workspace_document", status: "succeeded", delivery_missing: false, observed_through: 4 };
  const messages = [{ message_id: "message", tool_call: call }];
  history.add(messages);
  const pending = history.restore("run", "publish");
  if (stage === "summary") {
    release();
    await pending;
    expect(opened[0]?.current?.()).toBe(true);
  }
  if (cause === "call") history.block("run", "publish");
  else {
    history.block("run", "unmatched", 200);
    for (let i = 0; i < 199; i++) history.block("other", `conflict-${i}`, 200);
    expect(history.calls("run")).toEqual(["publish"]);
    history.block("other", "last", 200);
  }
  release();
  await pending;
  expect(opened.length).toBe(stage === "output" ? 0 : 1);
  if (stage === "summary") expect(opened[0]?.current?.()).toBe(false);
  history.add([{ message_id: "message", tool_call: { ...call, observed_through: 5 } }]);
  expect(history.calls("run")).toEqual([]);
  await history.restore("run", "publish");
  expect(reads).toBe(1);
  history.clear();
  history.add(messages);
  expect(history.calls("run")).toEqual(["publish"]);
});

test("duplicate pending conflict cannot evict another address before history arrives", () => {
  const history = createHistoryResults({} as PanelSdk, () => "s", () => null, () => {}, () => {}, () => 1);
  for (const call of ["first", "second", "second"]) history.block("run", call, 2);
  history.add(["first", "second", "safe"].map(call_id => ({ message_id: call_id, tool_call: {
    run_id: "run", call_id, name: "workspace_document", status: "succeeded", delivery_missing: false, observed_through: 4,
  } })));
  expect(history.calls("run")).toEqual(["safe"]);
});

for (const overflow of ["address", "run"]) test(`history conflict ${overflow} overflow fails closed until window reset`, async () => {
  const scope = {};
  let reads = 0;
  const sdk = { active: () => true, invoke: async () => { reads++; } } as unknown as PanelSdk;
  const history = createHistoryResults(sdk, () => "s", () => scope, () => {}, () => {}, () => 1);
  const message = (run_id: string, call_id: string) => ({ message_id: `${run_id}-${call_id}`, tool_call: {
    run_id, call_id, name: "canvas", status: "succeeded", delivery_missing: false, observed_through: 4,
  } });
  const messages = [message("old", "publish"), message("old", "safe"), message("other", "safe")];
  history.add([message("other", "safe")]);
  history.block("old", "publish", 200);
  for (let i = 0; i < 200; i++) history.block(`run-${i}`, "publish", 200);
  expect(history.calls("other")).toEqual(["safe"]);
  if (overflow === "run") {
    for (let i = 200; i < 399; i++) history.block(`run-${i}`, "publish", 200);
    expect(history.calls("other")).toEqual(["safe"]);
    history.block("last", "publish", 200);
    expect(history.calls("other")).toEqual([]);
  }
  history.add(messages);
  expect(history.calls("old")).toEqual([]);
  await history.restore("old", "publish");
  expect(reads).toBe(0);
  expect(history.calls("other")).toEqual(overflow === "run" ? [] : ["safe"]);
  history.clear();
  history.add(messages);
  expect(history.calls("old")).toEqual(["publish", "safe"]);
  expect(history.calls("other")).toEqual(["safe"]);
});
