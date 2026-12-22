import type { MessageRef } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";

// Match the shared parser's first word on the raw draft. Trimming first would
// turn a multiline paste with a leading or trailing newline into a command.
export function isAppearanceCommand(input: string): boolean {
  return !/[\r\n\u0085\u2028\u2029]/.test(input) && /^[\p{White_Space}\uFEFF]*\/(?:config|theme)(?:[\p{White_Space}\uFEFF]|$)/iu.test(input);
}

export function dispatchAppearanceCommand(sdk: Pick<PanelSdk, "runAppearanceCommand">, input: string): Promise<string | MessageRef> | null {
  if (!isAppearanceCommand(input)) return null;
  const unavailable: MessageRef = { key: "chat.panel.appearance_appearance_commands_are_unavailable", args: undefined };
  const command = input.replace(/\uFEFF/g, "").replace(/^(\p{White_Space}*)\/config/iu, "$1/config")
    .replace(/^\p{White_Space}*\/theme/iu, "/config theme desktop");
  return sdk.runAppearanceCommand?.(command).catch(() => unavailable) ?? Promise.resolve(unavailable);
}
