import { expect, test } from "nsh/test";
import { createTranslator } from "../../i18n";
import type { ResearchSnapshot } from "./research";
import { createChatSends, type PanelSdk } from "../../shell/sdk";
import { canQuote, currentSource, researchSelection, watchSelectionRevisions, sourceGrant, sameBinding, type Selection, workspaceFeedback, selectedCells, includesRange } from "./workspaceSelection";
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

const paragraph = { type: "paragraph" as const, block: "chosen" };
const time = { type: "time" as const, symbol: "AAA", start: "9007199254740993", end: "18446744073709551615" };
const sourceFile = (kind: "document" | "simulation", instance = "one", id = "doc") => {
  const range = kind === "document" ? paragraph : time;
  const ref = { key: { session: "s", kind, id }, revision: "9007199254740999", selection: { ...range, text: "not selected", other: 13 } };
  return { id: 1, owner: "owner", selection: { instance, summary: "do not disclose", ref } };
};

for (const kind of ["document", "simulation"] as const) test(`workspaceFeedback v3 ${kind} whitelists exact locators`, () => {
  const sample = sourceFile(kind), { ref } = sample.selection;
  const range = kind === "document" ? paragraph : time;
  const encode = (samples: DraftFile[]) => workspaceFeedback(samples, "Review", "s", "owner");
  expect(encode([sample])).toEqual({ type: "workspace_feedback", text: "Review", selection: { version: 3, items: [
    { key: ref.key, revision: ref.revision, component: kind === "document" ? "paragraph" : "chart", range, session_instance: "one" },
  ] } });
  expect(withDesignFeedback("Review", [sample])).toBe("Review");
  const batch = Array.from({ length: 8 }, (_, i) => sourceFile(kind, "one", String(i)));
  expect(encode(batch)?.selection.items.length).toBe(8);
  for (const other of [file(1), sample, sourceFile(kind, "two", "other"), sourceFile(kind === "document" ? "simulation" : "document")]) {
    expect(encode([sample, other])).toBe(undefined);
    expect(encode([other, sample])).toBe(undefined);
  }
  expect(encode([...batch, sample])).toBe(undefined);
  for (const revision of ["0", "01", "18446744073709551616"]) {
    expect(encode([{ ...sample, selection: { ...sample.selection, ref: { ...ref, revision } } }])).toBe(undefined);
  }
  for (const bad of kind === "document" ? [{ block: " " }] : [
    { end: "18446744073709551616" }, { start: "090" }, { end: "9" }, { start: 90 },
    { symbol: "" }, { symbol: " AAA" }, { symbol: "A\"A" }, { symbol: "A\nA" },
  ]) {
    const selection = { ...range, ...bad } as typeof range;
    expect(encode([{ ...sample, selection: { ...sample.selection, ref: { ...ref, selection } } }])).toBe(undefined);
  }
  expect(encode([{ ...sample, owner: "revoked" }])).toBe(undefined);
  expect(workspaceFeedback([sample], "Review", "other", "owner")).toBe(undefined);
});

