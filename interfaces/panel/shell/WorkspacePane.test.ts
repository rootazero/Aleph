import { expect, test } from "nsh/test";
import { snapWidth } from "./WorkspacePane";

test("workspace width snaps to its default within 12 px and lets go beyond", () => {
  const rest = 400;
  expect(snapWidth(rest + 10, rest)).toBe(rest);
  expect(snapWidth(rest - 12, rest)).toBe(rest);
  expect(snapWidth(rest + 13, rest)).toBe(rest + 13);
  expect(snapWidth(rest - 13, rest)).toBe(rest - 13);
});
