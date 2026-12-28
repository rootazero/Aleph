import { colorScheme, platform, reduceMotion, Shader, shadersAvailable, signal, split, View, type JSX, type ViewProps, type ViewStyle } from "nsh";
import { Button, type ButtonProps } from "nsh/base";
import { androidGlassFill, glassBackend, nativeGlassStyle, type GlassVariant } from "./material";
import { GLASS_SHADER } from "./shader";

export { glassBackend, glassStyle, type GlassBackend } from "./material";

interface MaterialProps {
  /** Other hosts opt in after verifying the surface can sample its backdrop. */
  enabled?: boolean;
  /** Pass null for a host-provided background when the effect is off. */
  fallbackColor?: string | null;
  /** Match a custom rounded rectangle. The default is a capsule. */
  glassRadius?: number;
  /** On GTK, pass the offset of a scrolling backdrop to invalidate its capture. */
  backdropVersion?: number;
  /** The app may further reduce, but never override, system motion preferences. */
  reducedMotion?: boolean;
  glassTone?: "light" | "dark";
  glassVariant?: GlassVariant;
}

export type SurfaceProps = ViewProps & MaterialProps;
export type GlassButtonProps = ButtonProps & MaterialProps;

const fields = ["enabled", "fallbackColor", "glassRadius", "backdropVersion", "reducedMotion", "glassTone", "glassVariant", "style", "children"] as const;

// All fills in this app use the same pipeline. Once the device refuses it,
// stop submitting it and let the host explain the fallback in settings.
const shaderFailed = signal(false);
export const glassShadersAvailable = () => shadersAvailable() && !shaderFailed();

function material(props: MaterialProps) {
  const dark = () => (props.glassTone ?? colorScheme()) === "dark";
  const base = () => props.fallbackColor ?? (dark() ? "#202431" : "#ffffff");
  const reduced = () => reduceMotion() || !!props.reducedMotion;
  const requested = () => props.enabled ?? platform.os === "macos";
  const route = () => glassBackend(platform.os, requested(), glassShadersAvailable(), platform.version);
  function style(interactive: boolean): ViewStyle {
    const result = nativeGlassStyle(platform.os, route() === "native", interactive, reduced(), props.glassVariant);
    if (route() === "native" && platform.os === "android") result.backgroundColor = androidGlassFill(dark());
    if (route() === "solid" && (requested() || props.fallbackColor !== null)) result.backgroundColor = base();
    return result;
  }
  // Keep the opaque fallback on the fill itself. An opaque parent would
  // become the backdrop, hiding all motion in the scene below the control.
  const radius = () => Math.max(0, props.glassRadius ?? 9999);
  function Fill(state: { pressed?: boolean }) {
    // GTK may set a fill before its frame clock exists. The first painted
    // frame and subsequent scrolls need a new layer to resample the backdrop.
    const ready = signal(false);
    const version = () => platform.os !== "linux" ? 0 : ready() ? props.backdropVersion ?? 0 : -1;
    return <If when={route() === "shader"}>
      <Shader source={GLASS_SHADER} accessibilityElementsHidden
        class="absolute inset-0" style={{ pointerEvents: "none", backgroundColor: base(), borderRadius: radius() }}
        uniforms={{ version: version(), radius: radius(), dark: Number(dark()), clear: Number(props.glassVariant === "clear"),
          pressed: Number(!!state.pressed && !reduced()) }}
        onReady={() => ready.set(true)} onError={() => shaderFailed.set(true)} />
    </If>;
  }
  return { style, Fill, dark, radius };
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
  const [own, rest] = split(props, [...fields, "class", "disabledStyle", "onPressDown", "onPressUp"] as const);
  const { style, Fill, dark, radius } = material(own);
  const pressed = signal(false);
  const feedback = () => !!own.enabled && (platform.os === "windows" || platform.os === "linux");
  // Group styles see the toolbar's effective disabled state. Mouse events do not.
  return <Button {...rest} class={feedback() ? `group/glass ${own.class ?? ""}` : own.class}
    style={[style(true), own.style]} disabledStyle={[own.disabledStyle, style(false)]}
    onPressDown={() => { pressed.set(true); own.onPressDown?.(); }}
    onPressUp={() => { pressed.set(false); own.onPressUp?.(); }}>
    <Fill pressed={pressed()} />
    <If when={feedback()}>
      <View testID={props.testID ? `${props.testID}-hover` : undefined} accessibilityElementsHidden
        class="absolute inset-0 opacity-0 group-hover/glass:opacity-100 group-disabled/glass:opacity-0"
        style={{ pointerEvents: "none", borderRadius: radius(), backgroundColor: dark() ? "#7dbdff1f" : "#175cc41f" }} />
    </If>
    {own.children}
  </Button>;
}
