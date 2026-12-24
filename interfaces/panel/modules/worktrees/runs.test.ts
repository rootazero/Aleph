import { expect, test } from "nsh/test";
import { TaskRuns } from "./runs";

const event = (topic: string, run_id: string, session_key?: string, joined_run_id?: string) =>
  ({ topic: `stream.run_${topic}`, data: { run_id, session_key, joined_run_id } });

test("Worktree acknowledged batch failure retries only the original session and prompt with a new key", () => {
  const runs = new TaskRuns();
  const first = runs.begin("a", "original");
  const second = runs.begin("b", "other");
  runs.ack(first, "one"); runs.ack(second, "two");
  runs.receive(event("error", "one"));
  expect(runs.retry(["b"])).toBe(undefined);
  expect(runs.status(["b"])).toBe("running");
  const retry = runs.retry(["a"])!;
  expect(retry.text).toBe("original");
  expect(retry.session).toBe("a");
  const next = runs.begin(retry.session, retry.text, retry);
  expect(next.key === first.key).toBe(false);
  runs.uncertain(next);
  expect(runs.begin("a", retry.text, runs.retry(["a"])).key).toBe(next.key);
});

test("Worktree multiple sessions, joined before acknowledgement and terminal frames without session", () => {
  const runs = new TaskRuns();
  const send = runs.begin("a", "one");
  runs.receive(event("queued", "second", "b"));
  runs.receive(event("joined", "transient", "a", "existing"));
  runs.receive(event("complete", "existing"));
  runs.ack(send, "transient");
  expect(runs.status(["a"])).toBe("complete");
  expect(runs.status(["a", "b"])).toBe("queued");
  runs.receive(event("accepted", "second", "b"));
  runs.receive(event("error", "transient"));
  expect(runs.status(["a", "b"])).toBe("running");
  runs.receive(event("complete", "second"));
  expect(runs.status(["a", "b"])).toBe("complete");
});

test("Worktree restored registrations reject stale snapshots and drop revoked sessions", () => {
  const runs = new TaskRuns();
  runs.restore("a", "live", "queued");
  const stamp = runs.version("a");
  runs.receive(event("complete", "live"));
  runs.restore("a", "live", "running", stamp);
  expect(runs.status(["a"])).toBe("complete");
  runs.forget("a");
  expect(runs.status(["a"])).toBe("");
});

test("Worktree failed run_complete precedes the Core run_error and preserves the retry", () => {
  const runs = new TaskRuns();
  const attempt = runs.begin("a", "keep");
  runs.ack(attempt, "one");
  runs.receive({ topic: "stream.run_complete", data: { run_id: "one", summary: { terminate_reason: "failed" } } });
  expect(runs.status(["a"])).toBe("failed");
  runs.receive(event("error", "one"));
  expect(runs.retry(["a"])?.text).toBe("keep");
});

test("Worktree uncertain bulk submission reuses the key through both entry points and settles a cached receipt", () => {
  const runs = new TaskRuns();
  const initial = runs.begin("s", "same prompt");
  runs.uncertain(initial);
  const selected = runs.begin("s", "same prompt");
  expect(selected.key).toBe(initial.key);
  runs.uncertain(selected);
  const retried = runs.begin("s", "same prompt", runs.retry(["s"]));
  expect(retried.key).toBe(initial.key);
  runs.ack(retried, "cached");
  runs.reconcile("s", { pending: [], run_observation: { markers: [
    { run_id: "cached", phase: "finished", outcome: "completed" },
  ] } }, false, runs.version("s"));
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree same session queue preserves a failed batch and consumes terminals by run ID", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.ack(first, "A");
  runs.receive(event("queued", "B", "s"));
  expect(runs.status(["s"])).toBe("running");
  runs.receive(event("error", "A"));
  expect(runs.status(["s"])).toBe("queued");
  expect(runs.retry(["s"])).toBe(first);
  runs.receive(event("accepted", "B", "s"));
  runs.receive(event("complete", "B"));
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.retry(["s"])?.text).toBe("original");
});

