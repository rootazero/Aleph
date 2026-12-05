import { platform, Text, View, type JSX, type ViewProps, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { DENSITY_CLASSES, type Density } from "./prefs";

const FRAME_CLASSES = {
  navigation: "shrink-0 min-h-0 border-r border-sidebar-border bg-sidebar",
  main: "flex-1 min-w-0 min-h-0 bg-background",
  detail: "min-w-0 min-h-0 border-l border-border bg-background",
};

export function PaneFrame(props: Pick<ViewProps, "class" | "style" | "onLayout" | "testID"> & {
  role: keyof typeof FRAME_CLASSES;
  label?: string;
  children: JSX.Element;
}) {
  const main = props.role === "main";
  const role = props.role === "navigation" ? "navigation" : main ? "region" : "group";
  const webMain = main && platform.os === "web";
  return <View role={webMain ? undefined : role} web={webMain ? { element: "main" } : undefined}
    accessibilityLabel={props.label} class={`${FRAME_CLASSES[props.role]} ${props.class ?? ""}`} style={props.style}
    onLayout={props.onLayout} testID={props.testID}>
    {props.children}
  </View>;
}

export function NavigationRow(props: {
  label: string;
  selected: boolean;
  onPress?: () => void;
  children?: JSX.Element;
  density?: Density;
  buttonRef?: (ref: ViewRef) => void;
  expanded?: boolean;
}) {
  return <Button accessibilityLabel={props.label} selected={props.selected} onPress={props.onPress} ref={props.buttonRef}
    accessibilityState={{ selected: props.selected, expanded: props.expanded }}
    class={`w-full flex-row items-center justify-start gap-2 rounded-(--radius) ${DENSITY_CLASSES[props.density ?? "cozy"].row} hover:bg-muted focus-visible:bg-muted selected:bg-sidebar-accent`}>
    {props.children ?? <Text class="text-sm text-sidebar-foreground">{props.label}</Text>}
  </Button>;
}
