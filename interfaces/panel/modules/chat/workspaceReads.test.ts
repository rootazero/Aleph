import { expect, test } from "nsh/test";
import { createReadQueue, type Change } from "./workspaceReads";

const survey: Change = { session_key: "s", kind: "surface", id: "survey", revision: "9007199254740992" };
const next = { ...survey, revision: "9007199254740993" };
const source = { ...survey, kind: "sheet", revision: "2" };
const tick = async () => { await Promise.resolve(); await Promise.resolve(); };

test("synchronous notifications retain the highest decimal revision per source", async () => {
  const batches: (readonly Change[])[] = [];
  const queue = createReadQueue(async changes => { batches.push(changes); return changes; });
  for (let i = 0; i < 100; ++i) queue.push(i === 1 ? next : survey);
  queue.push(source);
  expect(batches.length).toBe(0);
  await tick();
  expect(batches).toEqual([[next, source]]);
});

test("an initial read covers known dependencies and catches up only outstanding revisions", async () => {
  const batches: (readonly Change[])[] = [];
  let finish!: (result: Change[]) => void;
  const queue = createReadQueue(changes => {
    batches.push(changes);
    return new Promise<Change[]>(resolve => { finish = resolve; });
  });
  queue.push(survey);
  await tick();
  for (let i = 0; i < 100; ++i) queue.push(next);
  queue.push(source);
  expect(batches.length).toBe(1);
  finish([survey, source]);
  await tick();
  expect(batches).toEqual([[survey], [next]]);
  queue.push(next);
  finish([next]);
  await tick();
  expect(batches.length).toBe(2);
});

test("disposal before a reply isolates the replacement instance", async () => {
  let finish!: (result: Change[]) => void;
  let calls = 0;
  const old = createReadQueue(() => { ++calls; return new Promise<Change[]>(resolve => { finish = resolve; }); });
  old.push(survey);
  await tick();
  old.push(next);
  old.dispose();
  old.push(source);
  finish([]);
  const fresh = createReadQueue(async changes => { ++calls; return changes; });
  fresh.push(survey);
  await tick();
  expect(calls).toBe(2);
});

test("a stalled read stops after one catch-up and accepts a retry", async () => {
  let calls = 0;
  const queue = createReadQueue(async () => ++calls > 2 ? [next] : [survey]);
  queue.push(next);
  await tick(); await tick(); await tick();
  expect(calls).toBe(2);
  queue.push(next);
  await tick();
  expect(calls).toBe(3);
});

test("a failed flush keeps a newer notification for recovery", async () => {
  const batches: (readonly Change[])[] = [];
  let reject!: () => void;
  const queue = createReadQueue(changes => {
    batches.push(changes);
    if (batches.length === 1) return new Promise<Change[]>((_, fail) => { reject = () => fail(new Error("offline")); });
    return Promise.resolve([next]);
  });
  queue.push(survey);
  await tick();
  queue.push(next);
  reject();
  await tick();
  expect(batches).toEqual([[survey], [next]]);
});

test("a revisionless retry cannot erase a pending decimal revision", async () => {
  const batches: (readonly Change[])[] = [];
  const queue = createReadQueue(async changes => { batches.push(changes); return [next]; });
  queue.push(next);
  queue.push({ ...survey, revision: undefined });
  await tick();
  expect(batches).toEqual([[next]]);
});

test("an in-flight unversioned invalidation requires a later read even if revision 3 is covered", async () => {
  const batches: (readonly Change[])[] = [];
  const three = { ...source, revision: "3" };
  const unknown = { ...source, revision: undefined };
  let finish!: (result: Change[]) => void;
  const queue = createReadQueue(changes => {
    batches.push(changes);
    return new Promise<Change[]>(resolve => { finish = resolve; });
  });
  queue.push(survey);
  await tick();
  queue.push(three);
  queue.push(unknown);
  finish([survey, three]);
  await tick();
  expect(batches).toEqual([[survey], [unknown]]);
  finish([three]);
  await tick();
  expect(batches.length).toBe(2);
});

test("a progressing source catches up through 2, 3 and 4 without another event", async () => {
  const revisions: string[] = [];
  const queue = createReadQueue(async () => {
    const revision = String(revisions.length + 2);
    revisions.push(revision);
    return [{ ...source, revision }];
  });
  queue.push({ ...source, revision: "4" });
  await tick(); await tick(); await tick();
  expect(revisions).toEqual(["2", "3", "4"]);
});
