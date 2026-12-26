import type { ViewStyle } from "nsh";

export type GlassBackend = "solid" | "native" | "shader";

/** The material the app asks for. */
export type GlassVariant = "frosted" | "clear";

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

/** Only Android renders the app's variant. The other platforms keep their own effect. */
export function nativeGlassStyle(os: string, enabled: boolean, interactive: boolean, reduced: boolean, variant?: GlassVariant): ViewStyle {
  return nativeStyle(enabled, interactive, reduced, os === "android" ? variant : undefined);
}

/** Native style only. A WGSL fill needs its own view. */
export function glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle {
  return nativeStyle(enabled, interactive, reduced);
}

/** The native material a platform draws, with the reaction to presses. */
function nativeStyle(enabled: boolean, interactive: boolean, reduced: boolean, variant?: GlassVariant): ViewStyle {
  if (!enabled) return { glassEffect: "none" };
  const material = variant === "clear" ? "clear" : "regular";
  const effect = interactive && !reduced
    ? material === "clear" ? "clear interactive" : "regular interactive"
    : material;
  return { glassEffect: effect, backdropFilter: "blur(24px) saturate(1.5)" };
}
