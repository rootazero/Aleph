import { expect, test } from "nsh/test";
import { createAsyncAction } from "./asyncAction";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

test("start while pending returns the same promise and runs once", async () => {
  let runs = 0;
  const reply = deferred<string>();
  const action = createAsyncAction(() => { runs += 1; return reply.promise; });
  const first = action.start();
  const second = action.start();
  expect(second).toBe(first);
  expect(action.state()).toEqual({ phase: "pending" });
  reply.resolve("done");
  expect(await first).toBe("done");
  expect(runs).toBe(1);
  expect(action.state()).toEqual({ phase: "saved" });
});

test("a failure exposes its reason and a retry runs again", async () => {
  let runs = 0;
  const action = createAsyncAction(async () => {
    runs += 1;
    if (runs === 1) throw new Error("Gateway refused");
    return runs;
  });
  expect(await action.start()).toBeUndefined();
  expect(action.state()).toEqual({ phase: "failed", reason: "Gateway refused" });
  expect(await action.start()).toBe(2);
  expect(action.state()).toEqual({ phase: "saved" });
});

test("saved returns to idle after its hold", async () => {
  const action = createAsyncAction(async () => true, { savedFor: 40 });
  await action.start();
  expect(action.state()).toEqual({ phase: "saved" });
  await sleep(80);
  expect(action.state()).toEqual({ phase: "idle" });
});

test("a run abandoned by reset cannot change the state of a newer run", async () => {
  const older = deferred<string>();
  const newer = deferred<string>();
  const replies = [older, newer];
  const action = createAsyncAction(() => replies.shift()!.promise);
  const first = action.start();
  action.reset();
  expect(action.state()).toEqual({ phase: "idle" });
  const second = action.start();
  expect(second).not.toBe(first);
  older.reject(new Error("late failure"));
  expect(await first).toBeUndefined();
  expect(action.state()).toEqual({ phase: "pending" });
  newer.resolve("fresh");
  expect(await second).toBe("fresh");
  expect(action.state()).toEqual({ phase: "saved" });
});
