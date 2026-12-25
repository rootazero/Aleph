import { platform } from "nsh";
import { paneBackdrop } from "../shell/prefs";
import { bandWorkspace } from "./titleBandModel";

export { GlassButton, GlassGroup, GlassSurface } from "../../../packages/nsh-liquid-glass/index";

/** The current workspace owns both the floating dock and the title controls. */
export function chatGlass(active = true): boolean {
  return active && platform.os === "macos" && paneBackdrop() !== null && !!bandWorkspace()?.floatingChat?.();
}
