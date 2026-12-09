import { horizontalSizeClass, platform, Text, token, View, type JSX, type ViewProps, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { DENSITY_CLASSES, paneBackdrop, type Density } from "../shell/prefs";
import { springTransition } from "./motion";

// Columns nested inside a pane are flat: only structural columns carry the
// translucent pane surface, so the backdrop is blurred once, not per layer.
export const PANEL_NAVIGATION = "shrink-0 border-r border-border";
export const PANEL_CONTENT = "min-w-0 flex-1";
export const PANEL_DIVIDER = "border-border";

// Surfaces on the pane. A card is one step raised (a translucent lift, a
// hairline border so it holds its shape on light altitudes); a popover
// floats above everything with the edge highlight and a deeper shadow.
export const PANEL_CARD = "rounded-(--radius) border border-border bg-(--pane-raised)";
export const PANEL_POPOVER = "rounded-(--radius) border border-(--edge) bg-(--float) shadow-lg";

/** The surface for a card that shares a mounted View with another layout. */
export function panelCard(appearance: "raised" | "inset" = "raised") {
  return appearance === "inset" ? "rounded-(--radius) border border-border bg-background" : PANEL_CARD;
}

// The main column floats over the altitude ground: translucent fill, a 1 px
// highlight along its top edge, the user's corner radius and a soft shadow.
export const PANEL_PANE_SURFACE = "overflow-hidden rounded-(--radius) border-t border-(--edge) bg-(--pane) shadow-md";

/** The altitude ground, top to bottom, painted on the Shell root. */
export const groundGradient = () =>
  `linear-gradient(180deg, ${token("ground-1")}, ${token("ground-2")}, ${token("ground-3")}, ${token("ground-4")})`;

/** The top colour of the ground as 0xRRGGBB, or `undefined` before a theme is set. */
export function groundTop(): number | undefined {
  // `token()` gives colours as `#rrggbbaa`; the host takes the opaque part.
  const color = /^#([\da-f]{6})/i.exec(token("ground-1"));
  return color ? Number.parseInt(color[1], 16) : undefined;
}

export const touchLayout = () => !platform.desktop || (platform.os === "web" && horizontalSizeClass() === "compact");

const FRAME_CLASSES = {
  navigation: `${PANEL_NAVIGATION} min-h-0`,
  main: `${PANEL_CONTENT} min-h-0`,
  page: `${PANEL_CONTENT} min-h-0`,
  detail: `min-w-0 min-h-0 ${PANEL_DIVIDER}`,
};

export function PaneFrame(props: Pick<ViewProps, "class" | "style" | "onLayout" | "testID" | "captureKeys" | "onKeyDown"> & {
  role: keyof typeof FRAME_CLASSES;
  label?: string;
  detailEdge?: "top" | "left" | "none";
  /** A structural column of the Shell (sidebar, main): painted as a pane. */
  column?: boolean;
  children: JSX.Element;
}) {
  const main = props.role === "main";
  const detail = props.role === "detail";
  const role = props.role === "navigation" ? "navigation" : main || (detail && props.label) ? "region" : "group";
  const webMain = main && platform.os === "web";
  const edge = () => !detail || props.detailEdge === "none" ? "" : props.detailEdge === "top" ? "border-t" : "border-l";
  // A navigation column on the ground needs no divider: the floating main
  // pane's own edge and shadow separate the two.
  const frame = () => props.column && props.role === "navigation" ? "shrink-0 min-h-0" : FRAME_CLASSES[props.role];
  const navigation = props.role === "navigation";
  const surface = () => {
    if (!props.column) return "";
    if (touchLayout()) return "bg-(--pane)";
    // The sidebar lies flat on the ground, flush with the window: its text is
    // legible there by construction (`theme_tokens` veils the ground), and
    // nothing but the smooth gradient is behind it, so no fill and no blur.
    return navigation ? "" : PANEL_PANE_SURFACE;
  };
  const style = () => {
    const backdrop = props.column && !navigation ? paneBackdrop() : null;
    return backdrop ? { backdropFilter: backdrop, ...props.style } : props.style;
  };
  return <View role={webMain ? undefined : role} web={webMain ? { element: "main" } : undefined}
    accessibilityLabel={props.label} class={`${frame()} ${edge()} ${surface()} ${props.class ?? ""}`} style={style()}
    onLayout={props.onLayout} testID={props.testID} captureKeys={props.captureKeys} onKeyDown={props.onKeyDown}>
    {props.children}
  </View>;
}

export function NavigationRow(props: {
  label: string;
  selected?: boolean;
  disabled?: boolean;
  class?: string;
  onPress?: () => void;
  children?: JSX.Element;
  density?: Density;
  buttonRef?: (ref: ViewRef) => void;
  expanded?: boolean;
  accessibilityDescription?: string;
}) {
  return <Button accessibilityLabel={props.label} accessibilityDescription={props.accessibilityDescription}
    selected={props.selected} disabled={props.disabled}
    onPress={props.onPress} ref={props.buttonRef}
    accessibilityState={{ selected: props.selected, expanded: props.expanded }}
    class={`relative w-full flex-row items-center justify-start gap-2 rounded-(--radius) border border-transparent ${touchLayout() ? "min-h-11" : ""} ${DENSITY_CLASSES[props.density ?? "cozy"].row} transition ${springTransition("snap")} hover:bg-muted active:bg-accent focus-visible:border-ring focus-visible:bg-muted selected:border-(--edge) selected:bg-(--pane-raised) disabled:opacity-40 ${props.class ?? ""}`}>
    {props.children ?? <Text class="text-sm text-sidebar-foreground">{props.label}</Text>}
    <If when={props.selected}>
      {/* The leading bar: where the eye lands first in a left-to-right list. */}
      <View accessibilityElementsHidden class="pointer-events-none absolute bottom-1.5 left-0 top-1.5 w-0.5 rounded-full bg-primary" />
    </If>
  </Button>;
}
