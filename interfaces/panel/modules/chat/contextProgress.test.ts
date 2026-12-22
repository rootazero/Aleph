import { createTranslator } from "../../i18n";
import { expect, test } from "nsh/test";
import { acceptRequestWindow, windowDetail, acceptContextProgress, contextDetail, contextLabel, endContextProgress, interruptContextProgress, pendingContextFrame, reduceContextProgress,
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

const en = createTranslator(() => "en");
const zh = createTranslator(() => "zh-Hans");

test("contextProgress view_progress_reconnect merges duplicate receipts and only confirms explicit continuation", () => {
  const start = live(null, 1, queued);
  expect(contextLabel(start?.current, zh)).toBe("排队中");
  const running = live(start, 2, { ...queued, phase: "running" });
  expect(contextLabel(running?.current, en)).toBe("Compacting");
  const done = live(running, 3, committed);
  expect(live(done, 3, committed)).toBe(done);
  expect(live(done, 2, queued)).toBe(done);
  expect(live(done, 4, queued)?.current?.phase).toBe("committed");
  expect(contextDetail(done?.current, en).includes("unconfirmed")).toBe(true);
  const continued = live(done, 5, { ...committed, continued: true });
  const recovered = restoreContextProgress(continued, history, "s");
  expect(recovered?.current?.continued).toBe(true);
  expect(recovered?.current?.before_tokens).toBe(15);
  expect(live(recovered, 6, committed)?.current?.continued).toBe(true);
  expect(recovered?.current?.saved_tokens).toBe(9);
  expect(contextDetail(recovered?.current, zh).includes("已继续")).toBe(true);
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
    expect(contextDetail(final?.current, zh).includes("繁忙")).toBe(true);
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
  expect(contextDetail(restored?.current, en).includes("9 tokens")).toBe(true);
  expect(restoreContextProgress(restored, { ...history, version: 6 }, "s")).toBe(restored);
  expect(restoreContextProgress(restored, null, "s")?.current).toBe(null);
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
  expect(contextDetail(state?.current, en).includes("15 → 6")).toBe(true);
  expect(contextDetail(state?.current, zh).includes("估算")).toBe(true);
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
  expect(restoreContextProgress(done, null, "s", done)?.current).toBe(null);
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
    expect(contextLabel(state?.current, en)).toBe("Skipped");
    expect(contextLabel(state?.current, zh)).toBe("已跳过");
    expect(contextDetail(state?.current, en).split(" · ").length).toBe(3);
    expect(contextDetail(state?.current, zh).split(" · ").length).toBe(3);
  }
});

test("contextProgress revoked history keeps the run cursor and rejects replay and late confirmation", () => {
  const running = live(null, 2, { ...queued, phase: "running" });
  const done = live(running, 3, committed);
  const removed = restoreContextProgress(done, null, "s", done);
  expect(removed?.current).toBe(null);
  expect(removed?.seq).toBe(3);
  expect(live(removed, 2, { ...queued, phase: "running" })?.current).toBe(null);
  expect(live(removed, 3, committed)?.current).toBe(null);
  expect(live(removed, 4, { ...committed, continued: true })?.current).toBe(null);
  expect(live(removed, 5, queued)?.current).toBe(null);
  expect(restoreContextProgress(removed, history, "s", done)?.current).toBe(null);
  const next = live(removed, 6, { ...queued, request_id: "b" });
  expect(next?.current?.phase).toBe("queued");
  const replacement = live(next, 7, { ...committed, request_id: "b" });
  expect(replacement?.current?.phase).toBe("committed");
  expect(replacement?.current?.request_id).toBe("b");
  expect(live(replacement, 8, { ...committed, continued: true })?.current?.request_id).toBe("b");
});

test("contextProgress ended unversioned terminals yield to another run's offline commit and live correction", () => {
  for (const phase of ["failed", "skipped", "cancelled"] as const) {
    const ended = endContextProgress(live(null, 12, { ...queued, phase, reason: "unavailable" }));
    const receipt = { ...history, request_id: "b" };
    const restored = restoreContextProgress(ended, receipt, "s");
    expect(restored?.current?.request_id).toBe("b");
    expect(restoreContextProgress(restored, receipt, "s")).toBe(restored);
    const correction = { ...committed, request_id: "b", run_id: "second", continued: true };
    const corrected = acceptContextProgress(restored, { ...frame(1, correction), run_id: "second" }, "s", "second");
    expect(corrected?.current?.continued).toBe(true);
    expect(corrected?.current?.before_tokens).toBe(15);
    expect(acceptContextProgress(corrected, frame(13, queued), "s", "second")).toBe(corrected);
    expect(restoreContextProgress(corrected, receipt, "s")).toBe(corrected);
  }
});

test("contextProgress unaccepted history never advances the version over a newer request", () => {
  const active = live(null, 1, queued);
  const receipt = { ...history, request_id: "b" };
  expect(restoreContextProgress(active, receipt, "s")).toBe(active);
  const failed = live(active, 2, { ...queued, phase: "failed", reason: "unavailable" });
  const delayed = restoreContextProgress(endContextProgress(failed), receipt, "s", active);
  expect(delayed?.current?.phase).toBe("failed");
  expect(delayed?.version).toBe(null);
  expect(restoreContextProgress(delayed, receipt, "s")?.current?.phase).toBe("committed");
  expect(live(failed, 3, committed)?.current?.phase).toBe("committed");
  expect(restoreContextProgress(failed, history, "s")?.current?.phase).toBe("committed");
});