for (const view of ["document", "trade"] as const) test(`workspaceFeedback v3 ${view} checks live grant and readback`, async () => {
  const isDocument = view === "document";
  const { ref } = sourceFile(isDocument ? "document" : "simulation").selection;
  const state = { state: "connected", subject: "me", endpoint: "ipc", live_events: true, workspace_v1: true,
    workspace_selection_v3: true, workspace_selection_v3_paragraph: !isDocument, workspace_selection_v3_time: isDocument };
  const blocks = [{ kind: "paragraph", id: paragraph.block, text: "Selected" }];
  const bars = [time.start, time.end].map(timestamp => ({ symbol: time.symbol, timestamp }));
  const document = { key: ref.key, revision: ref.revision, body: { kind: ref.key.kind, blocks, bars, cursor: bars.length } };
  let generation = 0, enabled = true, reads = 0, revoke = false;
  const sdk = { connection: () => state, active: () => true, generation: 1, workspaceGeneration: () => 1,
    sourceGrantGeneration: () => generation, workspaceViews: () => enabled ? [{ id: view, status: "enabled" }] : [],
    invokeOnConnection: async (method: string, params: unknown) => {
      reads++;
      if (revoke) generation++;
      expect(method).toBe("workbench.get");
      expect(params).toEqual({ key: ref.key, presentation: "editor" });
      return { session_instance: "one", document, can_edit: false };
    } } as unknown as PanelSdk;
  expect(sourceGrant(sdk, "s", view)).toBe(null);
  expect(await currentSource(sdk, ref, "one")).toBe(false);
  expect(reads).toBe(0);
  state.workspace_selection_v3_paragraph = state.workspace_selection_v3_time = true;
  const grant = sourceGrant(sdk, "s", view);
  expect(!!grant).toBe(true);
  state.workspace_selection_v3 = false;
  expect(sourceGrant(sdk, "s", view)).toBe(null);
  state.workspace_selection_v3 = true;
  enabled = false;
  expect(sourceGrant(sdk, "s", view)).toBe(null);
  enabled = true;
  generation++;
  expect(sourceGrant(sdk, "s", view) === grant).toBe(false);
  expect(await currentSource(sdk, ref, "one")).toBe(true);
  expect(await currentSource(sdk, ref, "two")).toBe(false);
  expect(await currentSource(sdk, { ...ref, revision: "2" }, "one")).toBe(false);
  revoke = true;
  expect(await currentSource(sdk, ref, "one")).toBe(false);
  revoke = false;
  blocks[0].text = " ";
  document.body.cursor = 1;
  expect(await currentSource(sdk, ref, "one")).toBe(false);
  blocks[0].text = "Selected";
  document.body.cursor = bars.length;
  blocks[0].kind = "title";
  bars[0].symbol = "BBB";
  expect(await currentSource(sdk, ref, "one")).toBe(false);
});

const evidence = { type: "evidence" as const, run_id: "run", source_id: "second", digest: "a".repeat(64) };
const studyKey = { session: "s", kind: "research" as const, id: "study" };
const studyRef = { key: studyKey, revision: "7", selection: evidence };
const studyFile = { id: 3, owner: "owner", selection: { instance: "one", summary: "Private", ref: studyRef } };

test("workspaceFeedback v4 serializes one exact research locator only", () => {
  const encode = (files: DraftFile[]) => workspaceFeedback(files, "Review", "s", "owner");
  const ref = { ...studyRef, key: { ...studyKey, title: "secret" }, selection: { ...evidence, excerpt: "private", locator: "url" } };
  expect(encode([{ ...studyFile, selection: { ...studyFile.selection, ref } }])).toEqual({ type: "workspace_feedback", text: "Review",
    selection: { version: 4, items: [{ key: studyKey, revision: "7", component: "evidence", range: evidence, session_instance: "one" }] } });
  for (const other of [studyFile, sourceFile("document"), file(1)]) {
    expect(encode([studyFile, other])).toBe(undefined);
    expect(encode([other, studyFile])).toBe(undefined);
  }
  for (const change of [{ digest: "F".repeat(64) }, { run_id: " " }, { source_id: "中".repeat(2731) }, { source_id: "<".repeat(6000) }]) {
    const ref = { ...studyRef, selection: { ...evidence, ...change } };
    expect(encode([{ ...studyFile, selection: { ...studyFile.selection, ref } }])).toBe(undefined);
  }
});

