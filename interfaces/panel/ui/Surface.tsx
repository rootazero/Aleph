import { colorScheme, context, horizontalSizeClass, platform, Text, token, View, type JSX, type ViewProps, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { DENSITY_CLASSES, paneAppearance, paneBackdrop, paneMaterial, type Density } from "../shell/prefs";
import { springTransition } from "./motion";
import { desktopGlass, glassOptions, glassStyle, GlassSurface } from "./Glass";
import { bandInset, windowScheme } from "./titleBandModel";
import { resolvePanelGround, systemSidebar } from "../shell/windowBackground";

// Columns nested inside a pane are flat: only structural columns carry the
// translucent pane surface, so the backdrop is blurred once, not per layer.
export const PANEL_NAVIGATION = "shrink-0 border-r border-border";
export const PANEL_CONTENT = "min-w-0 flex-1";
export const PANEL_DIVIDER = "border-border";

// Surfaces on the pane. A card is one step raised (a translucent lift, a
// hairline border so it holds its shape on light altitudes); a popover
// floats above everything with the edge highlight and a deeper shadow.
export const PANEL_CARD = "rounded-(--radius) border border-border bg-(--pane-raised)";
const FLOAT_SHAPE = "rounded-(--radius) border border-(--edge) shadow-lg";
export const PANEL_POPOVER = `${FLOAT_SHAPE} bg-(--float)`;

export function popupSurface(selector = true) {
  // A separate popup layer cannot capture the window below it on GTK or Win32.
  return selector && platform.os === "macos" && desktopGlass()
    ? { class: FLOAT_SHAPE, style: glassStyle(true, false, false) }
    : { class: PANEL_POPOVER, style: undefined };
}

/**
 * The surface for a card that shares a mounted View with another layout:
 * raised on the pane, inset below it, or floating over a canvas.
 */
export function panelCard(appearance: "raised" | "inset" | "floating" = "raised") {
  if (appearance === "inset") return "rounded-(--radius) border border-border bg-background";
  return appearance === "floating" ? PANEL_POPOVER : PANEL_CARD;
}

/**
 * The surface of a selectable list row: quiet until hovered or focused, a
 * raised fill with the edge highlight when selected. Layout is the caller's.
 */
export function rowSurface(selected = false) {
  const state = selected ? "border-(--edge) bg-(--pane-raised)" : "border-transparent";
  return `rounded-(--radius) border ${state} transition ${springTransition("snap")} hover:bg-muted active:bg-accent focus-visible:border-ring focus-visible:bg-muted disabled:opacity-40`;
}

// The main column floats over the altitude ground: translucent fill, a 1 px
// highlight along its top edge, the user's corner radius and a soft shadow.
export const PANEL_PANE_SURFACE = "overflow-hidden rounded-(--radius) border-t border-(--edge) bg-(--pane) shadow-md";

export const panelGround = () => resolvePanelGround(platform.os, colorScheme(), paneAppearance(), windowScheme());

/** The altitude ground, top to bottom, painted on the Shell root. */
export const groundGradient = () =>
  `linear-gradient(180deg, ${token("ground-1")}, ${token("ground-2")}, ${token("ground-3")}, ${token("ground-4")})`;

export const touchLayout = () => !platform.desktop || (platform.os === "web" && horizontalSizeClass() === "compact");

const FRAME_CLASSES = {
  navigation: `${PANEL_NAVIGATION} min-h-0`,
  main: `${PANEL_CONTENT} min-h-0`,
  page: `${PANEL_CONTENT} min-h-0`,
  detail: `min-w-0 min-h-0 ${PANEL_DIVIDER}`,
};

export const NavigationColumn = context(false);

// The rim and tint share the column's glass. Never allocate a material per row.
export function navigationHighlight(selected: boolean, hovered?: boolean, disabled = false) {
  const hover = "border-(--edge) bg-primary/10";
  const appearance = selected ? "border-(--edge) bg-sidebar-accent"
    : hovered && !disabled ? hover : "border-transparent";
  const feedback = disabled ? "" : `${!selected && hovered === undefined ? "hover:border-(--edge) hover:bg-primary/10" : ""} active:bg-primary/25 focus-visible:border-ring`;
  return `rounded-(--radius) border ${appearance} ${feedback} disabled:opacity-40`;
}

export function PaneFrame(props: Pick<ViewProps, "class" | "style" | "onLayout" | "testID" | "captureKeys" | "onKeyDown"> & {
  role: keyof typeof FRAME_CLASSES;
  label?: string;
  detailEdge?: "top" | "left" | "none";
  /** A structural column of the Shell (sidebar, main): painted as a pane. */
  column?: boolean;
  flush?: boolean;
  children: JSX.Element;
}) {
  const main = props.role === "main";
  const detail = props.role === "detail";
  const role = props.role === "navigation" ? "navigation" : main || (detail && props.label) ? "region" : "group";
  const webMain = main && platform.os === "web";
  const edge = () => !detail || props.detailEdge === "none" ? "" : props.detailEdge === "top" ? "border-t" : "border-l";
  const frame = () => props.column && props.role === "navigation" ? "shrink-0 min-h-0" : FRAME_CLASSES[props.role];
  const navigation = props.role === "navigation";
  const plainMain = () => main && panelGround() !== "altitude";
  const surface = () => {
    if (!props.column) return "";
    if (plainMain()) return "overflow-hidden";
    if (main && props.flush) return "overflow-hidden bg-(--pane)";
    if (touchLayout()) return "bg-(--pane)";
    // The ground veil keeps the transparent navigation fallback legible.
    return navigation ? "" : PANEL_PANE_SURFACE;
  };
  const style = () => {
    if (!props.column) return props.style;
    const backdrop = navigation || plainMain() ? null : paneBackdrop();
    const inset = bandInset();
    return { ...(backdrop && { backdropFilter: backdrop }), ...props.style, ...(inset > 0 && { paddingTop: inset }) };
  };
  const sidebar = () => systemSidebar(platform.os, panelGround(), paneMaterial());
  const Frame = navigation && props.column ? (frameProps: ViewProps) =>
    <GlassSurface {...frameProps} enabled={desktopGlass() && !sidebar()} glassVariant={glassOptions.glassVariant}
      macos={sidebar() ? { backdrop: { material: "sidebar", blending: "behindWindow", state: "followsWindowActiveState" } } : undefined}
      glassRadius={0} fallbackColor={null} /> : View;
  return <Frame role={webMain ? undefined : role} web={webMain ? { element: "main" } : undefined}
    accessibilityLabel={props.label} class={`${frame()} ${edge()} ${surface()} ${props.class ?? ""}`} style={style()}
    onLayout={props.onLayout} testID={props.testID} captureKeys={props.captureKeys} onKeyDown={props.onKeyDown}>
    {navigation && props.column ? <NavigationColumn.Provider value={true}>{props.children}</NavigationColumn.Provider> : props.children}
  </Frame>;
}

// Adjacent navigation rows share one pitch. Let large fonts and summaries grow.
export function navigationRowHeight(density: Density = "compact") {
  return touchLayout() ? 44 : DENSITY_CLASSES[density].navigationHeight;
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
  onLayout?: ViewProps["onLayout"];
  expanded?: boolean;
  accessibilityDescription?: string;
}) {
  const column = NavigationColumn();
  const surface = () => column && desktopGlass()
    ? navigationHighlight(!!props.selected, undefined, props.disabled) : rowSurface(props.selected);
  return <Button accessibilityLabel={props.label} accessibilityDescription={props.accessibilityDescription}
    selected={props.selected} disabled={props.disabled}
    onPress={props.onPress} ref={props.buttonRef} onLayout={props.onLayout}
    accessibilityState={{ selected: props.selected, expanded: props.expanded }}
    style={{ minHeight: navigationRowHeight(props.density) }}
    class={`relative w-full flex-row items-center justify-start gap-2 ${surface()} ${DENSITY_CLASSES[props.density ?? "compact"].row} ${props.class ?? ""}`}>
    {props.children ?? <Text class="text-sm text-sidebar-foreground">{props.label}</Text>}
    <If when={props.selected}>
      {/* The leading bar: where the eye lands first in a left-to-right list. */}
      <View accessibilityElementsHidden class="pointer-events-none absolute bottom-1.5 left-0 top-1.5 w-0.5 rounded-full bg-primary" />
    </If>
  </Button>;
}
