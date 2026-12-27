import { platform, signal } from "nsh";
import { PanelModel } from "aleph/panel";
import { glassBackend, glassShadersAvailable } from "../../../packages/nsh-liquid-glass/index";
import { paneMaterial } from "../shell/prefs";
import { isNativeDesktop } from "../shell/windowBackground";
import { bandWorkspace } from "./titleBandModel";

export { glassStyle, GlassButton, GlassGroup, GlassSurface } from "../../../packages/nsh-liquid-glass/index";

export function desktopMaterials(): boolean {
  return platform.desktop && isNativeDesktop(platform.os);
}

export function desktopMaterialAvailable(): boolean {
  if (platform.os === "linux" && PanelModel.backdropBlocked()) return false;
  return desktopMaterials() && glassBackend(platform.os, true, glassShadersAvailable()) !== "solid";
}

export function desktopGlass(): boolean {
  return paneMaterial() !== "solid" && desktopMaterialAvailable();
}

// GTK's scroll redraw alone does not invalidate an overlaid shader.
const scrollOffset = signal(0);
export function updateGlassBackdrop(y: number) {
  if (platform.os === "linux") scrollOffset.set(Math.round(y));
}
export const glassOptions = {
  get backdropVersion() { return scrollOffset(); },
  get glassVariant() { return paneMaterial() === "clear" ? "clear" as const : "frosted" as const; },
};

/** The current workspace owns both the floating dock and the title controls. */
export function chatGlass(active = true): boolean {
  return active && desktopGlass() && !!bandWorkspace()?.floatingChat?.();
}
