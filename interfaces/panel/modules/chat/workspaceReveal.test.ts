import { expect, test } from "nsh/test";
import { decideReveal, type RevealRequest, type RevealState } from "./workspaceReveal";

const scope = {};
const state: RevealState = {
  scope, eventScope: scope, session: "s", run: "r", authorized: true, ready: true,
  views: ["canvas"], lastSeq: 2, dismissed: new Set<string>(), manualView: null,
};
const fresh: RevealRequest = { session: "s", run: "r", seq: 3, id: "drawing", view: "canvas" };

test("dismissed reveal stays closed but a new result in the same run can open", () => {
  const dismissed = { ...state, dismissed: new Set(["old"]) };
  const replay = { ...fresh, id: "old" };
  expect(decideReveal(replay, dismissed)).toBe("ignore");
  expect(decideReveal(fresh, dismissed)).toBe("open");
  const readingAnotherView = { ...state, manualView: "files" };
  expect(decideReveal(fresh, readingAnotherView)).toBe("notify");
});

test("only a current authorized live workspace result can open", () => {
  for (const change of [{ eventScope: {} }, { authorized: false }, { ready: false }, { run: null }, { session: null }]) {
    expect(decideReveal(fresh, { ...state, ...change })).toBe("ignore");
  }
  for (const change of [{ run: "older" }, { session: "other" }, { view: "unknown" }, { seq: 2 }, { seq: 1 },
    { seq: NaN }, { seq: 3.5 }, { id: " " }]) {
    expect(decideReveal({ ...fresh, ...change }, state)).toBe("ignore");
  }
  expect(decideReveal(fresh, state)).toBe("open");
});
