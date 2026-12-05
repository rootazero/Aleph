import type { PanelSdk } from "../../shell/sdk";

/** Client-owned display copy for Core's mode catalogue. */
export const MODE_LABELS: Record<string, [string, string]> = {
  chat: ["聊天", "Chat"], work: ["工作", "Work"], code: ["编程", "Code"],
};

/** The mode catalogue Core publishes through `config.get_tool_permissions`. */
export type ModeCatalog = { ids: string[]; defaultId: string | null };

/**
 * A `/mode` command: the bare command asks for the catalogue, an argument
 * selects a mode.
 */
export type ModeCommand = { kind: "help" } | { kind: "invalid" } | { kind: "select"; value: string };

/**
 * Parse the local `/mode` command. A malformed invocation stays local.
 */
export function parseModeCommand(text: string): ModeCommand | null {
  const parts = text.trim().split(/\s+/);
  if (parts[0].toLowerCase() !== "/mode") return null;
  if (parts.length === 1) return { kind: "help" };
  if (parts.length > 2) return { kind: "invalid" };
  return { kind: "select", value: parts[1] };
}

/**
 * The value a `/mode <id>` command writes. `default` is reserved for
 * clearing the override. Unknown IDs are refused with Core's choices.
 */
export function resolveModeValue(value: string, catalog: ModeCatalog | null):
  { ok: true; value: string | null } | { ok: false; error: string } {
  if (value === "default") return { ok: true, value: null };
  if (catalog && !catalog.ids.includes(value)) {
    return {
      ok: false,
      error: catalog.ids.length === 0
        ? "No conversation mode is available."
        : `Unknown mode: ${value}. Choose ${catalog.ids.join(", ")}.`,
    };
  }
  return { ok: true, value };
}

/** The display name of a mode id; an id the client does not know shows as itself. */
export function modeLabel(id: string, chinese: boolean): string {
  const label = MODE_LABELS[id];
  return label ? label[chinese ? 0 : 1] : id;
}

/**
 * Read Core's mode catalogue. `null` when Core cannot answer, in which case
 * the client leaves the choice to Core.
 */
export async function readModeCatalog(sdk: PanelSdk): Promise<ModeCatalog | null> {
  try {
    const catalog = await sdk.invoke("config.get_tool_permissions") as
      { mode?: unknown; modes?: unknown } | null;
    if (!Array.isArray(catalog?.modes)) return null;
    const ids = catalog.modes
      .map((row) => (row as { id?: unknown })?.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0);
    const defaultId = typeof catalog?.mode === "string" && catalog.mode.length > 0 ? catalog.mode : null;
    return sdk.active() ? { ids, defaultId } : null;
  } catch {
    return null;
  }
}
