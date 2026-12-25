import { platform } from "nsh";
import { paneBackdrop } from "../shell/prefs";
import { bandWorkspace } from "./titleBandModel";

export { glassStyle, GlassButton, GlassGroup, GlassSurface } from "../../../packages/nsh-liquid-glass/index";

export function desktopGlass(): boolean {
  return platform.os === "macos" && platform.desktop && paneBackdrop() !== null;
}

/** The current workspace owns both the floating dock and the title controls. */
export function chatGlass(active = true): boolean {
  return active && desktopGlass() && !!bandWorkspace()?.floatingChat?.();
}
