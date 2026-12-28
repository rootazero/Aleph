import type { Translator } from "../i18n";
// Personal preferences: read and write them, and apply appearance to the
// running app. The rules (defaults, repair, the theme tokens) live in Rust
// (`PanelModel.prefs`, `shared_ui_logic::prefs`); this file only wires them.
import { host, platform, setColorScheme, setTheme, signal, Storage, type Theme } from "nsh";
import { PanelModel } from "aleph/panel";
import { isNativeDesktop } from "./windowBackground";

// One per device, not per Gateway: same as `shared_ui_logic::prefs::PREFS_STORAGE_KEY`.
export const PREFS_KEY = "aleph.panel.prefs.v1";

export type Scheme = "system" | "light" | "dark";
export type LightAltitude = "sunrise" | "cloudLine" | "cruising";
export type DarkAltitude =
  | "stratosphere" | "karmanLine" | "lowOrbit" | "pleiades" | "orionNebula" | "andromeda" | "edgeOfLight";
export type Translucency = "solid" | "frosted" | "clear";

export const SCHEMES = (t: Translator) => [
  { value: "system", label: t("settings.panel.appearance_system") },
  { value: "light", label: t("settings.panel.appearance_light") },
  { value: "dark", label: t("settings.panel.appearance_dark") },
] as const;

export const TRANSLUCENCIES = (t: Translator) => [
  { value: "solid", label: t("settings.panel.appearance_solid") },
  { value: "frosted", label: t("settings.panel.appearance_frosted") },
  { value: "clear", label: t("settings.panel.appearance_transparent") },
] as const;

/** One entry of `PanelModel.altitudes()`: a gradient the Panel can stand on. */
export type Altitude = {
  id: LightAltitude | DarkAltitude;
  name: string;
  height: string;
  scheme: "light" | "dark";
  stops: [string, string, string, string];
};

export const ALTITUDE_LABELS: Record<LightAltitude | DarkAltitude, (t: Translator) => string> = {
  sunrise: t => t("settings.panel.altitude_sunrise"),
  cloudLine: t => t("settings.panel.altitude_cloud_line"),
  cruising: t => t("settings.panel.altitude_cruising"),
  stratosphere: t => t("settings.panel.altitude_stratosphere"),
  karmanLine: t => t("settings.panel.altitude_karman_line"),
  lowOrbit: t => t("settings.panel.altitude_low_orbit"),
  pleiades: t => t("settings.panel.altitude_pleiades"),
  orionNebula: t => t("settings.panel.altitude_orion_nebula"),
  andromeda: t => t("settings.panel.altitude_andromeda"),
  edgeOfLight: t => t("settings.panel.altitude_edge_of_light"),
};

/**
 * Whether this renderer draws `backdropFilter`. Linux does not, so its panes
 * are made more opaque by the theme rather than showing a sharp gradient.
 */
export function backdropBlurred(): boolean {
  return platform.os !== "linux";
}

// Measured in the altitude run (docs/superpowers/runs): 24 px keeps chat
// scrolling free of hitches on the Mac mini M4.
const PANE_BLUR = "blur(24px) saturate(1.5)";
const appliedAppearance = signal<Appearance | null>(null);
export const paneAppearance = () => appliedAppearance();
export const paneMaterial = () => paneAppearance()?.translucency ?? "solid";

/** The backdrop filter of structural panes; `null` when panes are solid or nothing is blurred. */
export const paneBackdrop = () => paneMaterial() !== "solid" && backdropBlurred() ? PANE_BLUR : null;

export type FontScale = "compact" | "default" | "cozy" | "large" | "largest";
export type Roundness = "sharp" | "slight" | "default" | "round" | "extra";
export type Density = "compact" | "cozy" | "spacious";

export type Appearance = {
  scheme: Scheme;
  light: LightAltitude;
  dark: DarkAltitude;
  translucency: Translucency;
  fontScale: FontScale;
  fontScaleExplicit?: boolean;
  fontFamily?: string | null;
  fontSize?: number | null;
  roundness: Roundness;
  density: Density;
};

export type DiffViewMode = "auto" | "unified" | "split";

export type Binding = { key: string } | "cleared";

