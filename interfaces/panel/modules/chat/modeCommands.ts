import type { PanelSdk } from "../../shell/sdk";

const aliases = ["chat", "work", "code"] as const;

export const modeCommands = [
  { syntax: "/mode", hint: "Show or change the conversation mode" },
  ...aliases.map((id) => ({ syntax: `/${id}`, hint: `Switch to ${id} mode` })),
];

export function parseModeCommand(text: string): { selection?: string } | null {
  const [command, ...args] = text.trim().toLowerCase().split(/\s+/);
  if (command === "/mode") return { selection: args.length ? args.join(" ") : undefined };
  const alias = aliases.find((id) => command === `/${id}`);
  return alias && args.length === 0 ? { selection: alias } : null;
}

export async function readModeCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as { mode?: string; modes?: { id: string }[] } | null;
  if (!Array.isArray(catalog?.modes)) throw new Error("Missing mode catalog");
  return { inherited: catalog.mode ?? null, modes: catalog.modes };
}
