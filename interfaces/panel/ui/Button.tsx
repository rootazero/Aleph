import { Text } from "nsh";
import { Button, type ButtonProps } from "nsh/base";
import { GlassButton, glassOptions } from "./Glass";
import { springTransition } from "./motion";
import { touchLayout } from "./Surface";

// One button for the whole Panel. Tones, not colours, are the vocabulary:
//   primary — the one action the surface exists for (Save, Send, Confirm)
//   neutral — a secondary action beside it (Cancel in a form, Refresh)
//   quiet   — low-weight actions in toolbars and rows; no border at rest
//   danger  — irreversible actions; red text, never a red fill
// Desktop targets are 28 px (pointer), touch targets 44 px (finger).

/** The control height: 28 px for a pointer, 44 px for a finger. */
export const controlSize = () => touchLayout() ? "min-h-11" : "min-h-7";

const FOCUS = "focus-visible:border-ring";
const PRESS = `transition ${springTransition("snap")} motion-safe:active:scale-[0.99] disabled:opacity-40`;
const SHAPE = `rounded-(--radius) border ${FOCUS} ${PRESS}`;

const TONE_CLASSES = {
  primary: `${SHAPE} border-primary bg-primary hover:opacity-90`,
  neutral: `${SHAPE} border-border hover:bg-muted active:bg-accent`,
  quiet: `${SHAPE} border-transparent hover:bg-muted active:bg-accent`,
  danger: `${SHAPE} border-border hover:bg-destructive/10 active:bg-destructive/15`,
};

const TONE_TEXT = {
  primary: "text-primary-foreground",
  neutral: "text-foreground",
  quiet: "text-foreground",
  danger: "text-destructive",
};

export type PanelActionTone = keyof typeof TONE_CLASSES;

export type ActionProps = Pick<ButtonProps, "accessibilityDescription" | "accessibilityHint" | "accessibilityLabel" | "accessibilityLiveRegion" |
  "accessibilityState" | "busy" | "children" | "class" | "disabled" | "expanded" | "onPress" | "ref" |
  "selected" | "testID" | "tooltip"> & {
  tone?: PanelActionTone;
  glass?: () => boolean;
  /** The button's text, drawn in its tone's colour; or pass children. */
  label?: string;
  /** A square button holding one glyph (pass it as children, and a label). */
  icon?: boolean;
};

/** Square for a glyph, padded for text; the square keeps the control height. */
const padding = (icon: boolean | undefined) => icon ? (touchLayout() ? "size-11" : "size-7") : "px-2.5 py-1";

export function rowActionClass(target: "row" | "icon") {
  const geometry = target === "row" ? "flex-1 min-w-0 flex-row items-center gap-1 self-stretch px-2"
    : `${padding(true)} items-center justify-center hover:bg-muted`;
  return `${geometry} rounded-(--radius) border border-transparent ${FOCUS}`;
}

export function floatingToolClass(display: "attachment" | "icon" | "label" | "composer", glass = false) {
  if (display === "composer") return "size-9 shrink-0 items-center justify-center rounded-full border border-(--edge) focus-visible:border-ring";
  const geometry = display === "attachment" ? "size-8" : display === "icon" ? "size-8" : "min-h-8 max-w-48 flex-row gap-1 px-2";
  return `self-center shrink-0 rounded-(--radius) ${glass ? "" : "border-border bg-(--float)"} ${geometry}`;
}

export function PanelAction(props: ActionProps) {
  const tone = () => props.tone ?? "neutral";
  const Action = props.glass === undefined ? Button : (button: ButtonProps) =>
    <GlassButton {...button} {...glassOptions} enabled={props.glass?.()} fallbackColor={null} />;
  return <Action class={`${controlSize()} ${padding(props.icon)} items-center justify-center ${TONE_CLASSES[tone()]} ${props.class ?? ""}`}
    accessibilityDescription={props.accessibilityDescription} accessibilityHint={props.accessibilityHint}
    accessibilityLiveRegion={props.accessibilityLiveRegion}
    accessibilityLabel={props.accessibilityLabel ?? props.label} accessibilityState={props.accessibilityState}
    busy={props.busy} disabled={props.disabled} expanded={props.expanded} onPress={props.onPress}
    ref={props.ref} selected={props.selected} testID={props.testID} tooltip={props.tooltip}>
    {props.label === undefined ? props.children : <Text class={`text-sm ${TONE_TEXT[tone()]}`}>{props.label}</Text>}
  </Action>;
}