test("Worktree reconnect reconciles pending messages and outstanding approvals without reverting newer events", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.ack(first, "A");
  runs.receive({ topic: "approval.requested", data: { session_key: "s" } });
  expect(runs.status(["s"])).toBe("approval");
  const snapshot = { active_run: "A", pending: [{ run_id: "B" }] };
  runs.reconcile("s", snapshot, false, runs.version("s"));
  expect(runs.status(["s"])).toBe("running");
  runs.reconcile("s", snapshot, true, runs.version("s"));
  expect(runs.status(["s"])).toBe("approval");
  const stale = runs.version("s");
  runs.receive(event("error", "A"));
  runs.reconcile("s", snapshot, false, stale);
  expect(runs.status(["s"])).toBe("queued");
  expect(runs.retry(["s"])).toBe(first);
  runs.reconcile("s", { pending: [] }, false, runs.version("s"));
  expect(runs.status(["s"])).toBe("failed");
});

test("Worktree reconnect preserves a queued slot until the same registration starts", () => {
  const runs = new TaskRuns();
  const history = { active_run: "A", pending: [{ run_id: "B" }] };
  const queued = { run_id: "A", phase: "queued" } as const;
  runs.reconcile("s", history, false, runs.version("s"), queued);
  expect(runs.status(["s"])).toBe("queued");
  runs.reconcile("s", history, true, runs.version("s"), queued);
  expect(runs.status(["s"])).toBe("approval");
  runs.reconcile("s", history, false, runs.version("s"), queued);
  runs.restore("s", "A", "running");
  expect(runs.status(["s"])).toBe("running");
  runs.receive(event("complete", "A"));
  expect(runs.status(["s"])).toBe("queued");
  runs.reconcile("s", { active_run: "B" }, false, runs.version("s"), queued);
  expect(runs.status(["s"])).toBe("running");
});

test("Worktree replay keeps an ordinary failure across reconnect and a markerless receipt check", () => {
  for (const status of ["resync_required", "unavailable"]) {
    const runs = new TaskRuns();
    const first = runs.begin("s", "original");
    runs.receive(event("accepted", "A", "s"));
    runs.uncertain(first);
    runs.receive(event("queued", "B", "s"));
    runs.receive(event("error", "A"));
    runs.reconcile("s", { run_observation: { markers: [
      { run_id: "A", phase: "finished", outcome: "failed" },
      { run_id: "B", phase: "finished", outcome: "completed" },
    ] } }, false, runs.version("s"));
    const replay = runs.begin("s", first.text, runs.retry(["s"]));
    expect(replay.key).toBe(first.key);
    runs.ack(replay, "A", true);
    runs.reconcile("s", { run_observation: { status } }, false, runs.version("s"));
    expect(runs.status(["s"])).toBe("failed");
    expect(runs.retry(["s"])).toBe(first);
    expect(first.accepted).toBe("A");
    expect(first.text).toBe("original");
    expect(runs.version("s")?.runs.get("B")).toBe("complete");
  }
});

test("Worktree ordinary terminals before the first receipt keep the target and drop unrelated failures", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("accepted", "A", "s"));
  runs.receive(event("error", "A"));
  runs.receive(event("joined", "J", "s", "B"));
  runs.receive(event("error", "B"));
  runs.receive(event("accepted", "C", "s"));
  runs.receive(event("complete", "C"));
  runs.ack(first, "A");
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.retry(["s"])).toBe(first);
  expect(runs.version("s")?.runs.has("B")).toBe(false);
  expect(runs.version("s")?.joined).toBe(undefined);
});

