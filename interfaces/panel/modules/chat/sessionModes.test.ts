import { expect, test } from "nsh/test";
import { modeLabel } from "./modeCommands";
import { parseModeCommand, resolveModeValue } from "./sessionModes";

test("the mode command matches exactly", () => {
  expect(parseModeCommand("/mode")).toEqual({ kind: "help" });
  expect(parseModeCommand("/mode code")).toEqual({ kind: "select", value: "code" });
  expect(parseModeCommand("  /mode   code  ")).toEqual({ kind: "select", value: "code" });
  expect(parseModeCommand("/modeX")).toBe(null);
  expect(parseModeCommand("/mode code extra")).toEqual({ kind: "invalid" });
  expect(parseModeCommand("/MODE Design")).toEqual({ kind: "select", value: "Design" });
  expect(parseModeCommand("use /mode code")).toBe(null);
  expect(parseModeCommand("")).toBe(null);
});

test("a mode Core does not offer is refused with Core's choices", () => {
  const catalog = { ids: ["chat", "work", "code"], defaultId: "work" };
  expect(resolveModeValue("code", catalog)).toEqual({ ok: true, value: "code" });
  expect(resolveModeValue("default", catalog)).toEqual({ ok: true, value: null });
  expect(resolveModeValue("default", { ids: ["default"], defaultId: "default" })).toEqual({ ok: true, value: null });
  expect(resolveModeValue("design", catalog)).toEqual({
    ok: false, error: "Unknown mode: design. Choose chat, work, code.",
  });
  expect(resolveModeValue("design", { ids: [], defaultId: null })).toEqual({
    ok: false, error: "No conversation mode is available.",
  });
});

test("an unreadable catalogue leaves the choice to Core", () => {
  expect(resolveModeValue("design", null)).toEqual({ ok: true, value: "design" });
  expect(resolveModeValue("default", null)).toEqual({ ok: true, value: null });
});

test("a mode label falls back to the id Core named", () => {
  expect(modeLabel("code", false)).toBe("Code");
  expect(modeLabel("code", true)).toBe("编程");
  expect(modeLabel("design", false)).toBe("Design");
  expect(modeLabel("future", false)).toBe("future");
});
