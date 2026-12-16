import { expect, test } from "nsh/test";
import { acceptContextProgress, contextDetail, contextLabel, endContextProgress, pendingContextFrame, reduceContextProgress,
  restoreContextProgress, type ContextProgress, type ContextState } from "./contextProgress";
import { vialLevel } from "./vialLevel";

const queued: ContextProgress = {
  session_key: "s", run_id: "r", request_id: "a", version: null, phase: "queued",
  before_tokens: null, after_tokens: null, estimated: true, saved_tokens: null, reason: null, continued: false,
};
const committed: ContextProgress = { ...queued, phase: "committed", version: 7, before_tokens: 15, after_tokens: 6, saved_tokens: 9 };
const history = { ...committed, run_id: null, before_tokens: null, after_tokens: null };
const frame = (seq: number, progress: unknown) => ({ run_id: "r", seq, event: { kind: "context_progress", progress } });
const live = (prior: ContextState | null, seq: number, progress: unknown) =>
  acceptContextProgress(prior, frame(seq, progress), "s", "r");

test("contextProgress view_progress_reconnect merges duplicate receipts and only confirms explicit continuation", () => {
  const start = live(null, 1, queued);
  expect(contextLabel(start?.current, true)).toBe("排队中");
  const running = live(start, 2, { ...queued, phase: "running" });
  expect(contextLabel(running?.current, false)).toBe("Compacting");
  const done = live(running, 3, committed);
  expect(live(done, 3, committed)).toBe(done);
  expect(live(done, 2, queued)).toBe(done);
  expect(live(done, 4, queued)?.current?.phase).toBe("committed");
  expect(contextDetail(done?.current, false).includes("unconfirmed")).toBe(true);
  const continued = live(done, 5, { ...committed, continued: true });
  const recovered = restoreContextProgress(continued, history, "s");
  expect(recovered?.current?.continued).toBe(true);
  expect(recovered?.current?.before_tokens).toBe(15);
  expect(live(recovered, 6, committed)?.current?.continued).toBe(true);
  expect(recovered?.current?.saved_tokens).toBe(9);
  expect(contextDetail(recovered?.current, true).includes("已继续")).toBe(true);
});

test("contextProgress scopes both envelopes, rejects stale runs, invalid seq and switched sessions", () => {
  expect(reduceContextProgress(null, queued, "other")).toBe(null);
  expect(acceptContextProgress(null, frame(1, queued), "s", "old")).toBe(null);
  expect(acceptContextProgress(null, frame(1, queued), "s", null)).toBe(null);
  expect(acceptContextProgress(null, { ...frame(1, queued), session_key: "other" }, "s", "r")).toBe(null);
  expect(live(null, 1, { ...queued, run_id: "other" })).toBe(null);
  expect(live(null, 1, { ...queued, session_key: "other" })).toBe(null);
  expect(live(null, -1, queued)).toBe(null);
  expect(live(null, 1.5, queued)).toBe(null);
  expect(restoreContextProgress(null, history, "other")).toBe(null);
});

test("contextProgress terminal phases survive run end and stale history without inventing continuation", () => {
  for (const phase of ["cancelled", "skipped", "failed"] as const) {
    const start = live(live(null, 1, committed), 2, { ...queued, request_id: "b" });
    const final = live(start, 3, { ...queued, request_id: "b", phase, reason: "busy" });
    expect(endContextProgress(final)?.current?.phase).toBe(phase);
    expect(restoreContextProgress(final, history, "s")?.current?.phase).toBe(phase);
    expect(live(final, 4, { ...queued, request_id: "b" })?.current?.phase).toBe(phase);
    expect(contextDetail(final?.current, true).includes("繁忙")).toBe(true);
  }
});

test("contextProgress hides interrupted activity and only accepts a fresh frame on reconnect", () => {
  const stopped = endContextProgress(live(null, 5, queued));
  expect(stopped?.current).toBe(null);
  expect(live(stopped, 5, queued)?.current).toBe(null);
  expect(live(stopped, 6, committed)?.current?.phase).toBe("committed");
  const next = { ...queued, run_id: "new" };
  expect(acceptContextProgress(stopped, { ...frame(1, next), run_id: "new" }, "s", "new")?.current?.run_id).toBe("new");
});