test("Worktree history before replay preserves an ordinary success alongside a failed join until acknowledgement", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("accepted", "A", "s"));
  runs.receive(event("joined", "J", "s", "B"));
  runs.receive(event("queued", "C", "s"));
  runs.uncertain(first);
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: "A", phase: "finished", outcome: "completed" },
    { run_id: "B", phase: "finished", outcome: "failed" },
    { run_id: "C", phase: "finished", outcome: "completed" },
  ] } }, false, runs.version("s"));
  runs.ack(runs.begin("s", first.text), "A", true);
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.version("s")?.runs.has("B")).toBe(false);
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree bounds ordinary and joined candidates across a long gap between send and replay", () => {
  for (const [receipt, target] of [["lateJoin", "lateTarget"], ["late", "late"], ["A", "A"], ["J", "B"]]) {
    const runs = new TaskRuns();
    const first = runs.begin("s", "original");
    runs.receive(event("accepted", "A", "s"));
    runs.receive(event("error", "A"));
    runs.receive(event("joined", "J", "s", "B"));
    runs.receive(event("error", "B"));
    runs.uncertain(first);
    for (let i = 0; i < 256; i++) {
      runs.receive(event("joined", `join${i}`, "s", `target${i}`));
      runs.receive(event("complete", `target${i}`));
      runs.receive(event("accepted", `run${i}`, "s"));
      runs.receive(event("complete", `run${i}`));
    }
    const replay = runs.begin("s", first.text);
    runs.receive(event("accepted", "late", "s"));
    runs.receive(event("error", "late"));
    runs.receive(event("joined", "lateJoin", "s", "lateTarget"));
    runs.receive(event("error", "lateTarget"));
    runs.receive(event("accepted", "last", "s"));
    runs.receive(event("complete", "last"));
    const pending = runs.version("s")!;
    runs.ack(replay, receipt, true);
    expect(first.accepted).toBe(target);
    expect(runs.retry(["s"])).toBe(first);
    expect(pending.runs.size <= 128).toBe(true);
    expect(pending.joined!.size <= 64).toBe(true);
    expect(runs.version("s")?.runs.size).toBe(2);
    expect(runs.version("s")?.runs.get("last")).toBe("complete");
    expect(runs.version("s")?.joined).toBe(undefined);
  }
});

function prunedReceipt(joined: boolean) {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.uncertain(first);
  for (let i = 0; i < 65; i++) {
    const middle = i === 32;
    if (middle) runs.begin("s", first.text, runs.retry(["s"]));
    if (joined) runs.receive(event("joined", `join${i}`, "s", `run${i}`));
    else runs.receive(event("accepted", `run${i}`, "s"));
    if (middle) runs.uncertain(first);
    runs.receive(event(middle ? "error" : "complete", `run${i}`));
  }
  const receipt = joined ? "join32" : "run32";
  const before = runs.version("s")!;
  if (joined) expect(before.joined!.has(receipt)).toBe(false);
  else expect(before.runs.has(receipt)).toBe(false);
  return { runs, first, receipt };
}

for (const joined of [false, true]) {
  test(`Worktree pruned ${joined ? "joined" : "ordinary"} receipt stays uncertain through repeated markerless replays`, () => {
    const { runs, first, receipt } = prunedReceipt(joined);
    const key = first.key;
    for (const status of ["resync_required", "unavailable", undefined]) {
      const replay = runs.begin("s", first.text, runs.retry(["s"]));
      expect(replay.key).toBe(key);
      runs.ack(replay, receipt, true);
      expect(runs.version("s")?.verifyReceipt).toBe(true);
      runs.reconcile("s", { run_observation: { status } }, false, runs.version("s"));
      expect(runs.status(["s"])).toBe("failed");
      expect(runs.active("s")).toBe(false);
      expect(runs.version("s")?.uncertain).toBe(true);
      expect(runs.retry(["s"])).toBe(first);
      expect(first.accepted).toBe(undefined);
      expect(first.text).toBe("original");
      expect(runs.version("s")?.runs.get("run64")).toBe("complete");
    }
  });
}

