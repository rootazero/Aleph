import { horizontalSizeClass, platform, Text, View, type JSX, type ViewProps, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { DENSITY_CLASSES, type Density } from "./prefs";

export const PANEL_NAVIGATION = "shrink-0 border-r border-sidebar-border bg-sidebar";
export const PANEL_CONTENT = "min-w-0 flex-1 bg-background";
export const PANEL_DIVIDER = "border-border";

export const touchLayout = () => !platform.desktop || (platform.os === "web" && horizontalSizeClass() === "compact");

const FRAME_CLASSES = {
  navigation: `${PANEL_NAVIGATION} min-h-0`,
  main: `${PANEL_CONTENT} min-h-0`,
  page: `${PANEL_CONTENT} min-h-0`,
  detail: `min-w-0 min-h-0 ${PANEL_DIVIDER} bg-background`,
};

export function PaneFrame(props: Pick<ViewProps, "class" | "style" | "onLayout" | "testID" | "captureKeys" | "onKeyDown"> & {
  role: keyof typeof FRAME_CLASSES;
  label?: string;
  detailEdge?: "top" | "left" | "none";
  children: JSX.Element;
}) {
  const main = props.role === "main";
  const detail = props.role === "detail";
  const role = props.role === "navigation" ? "navigation" : main || (detail && props.label) ? "region" : "group";
  const webMain = main && platform.os === "web";
  const edge = () => !detail || props.detailEdge === "none" ? "" : props.detailEdge === "top" ? "border-t" : "border-l";
  return <View role={webMain ? undefined : role} web={webMain ? { element: "main" } : undefined}
    accessibilityLabel={props.label} class={`${FRAME_CLASSES[props.role]} ${edge()} ${props.class ?? ""}`} style={props.style}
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
    class={`w-full flex-row items-center justify-start gap-2 rounded-(--radius) border border-transparent ${touchLayout() ? "min-h-11" : ""} ${DENSITY_CLASSES[props.density ?? "cozy"].row} hover:bg-muted active:bg-accent focus-visible:border-ring focus-visible:bg-muted selected:border-sidebar-border selected:bg-sidebar-accent disabled:opacity-40 ${props.class ?? ""}`}>
    {props.children ?? <Text class="text-sm text-sidebar-foreground">{props.label}</Text>}
  </Button>;
}
