import type { PanelSdk } from "../../shell/sdk";

// Match the shared parser's first word on the raw draft. Trimming first would
// turn a multiline paste with a leading or trailing newline into a command.
export function isAppearanceCommand(input: string): boolean {
  return !/[\r\n\u0085\u2028\u2029]/.test(input) && /^\p{White_Space}*\/config(?:\p{White_Space}|$)/u.test(input);
}

export function dispatchAppearanceCommand(sdk: Pick<PanelSdk, "runAppearanceCommand">, input: string, chinese: boolean): Promise<string> | null {
  if (!isAppearanceCommand(input)) return null;
  const unavailable = chinese ? "当前无法执行外观命令。" : "Appearance commands are unavailable.";
  return sdk.runAppearanceCommand?.(input).catch(() => unavailable) ?? Promise.resolve(unavailable);
}
