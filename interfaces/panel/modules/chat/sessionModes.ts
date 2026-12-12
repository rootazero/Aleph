/** The mode catalogue Core publishes through `config.get_tool_permissions`. */
export type ModeCatalog = { ids: string[]; defaultId: string | null };
export type ModeRoute = { run_id: string; mode: string; reason: string };

export function modeRouteForTurn(preference: string | null, route: ModeRoute | null, run: string | null): ModeRoute | null {
  return preference === "auto" && route?.run_id && (!run || route.run_id === run) ? route : null;
}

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
