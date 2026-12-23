import { type Translator } from "../i18n";
// The command table (shell, menu and module commands) and its keyboard
// bindings. Which key a command gets — defaults, the user's overrides,
// conflicts, invalid text — is decided in Rust (`PanelModel.resolveBindings`,
// `shared_ui_logic::prefs::commands`); this file binds the outcome.
import { keymap, type KeyEvent } from "nsh";
import { PanelModel } from "aleph/panel";
import type { ChatAction } from "../modules/chat/chatActions";
import type { CommandSpec } from "./sdk";
import { tabLabel, type PanelView } from "./view";

// The shape `PanelModel.resolveBindings` returns (`src/lib.rs`).
export type ResolvedKey = {
  id: string;
  key: string | null;
  source: "default" | "user" | "cleared";
  problem: null | "invalid" | { conflict: string };
};

// Whether `mod` means Command here: NSH labels it ⌘ on Apple platforms and
// in a browser on one. Rust needs the same answer to normalise keystrokes.
const platformProbe = "mod+k";
export const APPLE = keymap.label(platformProbe).includes("⌘");

const PHYSICAL_KEYS: Record<string, string> = {
  Backquote: "`", Minus: "minus", Equal: "plus", BracketLeft: "[", BracketRight: "]", Backslash: "\\",
  Semicolon: ";", Quote: "'", Comma: ",", Period: ".", Slash: "/", Space: "space",
};
const LOGICAL_KEYS: Record<string, string> = {
  " ": "space", "+": "plus", "=": "plus", "-": "minus",
  ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right",
};

export function recordedChord(event: KeyEvent, apple: boolean): string | null {
  const { key, code, modifiers, repeat } = event;
  if (repeat || modifiers.altGraph || /^(Control|Alt|AltGraph|Shift|Meta|Super|OS)$/i.test(key)) return null;
  const physical = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(code);
  const base = physical ? (physical[1] ?? physical[2]).toLowerCase()
    : PHYSICAL_KEYS[code] ?? LOGICAL_KEYS[key] ?? key.toLowerCase();
  const keys = [];
  if (modifiers.control) keys.push(apple ? "ctrl" : "mod");
  if (modifiers.platform) keys.push(apple ? "mod" : "cmd");
  if (modifiers.alt) keys.push("alt");
  if (modifiers.shift) keys.push("shift");
  const chord = [...keys, base].join("+");
  return PanelModel.normalizeKeystroke(chord, apple) === null ? null : chord;
}

export type BindingProblem = "invalid" | { conflict: string } | { reserved: string };

function fixedOwner(key: string | null) {
  if (!key) return null;
  // Ctrl+J belongs only to the focused editor. Outside it existing device
  // bindings (including the focus filter) retain that chord.
  const fixed = [
    ["chat.bottom", "Scroll to bottom"], ["chat.save-default", "Save thinking default"],
    ["chat.cycle", "Cycle thinking"], ["chat.cancel", "Stop reply"],
    ["chat.refresh-provider", "Refresh provider"], ["chat.dismiss-request", "Cancel questions"],
  ];
  return fixed.find(([id]) => PanelModel.normalizeKeystroke(defaultKey(id)!, APPLE) === key)?.[1];
}

export function validateBinding(id: string, text: string, resolved: ResolvedKey[]): BindingProblem | null {
  const key = PanelModel.normalizeKeystroke(text, APPLE);
  if (key === null) return "invalid";
  const fixed = fixedOwner(key);
  if (fixed) return { conflict: fixed };
  const owner = resolved.find((entry) => entry.id !== id && entry.key === key && !entry.problem);
  if (owner) return { conflict: owner.id };
  try {
    const unbind = keymap.bind(key, () => {});
    unbind();
    return null;
  } catch (error) {
    return { reserved: (error as Error).message };
  }
}

export const deviceActions = PanelModel.chatActions() as ChatAction[];
export const defaultKey = (id: string) => deviceActions.find(action => action.id === id)?.default_keys[0];
const SLOT_SHORTCUTS = deviceActions.filter(action => action.id.startsWith("shell.slot.")).length;

/**
 * The shell's own commands. `web` drops the default `mod+1…9`: browsers keep
 * those for switching tabs and the page never sees them.
 */
export function shellCommands(
  actions: {
    focusFilter(): void;
    settings(): void;
    toggleScheme(): void;
    reconnect(): void;
    openSlot(index: number): void;
  },
  web: boolean,
  t: Translator,
): CommandSpec[] {
  const commands: CommandSpec[] = [
    // Keep the key used by existing device preferences.
    { id: "shell.palette", label: t("shell.panel.focus_filter"), defaultKey: defaultKey("shell.palette"), run: actions.focusFilter },
    { id: "shell.settings", label: t("shell.panel.settings"), defaultKey: defaultKey("shell.settings"), run: actions.settings },
    { id: "shell.scheme", label: t("shell.panel.toggle_light_and_dark"), run: actions.toggleScheme },
    { id: "shell.reconnect", label: t("shell.panel.reconnect_to_aleph"), run: actions.reconnect },
  ];
  for (let index = 0; index < SLOT_SHORTCUTS; index += 1) {
    commands.push({
      id: `shell.slot.${index + 1}`,
      label: t("shell.panel.open_menu_entry_index", { index: String(index + 1) }),
      defaultKey: web ? undefined : defaultKey(`shell.slot.${index + 1}`),
      run: () => actions.openSlot(index),
    });
  }
  return commands;
}

/** One "Open X" per live menu entry, community tabs included. */
export function menuCommands(t: Translator, view: PanelView | null, open: (key: string) => void): CommandSpec[] {
  if (!view) return [];
  return view.slots
    .filter((slot) => slot.state === "live")
    .map((slot) => {
      const label = tabLabel(view, slot.key, t);
      return { id: `open:${slot.key}`, label: t("shell.panel.open_name", { name: String(label) }), run: () => open(slot.key) };
    });
}

/** What key resolution needs of a command. */
export type KeyedCommand = Pick<CommandSpec, "id" | "label" | "defaultKey">;

export function resolveKeys(commands: KeyedCommand[], stored: string): ResolvedKey[] {
  const listed = commands.map((command) => ({ id: command.id, defaultKey: command.defaultKey ?? null }));
  const keys = PanelModel.resolveBindings(listed, stored, APPLE) as ResolvedKey[];
  return keys.map(entry => {
    const conflict = fixedOwner(entry.key);
    return conflict ? { ...entry, problem: { conflict } } : entry;
  });
}

/**
 * Bind every key that resolved without a problem, one `keymap.bind` each: a
 * key the platform reserves (⌘Q) throws, and only that command loses its key.
 * `failures` maps such a command to the platform's message.
 */
export function bindCommands(commands: CommandSpec[], resolved: ResolvedKey[]): { unbind(): void; failures: Map<string, string> } {
  let active = true;
  const byId = new Map(commands.map((command) => [command.id, command]));
  const unbinders: (() => void)[] = [];
  const failures = new Map<string, string>();
  for (const entry of resolved) {
    const command = byId.get(entry.id);
    if (!command || !entry.key || entry.problem) continue;
    try {
      unbinders.push(keymap.bind(entry.key, () => { if (active) command.run(); }));
    } catch (error) {
      failures.set(entry.id, (error as Error).message);
    }
  }
  return {
    unbind() {
      active = false;
      for (const unbind of unbinders) unbind();
    },
    failures,
  };
}
