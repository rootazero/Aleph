import { evidenceAction } from "./ResearchPane";
import { createTranslator } from "../../i18n";
import { expect, test } from "nsh/test";
import { acceptResearchUpdate, type ResearchIdentity, type ResearchSnapshot } from "./research";
import { modeLabel } from "./modeCommands";

const active: ResearchIdentity = {
  generation: 3, session_key: "one", study_id: "study", revision: "9007199254740993", run_id: "current",
};

const en = createTranslator(() => "en");
const zh = createTranslator(() => "zh-Hans");

test("late_other_session_same_revision", () => {
  expect(acceptResearchUpdate(active, { ...active, session_key: "other" })).toBe(false);
  expect(acceptResearchUpdate(active, active)).toBe(true);
  expect(acceptResearchUpdate(active, { ...active, run_id: "prior" })).toBe(false);
  expect(acceptResearchUpdate(active, { ...active, generation: 2 })).toBe(false);
  expect(acceptResearchUpdate(active, { ...active, study_id: "history" })).toBe(false);
});

test("research accepts revision gaps without rounding decimal revisions", () => {
  expect(acceptResearchUpdate(active, { ...active, revision: "9007199254740992" })).toBe(false);
  expect(acceptResearchUpdate(active, { ...active, revision: "10000000000000000" })).toBe(true);
  expect(acceptResearchUpdate(active, { ...active, revision: "1e18" })).toBe(false);
});

test("research uses localized mode labels", () => {
  expect(modeLabel("research", zh)).toBe("研究");
  expect(modeLabel("research", en)).toBe("Research");
});

test("research changes run only at a strictly higher revision of the same study", () => {
  const resumed = { ...active, revision: "9007199254740994", run_id: "next" };
  expect(acceptResearchUpdate(active, resumed)).toBe(true);
  expect(acceptResearchUpdate(resumed, active)).toBe(false);
  expect(acceptResearchUpdate(resumed, { ...active, revision: resumed.revision })).toBe(false);
  expect(acceptResearchUpdate(active, { ...resumed, run_id: "" })).toBe(false);
  expect(acceptResearchUpdate(active, { ...resumed, study_id: "other" })).toBe(false);
  expect(acceptResearchUpdate(active, { ...resumed, generation: 4 })).toBe(false);
});

test("Research evidence action binds the original ordinal and refuses a stale button", () => {
  const source = { id: "first", digest: "a".repeat(64), private: false, excluded: false, lead_only: false,
    title: "Same", locator: "file:times", excerpt: "Times" };
  const study: ResearchSnapshot = { ...active, brief: "Example", state: "paused", reason: null, questions: [], findings: [],
    decisions: [], reports: [], budget: { queries: 0, fetches: 0, experiments: 0 }, selection_source_ids: ["second"],
    sources: [source, { ...source, id: "second" }] };
  let current = true;
  const summaries: string[] = [];
  const action = (id: string) => evidenceAction(study, id, zh, () => current, (_, summary) => summaries.push(summary));
  expect(action("first")).toBe(undefined);
  const second = action("second")!;
  expect(second.label).toBe("将证据带回对话 · 2");
  second.press();
  current = false;
  second.press();
  expect(summaries).toEqual(["研究来源 2 · 版本 9007199254740993"]);
});
