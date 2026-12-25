import type { ViewStyle } from "nsh";

export type GlassBackend = "solid" | "native" | "shader";

/** Select a candidate, not a guarantee that the compositor has a backdrop. */
export function glassBackend(os: string, enabled: boolean, available = true): GlassBackend {
  if (!enabled) return "solid";
  if (os === "macos" || os === "android") return "native";
  return available && (os === "linux" || os === "windows") ? "shader" : "solid";
}

/** Native style only. A WGSL fill needs its own view. */
export function glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle {
  if (!enabled) return { glassEffect: "none" };
  return {
    glassEffect: interactive && !reduced ? "regular interactive" : "regular",
    backdropFilter: "blur(24px) saturate(1.5)",
  };
}
