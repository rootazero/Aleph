import type { ViewStyle } from "nsh";

export type GlassBackend = "solid" | "native" | "shader";

/** Select a candidate, not a guarantee that the compositor has a backdrop. */
export function glassBackend(os: string, enabled: boolean, available = true, version?: string): GlassBackend {
  if (!enabled) return "solid";
  if (os === "macos") return "native";
  if (os === "android") return Number(version) >= 33 ? "native" : "solid";
  return available && (os === "linux" || os === "windows") ? "shader" : "solid";
}

/** Android draws the fill even when the native backdrop has no display list yet. */
export function androidGlassFill(dark: boolean): string {
  return dark ? "#101622a0" : "#ffffff90";
}

/** Native style only. A WGSL fill needs its own view. */
export function glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle {
  if (!enabled) return { glassEffect: "none" };
  return {
    glassEffect: interactive && !reduced ? "regular interactive" : "regular",
    backdropFilter: "blur(24px) saturate(1.5)",
  };
}
