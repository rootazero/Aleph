import type { PanelSdk } from "../../shell/sdk";
import type { ModeRoute } from "./sessionModes";

const modeLabels: Record<string, [string, string]> = {
  auto: ["自动", "Auto"], chat: ["聊天", "Chat"], work: ["工作", "Work"], code: ["编程", "Code"], design: ["设计", "Design"],
  research: ["研究", "Research"], trade: ["模拟交易", "Trade (simulation)"],
};

export function modeLabel(id: string, chinese: boolean): string {
  return Object.hasOwn(modeLabels, id) ? modeLabels[id][chinese ? 0 : 1] : id;
}

const fallbackLabels: Record<string, [string, string]> = {
  timeout: ["路由超时", "Routing timed out"],
  unavailable: ["路由服务不可用", "Routing unavailable"],
  invalid_output: ["路由结果无效", "Invalid routing result"],
};

export function modeRouteLabel(route: ModeRoute, active: boolean, chinese: boolean): string {
  const turn = active ? (chinese ? "本轮" : "This turn") : (chinese ? "上轮" : "Last turn");
  const label = `${turn} ${modeLabel(route.mode, chinese)}`;
  if (route.reason === "model") return label;
  const reason = Object.hasOwn(fallbackLabels, route.reason) ? fallbackLabels[route.reason][chinese ? 0 : 1]
    : (chinese ? "路由回退" : "Fallback");
  return `${label} · ${reason}`;
}

export async function readModeCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as { mode?: string; modes?: { id: string }[] } | null;
  if (!Array.isArray(catalog?.modes)) throw new Error("Missing mode catalog");
  return { inherited: catalog.mode ?? null, modes: catalog.modes };
}