test("Worktree pruned ordinary receipt settles only on matching history", () => {
  const { runs, first, receipt } = prunedReceipt(false);
  runs.ack(runs.begin("s", first.text), receipt, true);
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: "run64", phase: "finished", outcome: "completed" },
  ] } }, false, runs.version("s"));
  expect(runs.retry(["s"])).toBe(first);
  runs.ack(runs.begin("s", first.text), receipt, true);
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: receipt, phase: "finished", outcome: "failed" },
  ] } }, false, runs.version("s"));
  expect(first.accepted).toBe(receipt);
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.begin("s", first.text).key === first.key).toBe(false);
});

test("Worktree late join evidence resolves a pruned alias even during another replay", () => {
  const { runs, first, receipt } = prunedReceipt(true);
  runs.ack(runs.begin("s", first.text), receipt, true);
  runs.reconcile("s", {}, false, runs.version("s"));
  const replay = runs.begin("s", first.text);
  runs.receive(event("joined", receipt, "s", "run32"));
  runs.ack(replay, receipt, true);
  expect(first.accepted).toBe("run32");
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.retry(["s"])).toBe(first);
  expect(runs.begin("s", first.text).key === first.key).toBe(false);
});

function replayPendingReceipt(joined: boolean) {
  const { runs, first, receipt } = prunedReceipt(joined);
  runs.ack(runs.begin("s", first.text), receipt, true);
  runs.reconcile("s", {}, false, runs.version("s"));
  const replay = runs.begin("s", first.text, runs.retry(["s"]));
  expect(replay).toBe(first);
  return { runs, first, receipt, replay };
}

test("Worktree expired replay binds a new success despite late evidence for the old joined receipt", () => {
  const { runs, first, receipt, replay } = replayPendingReceipt(true);
  runs.ack(replay, "B", true);
  runs.receive(event("joined", receipt, "s", "run32"));
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(first.accepted).toBe(undefined);
  expect(runs.retry(["s"])).toBe(first);
  expect(runs.status(["s"])).toBe("failed");
  runs.receive(event("complete", "B"));
  expect(first.accepted).toBe("B");
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree expired replay binds a new failure even when the old success precedes the new receipt", () => {
  const { runs, first, receipt, replay } = replayPendingReceipt(false);
  runs.receive(event("complete", receipt));
  runs.ack(replay, "B", true);
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: receipt, phase: "finished", outcome: "completed" },
  ] } }, false, runs.version("s"));
  expect(first.accepted).toBe(undefined);
  expect(runs.retry(["s"])).toBe(first);
  expect(runs.status(["s"])).toBe("failed");
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: "B", phase: "finished", outcome: "failed" },
  ] } }, false, runs.version("s"));
  expect(first.accepted).toBe("B");
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.begin("s", first.text, runs.retry(["s"])).key === first.key).toBe(false);
});

test("Worktree lost replay receipt cannot be confirmed by the previous success alone", () => {
  const { runs, first, receipt, replay } = replayPendingReceipt(false);
  runs.uncertain(replay);
  runs.receive(event("complete", receipt));
  expect(first.accepted).toBe(undefined);
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.retry(["s"])).toBe(first);
  runs.ack(runs.begin("s", first.text), receipt, true);
  expect(first.accepted).toBe(receipt);
  expect(runs.status(["s"])).toBe("complete");
});

function finishOtherRuns(runs: TaskRuns) {
  for (let i = 0; i < 32; i++) {
    runs.receive(event("accepted", `other${i}`, "s"));
    runs.receive(event("complete", `other${i}`));
  }
}

for (const failed of [false, true]) {
  test(`Worktree same receipt retains pending ${failed ? "failure" : "success"} through terminal pruning`, () => {
    const { runs, first, receipt, replay } = replayPendingReceipt(false);
    runs.receive(event(failed ? "error" : "complete", receipt));
    finishOtherRuns(runs);
    expect(first.accepted).toBe(undefined);
    expect(runs.version("s")?.runs.size).toBe(64);
    runs.ack(replay, receipt, true);
    runs.reconcile("s", {}, false, runs.version("s"));
    expect(first.accepted).toBe(receipt);
    expect(runs.status(["s"])).toBe(failed ? "failed" : "complete");
    expect(runs.retry(["s"])).toBe(failed ? first : undefined);
    if (failed) expect(runs.begin("s", first.text).key === first.key).toBe(false);
  });
}

