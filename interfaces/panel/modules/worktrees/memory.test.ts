import { expect, test } from "nsh/test";
import { TaskMemory, revalidateTaskAccess } from "./memory";
import type { Snapshot } from "./selection";

const tree = (id: string): Snapshot => ({
  id, project_id: "project", creator_id: "owner", state: "ready", title: id, revision: 1, path: id,
  branch: id, base_ref: "main", base_commit: "base", resources: [{ kind: "session", id: `s-${id}` }],
});

test("Worktree authorized refresh retains both drafts and layout, revocation forgets composer and retry", () => {
  const revoked: string[] = [];
  const memory = new TaskMemory(key => revoked.push(key), () => {});
  memory.reconcile([tree("a"), tree("b")]);
  memory.draft("a", "s-a").set("first"); memory.draft("b", "s-b").set("second");
  memory.selected.set("b"); memory.view("b").pane.set("preview"); memory.terminals.set("b", "pty");
  memory.runs.uncertain(memory.runs.begin("s-b", "failed"));
  memory.reconcile([tree("b"), tree("a")]);
  expect(memory.selected()).toBe("b");
  expect(memory.view("b").pane()).toBe("preview");
  expect(memory.draft("a", "s-a")()).toBe("first"); expect(memory.draft("b", "s-b")()).toBe("second");
  memory.reconcile([tree("a")]);
  expect(revoked).toEqual(["s-b"]);
  expect(memory.runs.retry(["s-b"])).toBe(undefined);
  expect(memory.terminals.has("b")).toBe(false);
  expect(memory.selected()).toBe("");
  memory.reconcile([]);
  expect(memory.drafts.size).toBe(0);
  expect(memory.views.size).toBe(0);
});

test("Worktree live registration and terminal without session identify only assigned sessions", () => {
  const memory = new TaskMemory(() => {}, () => {});
  memory.reconcile([tree("a")]);
  memory.receive({ topic: "stream.running_set_changed", data: { registrations: {
    "s-a": { run_id: "a", phase: "queued" }, "s-b": { run_id: "b", phase: "running" },
  } } });
  expect(memory.runs.status(["s-a"])).toBe("queued");
  expect(memory.runs.status(["s-b"])).toBe("");
  memory.receive({ topic: "stream.run_complete", data: { run_id: "a" } });
  expect(memory.runs.status(["s-a"])).toBe("complete");
});

test("Worktree Shell drops a revoked background project before readmission and preserves authorized projects", async () => {
  const forgotten: string[] = [];
  const memory = new TaskMemory(key => forgotten.push(key), () => {});
  const other = new TaskMemory(() => {}, () => {});
  const tasks = new Map([["project", memory], ["other", other]]);
  memory.reconcile([tree("a")]);
  memory.draft("a", "s-a").set("private"); memory.selected.set("a");
  memory.runs.uncertain(memory.runs.begin("s-a", "private"));
  memory.view("a").preview.pending = { request: { id: "a" }, approval: {
    state: "approval_required", approval_id: "secret", command: "private", cwd: "/tree",
  } };
  await revalidateTaskAccess(tasks, async () => ({ projects: [{ id: "project" }, { id: "other" }] }), { project_id: "project" });
  expect(memory.draft("a", "s-a")()).toBe("private");
  await revalidateTaskAccess(tasks, async () => ({ projects: [{ id: "other" }] }), { project_id: "project" });
  expect(tasks.has("project")).toBe(false);
  expect(tasks.get("other")).toBe(other);
  expect(forgotten).toEqual(["s-a"]);
  expect(memory.runs.retry(["s-a"])).toBe(undefined);
  memory.reconcile([tree("a")]);
  expect(memory.selected()).toBe("");
  expect(memory.draft("a", "s-a")()).toBe("");
  expect(memory.view("a").preview.pending).toBe(undefined);
});

test("Worktree background removal clears only the affected user's cache even when the delayed directory shows readmission", async () => {
  const forgotten: string[] = [];
  const memory = new TaskMemory(key => forgotten.push(key), () => {});
  const tasks = new Map([["project", memory]]);
  memory.reconcile([tree("a")]);
  memory.draft("a", "s-a").set("private"); memory.selected.set("a");
  memory.runs.uncertain(memory.runs.begin("s-a", "private"));
  const visible = { projects: [{ id: "project" }] };
  await revalidateTaskAccess(tasks, async () => visible, { project_id: "project", affected_user: "other" }, "me");
  expect(memory.draft("a", "s-a")()).toBe("private");
  let release!: (result: typeof visible) => void;
  const pending = new Promise<typeof visible>(resolve => { release = resolve; });
  const refresh = revalidateTaskAccess(tasks, () => pending, { project_id: "project" });
  const removed = revalidateTaskAccess(tasks, () => pending, { project_id: "project", affected_user: "me" }, "me");
  expect(tasks.has("project")).toBe(false);
  const readmitted = revalidateTaskAccess(tasks, () => pending, { project_id: "project" });
  release(visible);
  await Promise.all([refresh, removed, readmitted]);
  expect(tasks.has("project")).toBe(false);
  expect(forgotten).toEqual(["s-a"]);
  expect(memory.selected()).toBe("");
  expect(memory.runs.retry(["s-a"])).toBe(undefined);
  expect(memory.drafts.size).toBe(0);
});

