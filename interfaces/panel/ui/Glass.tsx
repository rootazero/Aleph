import { platform, shadersAvailable } from "nsh";
import { glassBackend } from "../../../packages/nsh-liquid-glass/index";
import { paneBackdrop } from "../shell/prefs";
import { bandWorkspace } from "./titleBandModel";

export { glassStyle, GlassButton, GlassGroup, GlassSurface } from "../../../packages/nsh-liquid-glass/index";

export function desktopMaterials(): boolean {
  return platform.desktop && (platform.os === "macos" || platform.os === "windows" || platform.os === "linux");
}

export function desktopMaterialAvailable(): boolean {
  return desktopMaterials() && glassBackend(platform.os, true, shadersAvailable()) !== "solid";
}

export function desktopGlass(): boolean {
  return platform.os === "macos" && platform.desktop && paneBackdrop() !== null;
}

/** The current workspace owns both the floating dock and the title controls. */
export function chatGlass(active = true): boolean {
  return active && desktopGlass() && !!bandWorkspace()?.floatingChat?.();
}
