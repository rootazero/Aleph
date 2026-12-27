import type { platform } from "nsh";
import type { Appearance } from "./prefs";

export function isNativeDesktop(os: typeof platform.os): boolean {
  return os === "macos" || os === "windows" || os === "linux";
}

/** Only the default frosted preset delegates the column to AppKit. */
export function systemSidebar(os: typeof platform.os, ground: ReturnType<typeof resolvePanelGround>, material: Appearance["translucency"]) {
  return os === "macos" && ground !== "altitude" && material === "frosted";
}

/** Match the active Rust default altitude after resolving the system scheme. */
export function resolvePanelGround(
  os: typeof platform.os, scheme: "light" | "dark", appearance: Pick<Appearance, "light" | "dark"> | null,
  windowScheme: "light" | "dark" | null,
): "window" | "background" | "altitude" {
  if (!isNativeDesktop(os) || !appearance) return "altitude";
  const defaultAltitude = scheme === "light" ? appearance.light === "cloudLine" : appearance.dark === "andromeda";
  if (!defaultAltitude) return "altitude";
  return windowScheme === scheme ? "window" : "background";
}