test("Worktree delayed user lookup cannot clear a replacement connection's project", async () => {
  const old = new TaskMemory(() => {}, () => {});
  const tasks = new Map([["project", old]]);
  const removed = revalidateTaskAccess(tasks, async () => ({ projects: [] }),
    { project_id: "project", affected_user: "me" }, Promise.resolve("me"));
  const replacement = new TaskMemory(() => {}, () => {});
  replacement.reconcile([tree("a")]);
  replacement.draft("a", "s-a").set("new");
  tasks.set("project", replacement);
  await removed;
  expect(tasks.get("project")).toBe(replacement);
  expect(replacement.draft("a", "s-a")()).toBe("new");
});

function pendingRemoval() {
  const forgotten: string[] = [];
  const memory = new TaskMemory(key => forgotten.push(key), () => {});
  const tasks = new Map([["project", memory]]);
  memory.reconcile([tree("a")]);
  memory.draft("a", "s-a").set("private");
  memory.selected.set("a");
  memory.runs.uncertain(memory.runs.begin("s-a", "private"));
  const read = async () => ({ projects: [{ id: "project" }] });
  const remove = (user: Promise<string | undefined>, affected_user = "me") =>
    revalidateTaskAccess(tasks, read, { project_id: "project", affected_user }, user);
  const readmit = () => revalidateTaskAccess(tasks, read, { project_id: "project" });
  function expectCleared() {
    expect(tasks.has("project")).toBe(false);
    expect(forgotten).toEqual(["s-a"]);
    expect(memory.drafts.size).toBe(0);
    expect(memory.selected()).toBe("");
    expect(memory.runs.retry(["s-a"])).toBe(undefined);
  }
  return { memory, tasks, remove, readmit, expectCleared };
}

test("Worktree pending removal isolates the view immediately and readmission cannot release it", async () => {
  const { memory, remove, readmit, expectCleared } = pendingRemoval();
  let resolve!: (user: string) => void;
  const removed = remove(new Promise<string>(done => { resolve = done; }));
  expect(memory.isolated()).toBe(true);
  await readmit();
  expect(memory.isolated()).toBe(true);
  resolve("me");
  await removed;
  expectCleared();
});

test("Worktree identity error or empty identity after rapid readmission discards old data", async () => {
  for (const result of [undefined, "", "  ", new Error("users.me failed")]) {
    const { remove, readmit, expectCleared } = pendingRemoval();
    let release!: () => void;
    const removed = remove(new Promise<string | undefined>((resolve, reject) => {
      release = () => result instanceof Error ? reject(result) : resolve(result);
    }));
    await readmit();
    release();
    await removed;
    expectCleared();
  }
});

test("Worktree timed out identity discards old data even when a late reply names someone else", async () => {
  const { remove, readmit, expectCleared } = pendingRemoval();
  let resolve!: (user: string) => void, expire: (() => void) | undefined;
  const schedule = globalThis.setTimeout;
  let removed: Promise<void>;
  try {
    globalThis.setTimeout = ((callback: () => void) => { expire = callback; return schedule(() => {}, 1000); }) as typeof setTimeout;
    removed = remove(new Promise<string>(done => { resolve = done; }));
  } finally { globalThis.setTimeout = schedule; }
  await readmit();
  expect(typeof expire).toBe("function");
  expire!();
  await removed;
  resolve("someone else");
  await Promise.resolve();
  expectCleared();
});

test("Worktree overlapping removals restore drafts only after all users are confirmed to be others", async () => {
  const { memory, tasks, remove } = pendingRemoval();
  let resolve!: (user: string) => void;
  const pending = remove(new Promise<string>(done => { resolve = done; }), "other");
  await remove(Promise.resolve("me"), "third");
  expect(memory.isolated()).toBe(true);
  resolve("me");
  await pending;
  expect(memory.isolated()).toBe(false);
  expect(tasks.get("project")).toBe(memory);
  expect(memory.draft("a", "s-a")()).toBe("private");
});


test("Worktree creation survives an empty reconnect, separates edited inputs and expires on revocation", () => {
  const memory = new TaskMemory(() => {}, () => {});
  const input = { project_id: "project", title: "new", description: "draft", branch: null, base_ref: null, path: null, merge_target: null };
  const first = memory.creation(input, true);
  memory.reconcile([]);
  expect(memory.pendingCreate()?.run).toBe(true);
  expect(memory.creation({ ...input }, false).key).toBe(first.key);
  expect(memory.creation({ ...input, title: "edited" }, false).key === first.key).toBe(false);
  memory.revoke();
  expect(memory.pendingCreate()).toBe(null);
});


test("Worktree notification resolves a run-only event to the authorized session", () => {
  const memory = new TaskMemory(() => {}, () => {});
  memory.reconcile([tree("a"), tree("b")]);
  memory.selected.set("a");
  memory.receive({ topic: "stream.run_accepted", data: { run_id: "run", session_key: "s-b" } });
  expect(memory.receive({ topic: "stream.run_complete", data: { run_id: "run" } })).toBe("s-b");
  expect(memory.target("s-b")).toBe("b");
  expect(memory.selected()).toBe("a");
  memory.pendingRemovals.set(1);
  expect(memory.target("s-b")).toBe(undefined);
  memory.pendingRemovals.set(0);
  memory.reconcile([tree("a"), { ...tree("b"), state: "archived" }]);
  expect(memory.target("s-b")).toBe(undefined);
  memory.revoke();
  expect(memory.target("s-a")).toBe(undefined);
});
