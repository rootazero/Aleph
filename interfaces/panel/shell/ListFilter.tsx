import { cleanup, computed, effect, keymap, platform, signal, type InputRef } from "nsh";
import { Input } from "nsh/base";

export type FilterFocusRegistration = (focus: () => boolean) => () => void;

export function ListFilter(props: {
  label: string;
  value: () => string;
  onChange: (value: string) => void;
  registerFocus?: FilterFocusRegistration;
  inputRef?: (input: InputRef) => void;
  class?: string;
  onFirstRow?: () => void;
  onMove?: (offset: -1 | 1) => void;
  onEscape?: () => void;
  onSubmit?: () => void;
}) {
  const composing = signal(false);
  const focused = signal(false);
  const hasQuery = computed(() => props.value().length > 0);
  let input: InputRef | undefined;
  let laidOut = false;
  let webCompositionValue: string | undefined;
  const change = (value: string) => {
    // Web sends value changes for preedit as well as the final text.
    if (platform.os === "web" && composing()) webCompositionValue = value;
    else props.onChange(value);
  };
  const compositionChanged = (active: boolean) => {
    composing.set(active);
    if (active || webCompositionValue === undefined) return;
    const value = webCompositionValue;
    webCompositionValue = undefined;
    props.onChange(value);
  };
  const unregister = props.registerFocus?.(() => {
    if (!input || !laidOut) return false;
    // The active filter already owns focus while the input method composes.
    if (composing()) return true;
    input.reveal({ vertical: "nearest", animated: false });
    input.focus();
    return true;
  });
  if (unregister) cleanup(unregister);

  effect(() => {
    if (!focused() || composing() || (!props.onEscape && !hasQuery())) return;
    return keymap.bind("escape", () => {
      if (!focused() || composing()) return;
      if (props.onEscape) props.onEscape();
      else props.onChange("");
    }, { when: "always" });
  });
  const keys = () => platform.os !== "web" || composing() ? []
    : props.onMove ? ["arrowdown", "arrowup"] : props.onFirstRow ? ["arrowdown"] : [];
  const navigate = (key: string) => {
    if (composing()) return;
    switch (key.toLowerCase()) {
      case "arrowup": props.onMove?.(-1); break;
      case "arrowdown":
        if (props.onMove) props.onMove(1);
        else props.onFirstRow?.();
        break;
    }
  };
  return <Input
    ref={(node) => { input = node; props.inputRef?.(node); }}
    onLayout={({ bounds }) => { laidOut = bounds.size.width > 0 && bounds.size.height > 0; }}
    class={props.class ?? "rounded-(--radius) border border-sidebar-border bg-background px-2 py-1.5 text-sm text-foreground"}
    accessibilityLabel={props.label} placeholder={props.label}
    value={props.value()} onChange={({ value }) => change(value)}
    onFocus={() => focused.set(true)}
    onBlur={() => {
      focused.set(false);
      if (platform.os !== "web") composing.set(false);
    }}
    onCompositionChange={({ composing: active }) => compositionChanged(active)}
    captureKeys={keys()} submitBehavior="submit"
    onKeyDown={({ key }) => { if (platform.os === "web") navigate(key); }}
    onKeyPress={({ key }) => { if (platform.os !== "web") navigate(key); }}
    onSubmit={() => { if (!composing()) props.onSubmit?.(); }} />;
}