test("workspaceFeedback v4 requires current explicit unambiguous public research projection", async () => {
  const state = { state: "connected", subject: "me", endpoint: "ipc", live_events: true, workspace_v1: true,
    workspace_selection_v2: true, workspace_selection_v3: true, workspace_selection_v3_time: true, workspace_selection_v4: false };
  const source = { id: "second", locator: "url", title: "secret", excerpt: "private", digest: evidence.digest, private: false, lead_only: false, excluded: false, superseded: false };
  const snapshot = { session_key: "s", study_id: "study", run_id: "run", revision: "7", selection_source_ids: ["second"], sources: [{ ...source, id: "first" }, source] };
  const study = snapshot as ResearchSnapshot;
  expect(researchSelection(study, "first", createTranslator(() => "en"))).toBe(undefined);
  expect(researchSelection(study, "second", createTranslator(() => "en"))).toEqual({ ref: studyRef, summary: "Research source 2 · Revision 7" });
  expect(researchSelection(study, "second", createTranslator(() => "zh-Hans"))?.summary).toBe("研究来源 2 · 版本 7");
  let reply: unknown = snapshot, generation = 1, revoke = false, reads = 0;
  const sdk = { connection: () => state, active: () => true, generation: 1, workspaceGeneration: () => 1,
    sourceGrantGeneration: () => generation, workspaceViews: () => [{ id: "research", status: "enabled" }],
    invokeOnConnection: async (method: string, params: unknown) => {
      reads++;
      expect(method).toBe("research.get");
      expect(params).toEqual({ session_key: "s", study_id: "study" });
      if (revoke) generation++;
      return reply;
    } } as unknown as PanelSdk;
  const current = () => currentSource(sdk, studyRef, "one");
  expect(await current()).toBe(false);
  expect(reads).toBe(0);
  state.workspace_selection_v4 = true;
  state.workspace_selection_v3 = state.workspace_selection_v2 = false;
  expect(await current()).toBe(true);
  for (const change of [{ session_key: "other" }, { run_id: "other" }, { study_id: "other" }, { revision: "8" },
    { selection_source_ids: undefined }, { selection_source_ids: [] }, { selection_source_ids: ["second", "second"] },
    { sources: [source, source] }, ...[{ private: true }, { excluded: true }, { superseded: true }, { lead_only: true },
      { digest: "b".repeat(64) }].map(change => ({ sources: [{ ...source, ...change }] }))]) {
    reply = { ...snapshot, ...change };
    expect(await current()).toBe(false);
  }
  reply = snapshot;
  const original = sourceGrant(sdk, "s", "research");
  for (const key of ["subject", "endpoint"] as const) {
    const value = state[key];
    state[key] = "other";
    expect(sourceGrant(sdk, "s", "research") === original).toBe(false);
    state[key] = value;
  }
  expect(sourceGrant(sdk, "other", "research") === original).toBe(false);
  revoke = true;
  expect(await current()).toBe(false);
});

test("workspaceFeedback v4 observes research revisions until dispatch and keeps one unknown receipt", async () => {
  const message = workspaceFeedback([studyFile], "Review", "s", "owner")!;
  const listeners = new Map<string, (event: { topic: string; data: unknown }) => void>();
  const sdk = { on(topic: string, listener: (event: { topic: string; data: unknown }) => void) {
    listeners.set(topic, listener);
    return () => listeners.delete(topic);
  } } as unknown as PanelSdk;
  const watch = watchSelectionRevisions(sdk, message);
  const changed = (session_key: string, study_id: string, revision: string) =>
    listeners.get("research.changed")!({ topic: "research.changed", data: { session_key, study_id, revision } });
  changed("other", "study", "8");
  changed("s", "study", "7");
  expect(watch.changed()).toBe(false);
  changed("s", "study", "8");
  expect(watch.changed()).toBe(true);
  watch.release();
  expect(listeners.size).toBe(0);
  const readSdk = { ...sdk, connection: () => ({ state: "connected", subject: "me", endpoint: "ipc", live_events: true,
    workspace_v1: true, workspace_selection_v4: true }), active: () => true, generation: 1, workspaceGeneration: () => 1,
    sourceGrantGeneration: () => 1, workspaceViews: () => [{ id: "research", status: "enabled" }],
    invokeOnConnection: async () => {
      changed("s", "other", "8");
      return { session_key: "s", study_id: "study", run_id: "run", revision: "7", selection_source_ids: ["second"],
        sources: [{ id: "second", digest: evidence.digest, private: false, lead_only: false, excluded: false }] };
    } } as unknown as PanelSdk;
  const sibling = watchSelectionRevisions(readSdk, message);
  // A matching, already captured reply must not override the invalidation during the read.
  expect(await currentSource(readSdk, studyRef, "one")).toBe(true);
  expect(sibling.changed()).toBe(true);
  sibling.release();
  const paragraph = watchSelectionRevisions(sdk, workspaceFeedback([sourceFile("document")], "Review", "s", "owner")!);
  expect(listeners.has("research.changed")).toBe(false);
  paragraph.release();

  let generation = 1;
  const sends = createChatSends(() => generation, () => true, () => {});
  const id = sends.composerId("s");
  const request = { params: { message, session_key: "s", idempotency_key: "first" }, owner: "owner", textOwner: "chat",
    binding: null, text: "Review", files: [studyFile] };
  const finish = sends.beginChatSend(id, "first", request)!;
  sends.dispatchFeedback(id);
  finish(true);
  expect(sends.beginChatSend(id, "another", request)).toBe(null);
  expect(sends.feedbackRequest(sends.composerId("other"))).toBe(undefined);
  sends.beginChatSend(id, "first")!(false, true);
  expect(sends.feedbackRequest(id)).toBe(request);
  generation++;
  expect(sends.feedbackRequest(id)).toBe(undefined);
});