// The shape `PanelModel.prefs` returns (`src/lib.rs`).
export type Prefs = {
  appearance: Appearance;
  diffViewMode: DiffViewMode;
  workspaceWidth: number | null;
  rightWorkspaceSlot: string | null;
  typingSpeed: number;
  keybindings: Record<string, Binding>;
  stored: string;
  repair: "corrupt" | "unknown_version" | null;
  theme: Theme;
  fontFactor: number | null;
  density: Density;
};

// Row padding and gaps per density. NSH fixes its spacing unit at build
// time, so density is a class choice rather than a theme token.
export const DENSITY_CLASSES: Record<Density, { row: string; gap: string; navigationHeight: number }> = {
  compact: { row: "px-2 py-1", gap: "gap-1", navigationHeight: 30 },
  cozy: { row: "px-3 py-1", gap: "gap-1.5", navigationHeight: 34 },
  spacious: { row: "px-3 py-1.5", gap: "gap-2", navigationHeight: 38 },
};

/** Absence is safe to migrate. A failed read must not seed defaults. */
export async function loadStored(): Promise<string | null | undefined> {
  try {
    const stored = await Storage.getItem(PREFS_KEY);
    if (stored != null || platform.os !== "web" || !host.available()) return stored ?? null;
    const legacy = await host.call("aleph.legacyBrowserPrefs", null).catch(error => {
      if (String(error).includes('handles no "aleph.legacyBrowserPrefs"')) return null;
      throw error;
    });
    if (!legacy || typeof legacy !== "object" || !Object.values(legacy).some((value) => typeof value === "string")) {
      return null;
    }
    // Prefer an existing NSH preference if another tab created it meanwhile.
    const current = await Storage.getItem(PREFS_KEY);
    if (current != null) return current;
    const imported = PanelModel.legacyBrowserPrefs(legacy);
    await persistPrefs(imported);
    return imported;
  } catch {
    return undefined;
  }
}

/** The preferences a stored text (or none) gives, repaired if needed. */
export function readPrefs(stored: string | null): Prefs {
  const prefs = PanelModel.prefs(stored, backdropBlurred()) as Prefs & {
    theme: Theme & { desktop: Pick<Theme["cssVars"], "light" | "dark"> };
  };
  const { cssVars, desktop } = prefs.theme;
  const native = isNativeDesktop(platform.os);
  return { ...prefs, theme: { cssVars: native ? { ...cssVars, ...desktop } : cssVars } };
}

// Writes run one after another, so the last edit is the one that stays
// stored even when an earlier write is still pending.
let pendingWrite: Promise<unknown> = Promise.resolve();

/**
 * Store a stored form the model returned. Resolves `false` when the device
 * refused it (storage full, unavailable); the edit still shows until the
 * Panel restarts.
 */
export function persistPrefs(stored: string): Promise<boolean> {
  const write = pendingWrite.then(() => Storage.setItem(PREFS_KEY, stored)).then(
    () => true,
    () => false,
  );
  pendingWrite = write;
  return write;
}

export type FontResult = {
  factor: number | null;
  size: "applied" | "inherited" | "unsupported";
  family: "applied" | "missing" | "inherited" | "unverified" | "unsupported";
};

/** A host reply describes rendering, independently of whether the edit was saved. */
export async function applyPrefs(prefs: Prefs): Promise<FontResult> {
  const family = prefs.appearance.fontFamily;
  const points = prefs.appearance.fontSize;
  // Native hosts check the face before applying a token override. On the web
  // the theme itself supplies the face to NSH's text measurement engine.
  if (family && platform.os !== "web") {
    const theme = JSON.parse(JSON.stringify(prefs.theme));
    delete theme.cssVars.theme["font-sans"];
    setTheme(theme);
  } else setTheme(prefs.theme);
  setColorScheme(prefs.appearance.scheme);
  appliedAppearance.set(prefs.appearance);
  const unsupported: FontResult = { factor: null, size: "unsupported", family: "unsupported" };
  if (!host.available()) return unsupported;
  try {
    const factor = prefs.fontFactor;
    const request = { factor, family: family ?? null, points: points ?? null };
    const result = await host.call("aleph.fontScale", request).catch(error => {
      if (!family && !points && String(error).includes("font scale must be a number")) return null;
      throw error;
    }) as FontResult | null;
    if (result && typeof result.size === "string") return result;
    if (family || points) return unsupported;
    // Hosts supporting only the original numeric scale protocol.
    await host.call("aleph.fontScale", factor);
    return { factor, family: "inherited", size: factor == null ? "inherited" : "applied" };
  } catch {
    return unsupported;
  }
}
