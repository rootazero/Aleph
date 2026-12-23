import type { Translator } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import type { ModeRoute } from "./sessionModes";

const modeLabels: Record<string, (t: Translator) => string> = {
  auto: (t: Translator) => t("chat.panel.modelabels_auto"), chat: (t: Translator) => t("chat.panel.modelabels_chat"), work: (t: Translator) => t("chat.panel.modelabels_work"), code: (t: Translator) => t("chat.panel.modelabels_code"), design: (t: Translator) => t("chat.panel.modelabels_design"),
  research: (t: Translator) => t("chat.panel.modelabels_research"), trade: (t: Translator) => t("chat.panel.modelabels_trade"),
};

export function modeLabel(id: string, t: Translator): string {
  return Object.hasOwn(modeLabels, id) ? modeLabels[id](t) : id;
}

const fallbackLabels: Record<string, (t: Translator) => string> = {
  timeout: (t: Translator) => t("chat.panel.fallbacklabels_timeout"),
  unavailable: (t: Translator) => t("chat.panel.fallbacklabels_unavailable"),
  invalid_output: (t: Translator) => t("chat.panel.fallbacklabels_invalid_output"),
};

export function modeRouteLabel(route: ModeRoute, active: boolean, t: Translator): string {
  const turn = active ? (t("chat.panel.mode_commands_this_turn")) : (t("chat.panel.mode_commands_last_turn"));
  const label = t("chat.panel.mode_turn", { turn: String(turn), mode: String(modeLabel(route.mode, t)) });
  if (route.reason === "model") return label;
  const reason = Object.hasOwn(fallbackLabels, route.reason) ? fallbackLabels[route.reason](t)
    : (t("chat.panel.mode_commands_fallback"));
  return `${label} · ${reason}`;
}

export async function readModeCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as { mode?: string; modes?: { id: string }[] } | null;
  if (!Array.isArray(catalog?.modes)) throw new Error("Missing mode catalog");
  return { inherited: catalog.mode ?? null, modes: catalog.modes };
}