test("contextProgress restart restores authorized savings only, honors removal and newer versions", () => {
  const restored = restoreContextProgress(null, history, "s");
  expect(restored?.current?.continued).toBe(false);
  expect(restored?.current?.before_tokens).toBe(null);
  expect(contextDetail(restored?.current, false).includes("9 tokens")).toBe(true);
  expect(restoreContextProgress(restored, { ...history, version: 6 }, "s")).toBe(restored);
  expect(restoreContextProgress(restored, null, "s")).toBe(null);
  expect(live(restored, 5, queued)?.current?.phase).toBe("committed");
  const newer = live(restored, 6, { ...committed, version: 8, request_id: "b" });
  expect(live(newer, 7, { ...committed, continued: true })?.current?.version).toBe(8);
  expect(restoreContextProgress(null, { ...history, continued: true }, "s")?.current?.continued).toBe(false);
});

test("contextProgress displays only safe bounded fields, separately from window corrections", () => {
  expect(live(null, 1, { ...queued, phase: "secret" })).toBe(null);
  expect(live(null, 1, { ...committed, version: null })).toBe(null);
  const state = live(null, 2, { ...committed, reason: "secret", raw: "secret" });
  expect(JSON.stringify(state).includes("secret")).toBe(false);
  expect(contextDetail(state?.current, false).includes("15 → 6")).toBe(true);
  expect(contextDetail(state?.current, true).includes("估算")).toBe(true);
  expect(vialLevel({ used: 80, window: 100 })).toBe(0.8);
  expect(vialLevel({ used: 65, window: 100 })).toBe(0.65);
  expect(state?.current?.saved_tokens).toBe(9);
});

test("contextProgress restores a prior authorized commit after a second request was interrupted", () => {
  const start = live(live(null, 1, committed), 2, { ...queued, request_id: "b" });
  expect(restoreContextProgress(start, history, "s")?.current?.request_id).toBe("b");
  const restored = restoreContextProgress(endContextProgress(start), history, "s");
  expect(restored?.current?.request_id).toBe("a");
  expect(live(restored, 2, { ...queued, request_id: "b" })?.current?.request_id).toBe("a");
});

test("contextProgress keeps a newer live receipt while applying a delayed null history response", () => {
  const prior = live(null, 1, queued);
  const done = live(prior, 2, committed);
  expect(restoreContextProgress(done, null, "s", prior)).toBe(done);
  expect(restoreContextProgress(done, null, "s", done)).toBe(null);
});


test("contextProgress buffers only sanitized early frames until the send receipt identifies the run", () => {
  const early = pendingContextFrame(undefined, frame(3, { ...committed, raw: "secret", continued: true }), null);
  expect(JSON.stringify(early).includes("secret")).toBe(false);
  expect(pendingContextFrame(early, frame(2, queued), "s")).toBe(early);
  expect(pendingContextFrame(undefined, frame(1, queued), "foreign")).toBe(undefined);
  expect(acceptContextProgress(null, early!, "s", "other")).toBe(null);
  expect(acceptContextProgress(null, early!, "other", "r")).toBe(null);
  const accepted = acceptContextProgress(null, early!, "s", "r");
  expect(endContextProgress(accepted)?.current?.continued).toBe(true);
});

test("contextProgress accepts a confirmed continuation during resync without reviving activity", () => {
  const interrupted = endContextProgress(live(null, 1, queued));
  const waiting = acceptContextProgress(interrupted, frame(2, { ...queued, phase: "running" }), "s", "r", true);
  expect(waiting?.current).toBe(null);
  expect(live(waiting, 2, queued)?.current).toBe(null);
  const confirmed = acceptContextProgress(waiting, frame(3, { ...committed, continued: true }), "s", "r", true);
  expect(restoreContextProgress(confirmed, history, "s", interrupted)?.current?.continued).toBe(true);
});

test("contextProgress uses localized reasons and never marks a non-commit as continued", () => {
  for (const reason of ["disabled", "busy", "changed", "fits", "no_savings", "unavailable"] as const) {
    const state = live(null, 1, { ...queued, phase: "skipped", reason, continued: true });
    expect(contextLabel(state?.current, false)).toBe("Skipped");
    expect(contextLabel(state?.current, true)).toBe("已跳过");
    expect(contextDetail(state?.current, false).split(" · ").length).toBe(3);
    expect(contextDetail(state?.current, true).split(" · ").length).toBe(3);
  }
});
