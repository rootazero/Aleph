import type { PanelSdk } from "../../shell/sdk";

const modeLabels: Record<string, [string, string]> = {
  chat: ["聊天", "Chat"], work: ["工作", "Work"], code: ["编程", "Code"], design: ["设计", "Design"],
};

export function modeLabel(id: string, chinese: boolean): string {
  return Object.hasOwn(modeLabels, id) ? modeLabels[id][chinese ? 0 : 1] : id;
}

export async function readModeCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as { mode?: string; modes?: { id: string }[] } | null;
  if (!Array.isArray(catalog?.modes)) throw new Error("Missing mode catalog");
  return { inherited: catalog.mode ?? null, modes: catalog.modes };
}