test("Worktree changed receipt keeps the latest 32 candidates alongside a pending target", () => {
  const { runs, first, receipt, replay } = replayPendingReceipt(false);
  runs.receive(event("complete", receipt));
  finishOtherRuns(runs);
  expect(runs.version("s")?.runs.size).toBe(64);
  runs.ack(replay, "other0", true);
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(first.accepted).toBe("other0");
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree changed receipt releases the previous target on subsequent pruning", () => {
  const { runs, first, receipt, replay } = replayPendingReceipt(false);
  runs.receive(event("error", receipt));
  finishOtherRuns(runs);
  expect(runs.version("s")?.runs.get(receipt)).toBe("failed");
  runs.ack(replay, "B", true);
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(first.accepted).toBe(undefined);
  expect(runs.retry(["s"])).toBe(first);
  runs.receive(event("accepted", "later", "s"));
  runs.receive(event("complete", "later"));
  expect(runs.version("s")?.runs.has(receipt)).toBe(false);
  runs.receive(event("complete", "B"));
  expect(first.accepted).toBe("B");
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree expired replay resolves the new joined receipt before or after acknowledgement", () => {
  for (const early of [true, false]) {
    const { runs, first, replay } = replayPendingReceipt(true);
    if (early) {
      runs.receive(event("joined", "newJoin", "s", "B"));
      runs.receive(event("complete", "B"));
    }
    runs.ack(replay, "newJoin", true);
    if (!early) {
      runs.receive(event("joined", "newJoin", "s", "B"));
      runs.receive(event("complete", "B"));
    }
    expect(first.accepted).toBe("B");
    expect(runs.status(["s"])).toBe("complete");
    expect(runs.retry(["s"])).toBe(undefined);
  }
});

function replayEvictedAlias() {
  const { runs, first, replay } = replayPendingReceipt(true);
  runs.ack(replay, "newJoin", true);
  runs.receive(event("joined", "newJoin", "s", "B"));
  for (let i = 0; i < 33; i++) {
    runs.receive(event("joined", `later${i}`, "s", `target${i}`));
    runs.receive(event("complete", `target${i}`));
  }
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(runs.version("s")?.joined?.has("newJoin")).toBe(false);
  const same = runs.begin("s", first.text, runs.retry(["s"]));
  return { runs, first, same };
}

test("Worktree replay of the same receipt retains its resolved target after alias eviction", () => {
  const { runs, first, same } = replayEvictedAlias();
  runs.ack(same, "newJoin", true);
  runs.receive(event("error", "B"));
  expect(first.accepted).toBe("B");
  expect(runs.retry(["s"])).toBe(first);
});

test("Worktree replay protects the resolved target through both alias and terminal pruning", () => {
  const { runs, first, same } = replayEvictedAlias();
  runs.receive(event("error", "B"));
  finishOtherRuns(runs);
  expect(first.accepted).toBe(undefined);
  expect(runs.version("s")?.runs.size).toBe(128);
  runs.ack(same, "newJoin", true);
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(first.accepted).toBe("B");
  expect(runs.retry(["s"])).toBe(first);
});

