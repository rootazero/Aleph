import type { PanelSdk } from "../../shell/sdk";

const aliases = ["chat", "work", "code"] as const;
const modeLabels: Record<string, [string, string]> = {
  chat: ["聊天", "Chat"], work: ["工作", "Work"], code: ["编程", "Code"],
};

export function modeLabel(id: string, chinese: boolean): string {
  return Object.hasOwn(modeLabels, id) ? modeLabels[id][chinese ? 0 : 1] : id;
}

export function modeCommandEntries(modes: { id: string }[]) {
  const ids = new Set(modes.map(({ id }) => id));
  ids.delete("default");
  return [
    { syntax: "/mode", hint: "Show or change the conversation mode" },
    ...aliases.map((id) => ({ syntax: `/${id}`, hint: `Switch to ${modeLabel(id, false)} mode` })),
    ...Array.from(ids, (id) => ({ syntax: `/mode ${id}`, hint: `Switch to ${modeLabel(id, false)} mode` })),
    { syntax: "/mode default", hint: "Use the default conversation mode" },
  ];
}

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
