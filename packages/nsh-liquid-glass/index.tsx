import { colorScheme, platform, reduceMotion, split, View, type JSX, type ViewProps, type ViewStyle } from "nsh";
import { Button, type ButtonProps } from "nsh/base";

interface MaterialProps {
  /** Defaults to native glass on macOS. Turn off for opaque surfaces. */
  enabled?: boolean;
  /** Background when disabled. Pass null to keep a host-provided background. */
  fallbackColor?: string | null;
}

export type SurfaceProps = ViewProps & MaterialProps;
export type GlassButtonProps = ButtonProps & MaterialProps;

/** NSH selects the native implementation, or the blur on earlier macOS. */
export function glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle {
  if (!enabled) return { glassEffect: "none" };
  return {
    glassEffect: interactive && !reduced ? "regular interactive" : "regular",
    backdropFilter: "blur(24px) saturate(1.5)",
  };
}

function material(props: MaterialProps, interactive: boolean): ViewStyle {
  const enabled = props.enabled ?? platform.os === "macos";
  const style = glassStyle(enabled, interactive, reduceMotion());
  if (!enabled && props.fallbackColor !== null) style.backgroundColor = props.fallbackColor ?? (colorScheme() === "dark" ? "#292a30" : "#ffffff");
  return style;
}

/** A single material behind ordinary content. Child views keep their hit targets. */
export function GlassSurface(props: SurfaceProps): JSX.Element {
  const [own, rest] = split(props, ["enabled", "fallbackColor", "style", "children"] as const);
  return <View {...rest} style={[material(own, false), own.style]}>{own.children}</View>;
}

/** Use ordinary buttons inside a group so materials never stack. */
export function GlassGroup(props: SurfaceProps): JSX.Element {
  return <GlassSurface {...props} style={[{ flexDirection: "row", alignItems: "center" }, props.style]} />;
}

/** The button itself owns the material, focus and hit testing. */
export function GlassButton(props: GlassButtonProps): JSX.Element {
  const [own, rest] = split(props, ["enabled", "fallbackColor", "style", "disabledStyle", "children"] as const);
  // NSH also resolves disabled state from parent toolbars and toggle groups.
  return <Button {...rest} style={[material(own, true), own.style]}
    disabledStyle={[own.disabledStyle, material(own, false)]}>{own.children}</Button>;
}
