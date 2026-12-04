import { expect, test } from "nsh/test";
import { groupToolCalls } from "./toolGroups";

test("groups only neighboring readable calls in the same run", () => {
  const rows = new Map([
    ["a", "first"], ["b", "first"], ["c", "second"], ["d", "second"],
    ["e", "second"], ["f", "second"], ["g", "second"], ["h", "second"],
  ]);
  const keys = ["a", "b", "c", "d", "edit", "e", "f", "text", "g", "h"];
  const layout = groupToolCalls(keys, (key) => rows.get(key));
  expect(layout.keys).toEqual(["a", "c", "edit", "e", "text", "g"]);
  expect(layout.groups.get("c")).toEqual(["c", "d"]);
  expect(layout.anchor.get("d")).toBe("c");
  rows.delete("d");
  expect(groupToolCalls(keys, (key) => rows.get(key)).keys).toEqual(["a", "c", "d", "edit", "e", "text", "g"]);
});

test("keeps every child addressable after a group grows or older rows prepend", () => {
  const run = (key: string) => key.startsWith("call") ? "run" : undefined;
  const layout = groupToolCalls(["older", "call1", "call2", "call3"], run);
  expect(layout.keys).toEqual(["older", "call1"]);
  expect(layout.groups.get("call1")).toEqual(["call1", "call2", "call3"]);
  expect(layout.anchor.get("call2")).toBe("call1");
  expect(layout.anchor.get("call3")).toBe("call1");
});