test("contextProgress history-only removal blocks replay but permits another request with the same version", () => {
  const restored = restoreContextProgress(null, history, "s");
  const revoked = restoreContextProgress(restored, null, "s");
  expect(live(revoked, 20, { ...committed, continued: true })?.current).toBe(null);
  const replacement = restoreContextProgress(revoked, { ...history, request_id: "b" }, "s");
  expect(replacement?.current?.request_id).toBe("b");
  expect(live(replacement, 21, committed)?.current?.request_id).toBe("b");
});

test("contextProgress disconnect preserves current run ownership, revocation and replay protection", () => {
  const failed = live(null, 1, { ...queued, phase: "failed", reason: "unavailable" });
  const interrupted = interruptContextProgress(failed);
  const older = { ...history, request_id: "older" };
  expect(restoreContextProgress(interrupted, older, "s")).toBe(interrupted);
  const confirmed = live(interrupted, 2, committed);
  const disconnected = interruptContextProgress(confirmed);
  const revoked = restoreContextProgress(disconnected, null, "s");
  const duplicate = restoreContextProgress(interruptContextProgress(revoked), null, "s");
  expect(acceptContextProgress(duplicate, frame(3, { ...committed, continued: true }), "s", "r", true)?.current).toBe(null);
  expect(live(duplicate, 1, { ...queued, request_id: "other" })?.current).toBe(null);
  const fresh = restoreContextProgress(duplicate, history, "s");
  expect(fresh?.current?.phase).toBe("committed");
  expect(fresh?.current?.continued).toBe(false);
});

test("contextProgress old session reads cannot clear or populate another session", () => {
  const beforeSwitch = live(null, 7, committed);
  const nextSession = restoreContextProgress(null, { ...history, session_key: "other" }, "other");
  expect(restoreContextProgress(nextSession, null, "s", beforeSwitch)).toBe(nextSession);
  expect(restoreContextProgress(nextSession, { ...history, version: 8 }, "s", beforeSwitch)).toBe(nextSession);
  expect(restoreContextProgress(null, history, "other", beforeSwitch)).toBe(null);
  expect(live(nextSession, 8, { ...committed, continued: true })).toBe(nextSession);
});

test("contextProgress same request confirmation corrects unavailable even during an in-flight read", () => {
  const started = live(null, 1, queued);
  const unavailable = live(started, 2, { ...queued, phase: "failed", reason: "unavailable" });
  const confirmed = restoreContextProgress(unavailable, history, "s", started);
  expect(confirmed?.current?.phase).toBe("committed");
  expect(confirmed?.current?.continued).toBe(false);
  expect(live(confirmed, 3, { ...committed, continued: true })?.current?.continued).toBe(true);
});

test("contextProgress same-version new receipt after an ended run can correct a different request", () => {
  const original = live(null, 1, committed);
  const failed = live(original, 2, { ...queued, request_id: "b", phase: "failed", reason: "unavailable" });
  expect(restoreContextProgress(endContextProgress(failed), history, "s")?.current?.phase).toBe("failed");
  const next = restoreContextProgress(endContextProgress(failed), { ...history, request_id: "c" }, "s");
  expect(next?.current?.request_id).toBe("c");
  expect(live(failed, 3, { ...committed, request_id: "b" })?.current?.phase).toBe("committed");
});

test("contextProgress repeat revocation cannot unlock an earlier same-version replay", () => {
  const first = restoreContextProgress(live(null, 1, committed), null, "s");
  const second = live(first, 2, { ...committed, request_id: "b" });
  const removed = restoreContextProgress(second, null, "s");
  expect(live(removed, 3, { ...committed, continued: true })?.current).toBe(null);
  expect(live(removed, 4, { ...queued, request_id: "b" })?.current).toBe(null);
});

test("contextProgress a late activity frame cannot reopen a finished run before the next history read", () => {
  const ended = endContextProgress(live(null, 1, { ...queued, phase: "skipped" }));
  const late = live(ended, 2, queued);
  expect(late?.current?.phase).toBe("skipped");
  expect(restoreContextProgress(late, { ...history, request_id: "b" }, "s")?.current?.phase).toBe("committed");
});

test("contextProgress shows scoped window spans independently of compaction or reconnect receipts", () => {
  const raw = { ...queued, phase: "window", omitted: [[2, 4], [8, 8]], body: "private" };
  const pending = acceptRequestWindow(null, frame(3, raw), null, "r");
  expect(windowDetail(pending, en).includes("2–4, 8")).toBe(true);
  expect(windowDetail(pending, zh).includes("省略了历史记录 2–4、8")).toBe(true);
  expect(JSON.stringify(pending).includes("private")).toBe(false);
  expect(acceptRequestWindow(pending, frame(4, committed), "s", "r")).toBe(pending);
  expect(live(null, 3, raw)).toBe(null);
  expect(restoreContextProgress(null, { ...raw, run_id: null }, "s")).toBe(null);
  expect(acceptRequestWindow(null, frame(3, raw), "other", "r")).toBe(null);
  expect(acceptRequestWindow(null, frame(3, raw), "s", "other")).toBe(null);
  expect(acceptRequestWindow(null, { ...frame(3, raw), session_key: "other" }, "s", "r")).toBe(null);
  const full = acceptRequestWindow(pending, frame(4, { ...raw, omitted: undefined }), "s", "r");
  expect(windowDetail(full, en)).toBe("");
  expect(acceptRequestWindow(full, frame(3, raw), "s", "r")).toBe(full);
  for (const omitted of [null, "private", [[2, 1]], [[1, 3], [3, 4]], [[1.5, 2]], [[1, 2, 3]], [[-1, 2]], [[1, 1e19]]]) {
    expect(acceptRequestWindow(full, frame(5, { ...raw, omitted }), "s", "r")).toBe(full);
  }
});
