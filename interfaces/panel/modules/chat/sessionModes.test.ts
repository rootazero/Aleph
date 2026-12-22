import { expect, test } from "nsh/test";
import { modeLabel, modeRouteLabel } from "./modeCommands";
import { modeRouteForTurn, parseModeCommand, resolveModeValue } from "./sessionModes";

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

test("Auto pins the preference and default clears it even when Auto is inherited", () => {
  const catalog = { ids: ["auto", "work"], defaultId: "auto" };
  expect(parseModeCommand("/mode auto")).toEqual({ kind: "select", value: "auto" });
  expect(resolveModeValue("auto", catalog)).toEqual({ ok: true, value: "auto" });
  expect(resolveModeValue("default", catalog)).toEqual({ ok: true, value: null });
  expect(modeLabel("auto", false)).toBe("Auto");
  expect(modeLabel("auto", true)).toBe("自动");
});

test("only Auto exposes the matching turn, including restored Design", () => {
  const route = { run_id: "first", mode: "design", reason: "model" };
  expect(modeRouteForTurn("auto", route, "first")).toEqual(route);
  expect(modeRouteForTurn("auto", route, null)).toEqual(route);
  expect(modeRouteForTurn("auto", route, "second")).toBe(null);
  expect(modeRouteForTurn("work", route, "first")).toBe(null);
  expect(modeRouteForTurn(null, route, "first")).toBe(null);
  expect(modeRouteForTurn("auto", null, "first")).toBe(null);
  expect(modeRouteLabel(route, true, false)).toBe("This turn Design");
  expect(modeRouteLabel(route, false, true)).toBe("上轮 设计");
});

test("a routing fallback is visible even if the reason is new", () => {
  const route = { run_id: "second", mode: "chat", reason: "timeout" };
  expect(modeRouteLabel(route, false, false)).toBe("Last turn Chat · Routing timed out");
  expect(modeRouteLabel({ ...route, reason: "unavailable" }, true, true)).toBe("本轮 聊天 · 路由服务不可用");
  expect(modeRouteLabel({ ...route, reason: "invalid_output" }, true, false)).toContain("Invalid routing result");
  expect(modeRouteLabel({ ...route, reason: "uncertain" }, true, false)).toContain("Fallback");
});

test("a mode label falls back to the id Core named", () => {
  expect(modeLabel("code", false)).toBe("Code");
  expect(modeLabel("code", true)).toBe("编程");
  expect(modeLabel("design", false)).toBe("Design");
  expect(modeLabel("future", false)).toBe("future");
});

test("Trade history stays labeled after Core removes the mode", () => {
  const route = { run_id: "earlier", mode: "trade", reason: "model" };
  expect(modeRouteLabel(route, false, true)).toBe("上轮 模拟交易");
  expect(modeLabel("trade", false)).toBe("Trade (simulation)");
  expect(resolveModeValue("trade", { ids: ["chat"], defaultId: "chat" }).ok).toBe(false);
});
