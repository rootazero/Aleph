import { expect, test } from "nsh/test";
import { SPRINGS, springTo, staggerDelay } from "./motion";

function recorder() {
  const calls: string[] = [];
  return {
    calls,
    value: {
      set: (to: number) => { calls.push(`set ${to}`); },
      spring: (to: number, options?: { stiffness?: number; damping?: number }) => {
        calls.push(`spring ${to} ${options?.stiffness}/${options?.damping}`);
        return Promise.resolve({ finished: true });
      },
    },
  };
}

test("stagger steps 24 ms and stops after three items", () => {
  expect([0, 1, 2, 3, 9, -1].map(staggerDelay)).toEqual([0, 24, 48, 72, 72, 0]);
});

test("springTo uses the named spring", () => {
  const { calls, value } = recorder();
  springTo(value, 1, "snap", { reduced: false });
  springTo(value, 0, "settle", { reduced: false });
  expect(calls).toEqual([
    `spring 1 ${SPRINGS.snap.stiffness}/${SPRINGS.snap.damping}`,
    `spring 0 ${SPRINGS.settle.stiffness}/${SPRINGS.settle.damping}`,
  ]);
});

test("under reduced motion springTo lands on the target at once", () => {
  const { calls, value } = recorder();
  springTo(value, 6, "glide", { reduced: true });
  expect(calls).toEqual(["set 6"]);
});

test("a jump lands at once, and a placement that travels still honours reduced motion", () => {
  const { calls, value } = recorder();
  springTo(value, 3, "snap", { jump: true, reduced: false });
  springTo(value, 4, "snap", { jump: false, reduced: true });
  expect(calls).toEqual(["set 3", "set 4"]);
});
