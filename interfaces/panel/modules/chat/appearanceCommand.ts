import { signal } from "nsh";
import { resolveMessage, type MessageRef, type Translator } from "../../i18n";
import type { AppearanceReceipt } from "../../shell/appearance";
import { ALTITUDE_LABELS, SCHEMES, type FontResult, type FontScale } from "../../shell/prefs";
import type { PanelSdk } from "../../shell/sdk";

// Match the shared parser's first word on the raw draft. Trimming first would
// turn a multiline paste with a leading or trailing newline into a command.
export function isAppearanceCommand(input: string): boolean {
  return !/[\r\n\u0085\u2028\u2029]/.test(input) && /^[\p{White_Space}\uFEFF]*\/(?:config|theme)(?:[\p{White_Space}\uFEFF]|$)/iu.test(input);
}

export function dispatchAppearanceCommand(sdk: Pick<PanelSdk, "runAppearanceCommand">, input: string): Promise<AppearanceReceipt> | null {
  if (!isAppearanceCommand(input)) return null;
  const unavailable: MessageRef = { key: "chat.panel.appearance_appearance_commands_are_unavailable", args: undefined };
  const command = input.replace(/\uFEFF/g, "").replace(/^(\p{White_Space}*)\/config/iu, "$1/config")
    .replace(/^\p{White_Space}*\/theme/iu, "/config theme desktop");
  return sdk.runAppearanceCommand?.(command).catch(() => unavailable) ?? Promise.resolve(unavailable);
}

const fontStatus: Record<FontResult["family"], (t: Translator) => string> = {
  applied: t => t("shell.panel.font_applied"),
  missing: t => t("shell.panel.font_missing"),
  inherited: t => t("shell.panel.font_inherited"),
  unverified: t => t("shell.panel.font_unverified"),
  unsupported: t => t("shell.panel.font_unsupported"),
};
const fontScale: Record<FontScale, (t: Translator) => string> = {
  compact: t => t("settings.panel.appearance_small"),
  default: t => t("settings.panel.appearance_default"),
  cozy: t => t("settings.panel.appearance_medium"),
  large: t => t("settings.panel.appearance_large"),
  largest: t => t("settings.panel.appearance_largest"),
};

export function renderAppearanceReceipt(t: Translator, receipt: AppearanceReceipt): string {
  if (typeof receipt === "string" || "key" in receipt) return resolveMessage(t, receipt);
  const system = t("settings.panel.appearance_system");
  if (receipt.target === "tui") return t("shell.panel.tui_receipt", {
    family: receipt.family ?? system,
    size: receipt.points == null ? system : `${receipt.points} pt`,
    theme: receipt.theme ?? "amber",
  });
  const { appearance, fonts, saved, usage } = receipt;
  const size = appearance.fontSize != null ? `${appearance.fontSize} pt`
    : appearance.fontScale === "default" && !appearance.fontScaleExplicit ? system : fontScale[appearance.fontScale](t);
  const summary = t("shell.panel.desktop_receipt", {
    family: appearance.fontFamily ?? system, family_status: fontStatus[fonts.family](t),
    size, size_status: fontStatus[fonts.size](t),
    scheme: SCHEMES(t).find(option => option.value === appearance.scheme)!.label,
    light: ALTITUDE_LABELS[appearance.light](t), dark: ALTITUDE_LABELS[appearance.dark](t),
  });
  const settings = saved ? summary : t("shell.panel.session_only", { settings: summary });
  return usage ? t("shell.panel.config_usage", { usage, settings }) : settings;
}

// The settings snapshot belongs to the command, while the locale belongs to the current panel.
export function appearanceReceiptSignal(t: Translator) {
  const value = signal<AppearanceReceipt>("");
  const receipt = () => renderAppearanceReceipt(t, value());
  receipt.set = (next: AppearanceReceipt) => value.set(next);
  return receipt;
}
