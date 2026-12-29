import { expect, test } from "nsh/test";
import { pickerItems, type PickerItem } from "./WorkspacePicker";

const recent: PickerItem = { id: "sheet", label: "Release", key: { session: "s", kind: "sheet", id: "a" } };
const report: PickerItem = { id: "document", label: "Release", key: { session: "s", kind: "document", id: "b" } };
const action: PickerItem = { id: "files", label: "Files" };
test("workspace picker prioritizes checked objects, keeps both sources and filters the current projection", () => {
  expect(pickerItems([action, recent, report], "")).toEqual([recent, report, action]);
  expect(pickerItems([action, recent, report], "  RElea ")).toEqual([recent, report]);
  expect(pickerItems([action, report], "release")).toEqual([report]);
  expect(pickerItems([action], "release")).toEqual([]);
  expect(pickerItems([{ id: "context", label: "上下文" }], "下文").length).toBe(1);
});
