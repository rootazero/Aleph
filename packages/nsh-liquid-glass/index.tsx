import { colorScheme, platform, reduceMotion, Shader, shadersAvailable, signal, split, View, type JSX, type ViewProps, type ViewStyle } from "nsh";
import { Button, type ButtonProps } from "nsh/base";
import { glassBackend, glassStyle } from "./material";
import { GLASS_SHADER } from "./shader";

export { glassBackend, glassStyle, type GlassBackend } from "./material";

interface MaterialProps {
  /** Other hosts opt in after verifying the surface can sample its backdrop. */
  enabled?: boolean;
  /** Pass null for a host-provided background when the effect is off. */
  fallbackColor?: string | null;
  /** Match a custom rounded rectangle. The default is a capsule. */
  glassRadius?: number;
  glassTone?: "light" | "dark";
  glassVariant?: "frosted" | "clear";
}

export type SurfaceProps = ViewProps & MaterialProps;
export type GlassButtonProps = ButtonProps & MaterialProps;

const fields = ["enabled", "fallbackColor", "glassRadius", "glassTone", "glassVariant", "style", "children"] as const;

function material(props: MaterialProps) {
  const failed = signal(false);
  const dark = () => (props.glassTone ?? colorScheme()) === "dark";
  const base = () => props.fallbackColor ?? (dark() ? "#202431" : "#ffffff");
  const requested = () => props.enabled ?? platform.os === "macos";
  const route = () => glassBackend(platform.os, requested(), shadersAvailable() && !failed());
  function style(interactive: boolean): ViewStyle {
    const result = glassStyle(route() === "native", interactive, reduceMotion());
    if (route() === "solid" && (requested() || props.fallbackColor !== null)) result.backgroundColor = base();
    return result;
  }
  // Keep the opaque fallback on the fill itself. An opaque parent would
  // become the backdrop, hiding all motion in the scene below the control.
  function Fill(state: { pressed?: boolean }) {
    const radius = () => Math.max(0, props.glassRadius ?? 9999);
    return <If when={route() === "shader"}>
      <Shader source={GLASS_SHADER} accessibilityElementsHidden
        class="absolute inset-0" style={{ pointerEvents: "none", backgroundColor: base(), borderRadius: radius() }}
        uniforms={{ radius: radius(), dark: Number(dark()), clear: Number(props.glassVariant === "clear"),
          pressed: Number(!!state.pressed && !reduceMotion()) }}
        onError={() => failed.set(true)} />
    </If>;
  }
  return { style, Fill };
}

/** One material, with the original children mounted across mode changes. */
export function GlassSurface(props: SurfaceProps): JSX.Element {
  const [own, rest] = split(props, fields);
  const { style, Fill } = material(own);
  return <View {...rest} style={[style(false), own.style]}><Fill />{own.children}</View>;
}

export function GlassGroup(props: SurfaceProps): JSX.Element {
  return <GlassSurface {...props} style={[{ flexDirection: "row", alignItems: "center" }, props.style]} />;
}

export function GlassButton(props: GlassButtonProps): JSX.Element {
  const [own, rest] = split(props, [...fields, "disabledStyle", "onPressDown", "onPressUp"] as const);
  const { style, Fill } = material(own);
  const pressed = signal(false);
  // Button suppresses press events and applies disabledStyle for disabled ancestors too.
  return <Button {...rest} style={[style(true), own.style]} disabledStyle={[own.disabledStyle, style(false)]}
    onPressDown={() => { pressed.set(true); own.onPressDown?.(); }}
    onPressUp={() => { pressed.set(false); own.onPressUp?.(); }}>
    <Fill pressed={pressed()} />{own.children}
  </Button>;
}