test("Worktree joined submission replays a lost receipt and retries the failed target with a fresh key", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("joined", "J", "s", "A"));
  runs.uncertain(first);
  runs.receive(event("error", "A"));
  runs.receive(event("accepted", "B", "s"));
  runs.receive(event("complete", "B"));
  const replay = runs.begin("s", first.text, runs.retry(["s"]));
  expect(replay.key).toBe(first.key);
  runs.ack(replay, "J", true);
  expect(replay.accepted).toBe("A");
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.version("s")?.verifyReceipt).toBe(true);
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: "A", phase: "finished", outcome: "errored" },
  ] } }, false, runs.version("s"));
  expect(runs.version("s")?.verifyReceipt).toBe(false);
  expect(runs.retry(["s"])).toBe(first);
  const next = runs.begin("s", first.text, runs.retry(["s"]));
  expect(next.key === first.key).toBe(false);
  expect(runs.status(["s"])).toBe("starting");
  runs.ack(next, "new");
  runs.receive(event("complete", "new"));
  expect(runs.status(["s"])).toBe("complete");
});

test("Worktree reselected joined submission recovers only the target's historical failure", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("joined", "J", "s", "A"));
  runs.uncertain(first);
  runs.reconcile("s", {}, false, runs.version("s"));
  const replay = runs.begin("s", first.text);
  expect(replay.key).toBe(first.key);
  runs.ack(replay, "J");
  runs.reconcile("s", { run_observation: { markers: [
    { run_id: "A", phase: "finished", outcome: "failed" },
  ] } }, false, runs.version("s"));
  expect(runs.status(["s"])).toBe("failed");
  expect(runs.retry(["s"])?.accepted).toBe("A");
});

test("Worktree replay drops unrelated joined failures and preserves the latest session terminal", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("joined", "J", "s", "A"));
  runs.uncertain(first);
  runs.receive(event("complete", "A"));
  runs.receive(event("joined", "K", "s", "B"));
  runs.receive(event("error", "B"));
  runs.receive(event("accepted", "C", "s"));
  runs.receive(event("complete", "C"));
  const replay = runs.begin("s", first.text);
  runs.ack(replay, "J", true);
  expect(replay.accepted).toBe("A");
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.version("s")?.runs.has("B")).toBe(false);
  expect(runs.version("s")?.runs.get("C")).toBe("complete");
  runs.reconcile("s", {}, false, runs.version("s"));
  expect(runs.status(["s"])).toBe("complete");
  expect(runs.retry(["s"])).toBe(undefined);
});

test("Worktree joined history uses finish order to retain the latest terminal and queued runs", () => {
  const runs = new TaskRuns();
  const first = runs.begin("s", "original");
  runs.receive(event("joined", "J", "s", "A"));
  runs.receive(event("joined", "K", "s", "B"));
  runs.receive(event("joined", "L", "s", "C"));
  runs.uncertain(first);
  runs.reconcile("s", { pending: [{ run_id: "D" }], run_observation: { markers: [
    { run_id: "A", phase: "finished", outcome: "completed" },
    { run_id: "C", phase: "finished", outcome: "failed" },
    { run_id: "B", phase: "finished", outcome: "completed" },
  ] } }, false, runs.version("s"));
  runs.ack(runs.begin("s", first.text), "J", true);
  const phases = runs.version("s")!.runs;
  expect(phases.get("A")).toBe("complete");
  expect(phases.get("B")).toBe("complete");
  expect(phases.has("C")).toBe(false);
  expect(phases.get("D")).toBe("queued");
});

test("Worktree duplicate errors and partial history cannot promote an older joined failure", () => {
  for (const duplicate of [true, false]) {
    const runs = new TaskRuns();
    const first = runs.begin("s", "original");
    runs.receive(event("joined", "J", "s", "A"));
    runs.receive(event("joined", "K", "s", "B"));
    runs.uncertain(first);
    runs.receive(event("error", "B"));
    runs.receive(event("complete", "A"));
    if (duplicate) runs.receive(event("error", "B"));
    else runs.reconcile("s", { run_observation: { markers: [
      { run_id: "B", phase: "finished", outcome: "failed" },
    ] } }, false, runs.version("s"));
    runs.ack(runs.begin("s", first.text), "J", true);
    expect(runs.status(["s"])).toBe("complete");
  }
});
