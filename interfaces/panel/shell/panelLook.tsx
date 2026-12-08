// Transitional: the kit lives in `interfaces/panel/ui`. Unmigrated pages
// import through this file until the tab-by-tab migration deletes it.
import { Text } from "nsh";
export * from "../ui";
export { PanelFloat as PanelOverlaySurface, NavigationRow as SidebarAction } from "../ui";
export { localizedTabLabel as tabLabel } from "./view";

/** Legacy: the class of a hand-styled neutral button. New code uses `PanelAction`. */
export const PANEL_CONTROL = "rounded-(--radius) border border-border px-2 py-1 text-foreground hover:bg-accent focus-visible:border-ring disabled:opacity-40";
/** Legacy: the selected look of a choice. New code uses `PanelSegmented`. */
export const PANEL_CHOICE = "selected:border-primary selected:bg-accent";

export function SidebarLabel(props: { children: string }) {
  return <Text class="text-sm text-sidebar-foreground">{props.children}</Text>;
}
