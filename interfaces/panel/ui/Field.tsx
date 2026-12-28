import { platform, split, Text, View, type JSX, type ViewRef } from "nsh";
import { DatePicker, Input, Select, type DatePickerProps, type InputProps, type OpenChangeReason } from "nsh/base";
import { controlSize } from "./Button";
import { springTransition } from "./motion";
import { popupSurface, touchLayout } from "./Surface";

// Text entry and picking from a list. A field is a label, the control, and
// optionally one line of help or one line of error under it.

export const PANEL_FIELD = `rounded-(--radius) border border-input bg-background px-2 py-1 text-sm text-foreground transition ${springTransition("snap")} focus-visible:border-ring`;

export const panelInputClass = () => `${PANEL_FIELD} ${controlSize()} min-w-0 disabled:opacity-40`;

/**
 * A text field in the kit's look. Every `Input` prop passes through (refs,
 * focus, key and composition events, layout), so no page needs a raw
 * `Input` for behaviour; only the look is fixed, `class` adds to it.
 */
export function PanelInput(props: InputProps & { appearance?: "plain" }) {
  const [look, input] = split(props, ["appearance", "class"]);
  const skin = () => look.appearance === "plain" ? "text-sm text-foreground disabled:opacity-40" : panelInputClass();
  return <Input {...input} class={`${skin()} ${look.class ?? ""}`} />;
}

// NSH restores the previous keyboard stop. A pointer-opened list may
// have no previous stop, so give Escape a destination after dismissal.
function pickerFocus(disabled: () => boolean | undefined) {
  let trigger: ViewRef | undefined;
  let cancelled = false;
  return {
    ref: (node: ViewRef) => { trigger = node; },
    change: ({ open, reason }: { open: boolean; reason: OpenChangeReason }) => {
      cancelled = !open && reason === "cancel";
    },
    close: () => {
      if (cancelled && platform.os === "macos" && !disabled()) trigger?.focus();
      cancelled = false;
    },
  };
}

export function PanelSelect(props: {
  label: string;
  placeholder?: string;
  value: string | null;
  items: { value: string; title: string }[];
  disabled: boolean;
  onChange: (value: string | null) => void;
}) {
  const focus = pickerFocus(() => props.disabled);
  const selectedTitle = () => props.items.find(item => item.value === props.value)?.title;
  return <Select accessibilityLabel={props.label} value={props.value} items={props.items} disabled={props.disabled}
    placeholder={props.placeholder} onChange={({ value }) => props.onChange(value)}
    onOpenChange={focus.change} onClose={focus.close}
    trigger={<View ref={focus.ref} class={`flex-row items-center justify-between gap-3 hover:bg-muted ${panelInputClass()}`}>
      <Text class={selectedTitle() ? "text-foreground" : "text-muted-foreground"}>{selectedTitle() ?? props.placeholder ?? props.label}</Text>
      <View accessibilityElementsHidden={true}><Text class="text-xs text-muted-foreground">▾</Text></View>
    </View>}
    popupStyle={popupSurface().style} popupClass={`p-1 ${popupSurface().class}`}
    itemClass={`${controlSize()} rounded-(--radius) px-2 py-1 text-sm text-popover-foreground hover:bg-muted focus:bg-accent selected:font-semibold selected:bg-muted disabled:opacity-40`} />;
}

type DatePickerBehaviour = Pick<DatePickerProps, "accessibilityLabel" | "disabled" | "value" | "onChange" |
  "timePrecision" | "hourCycle" | "timeAccessibilityLabel" | "timeLabel" | "disabledMatcher" | "yearRange">;

/**
 * A date (and optional time) picked from a calendar on the floating surface.
 * The trigger is a field-shaped button showing `caption` (the chosen value,
 * or what to pick) in tabular figures; the calendar grows out of it.
 * Behaviour props pass through; the look is the kit's.
 */
export function PanelDatePicker(props: DatePickerBehaviour & { caption: string; class?: string }) {
  const focus = pickerFocus(() => props.disabled);
  return <DatePicker accessibilityLabel={props.accessibilityLabel} disabled={props.disabled} value={props.value}
    onChange={props.onChange} timePrecision={props.timePrecision} hourCycle={props.hourCycle}
    timeAccessibilityLabel={props.timeAccessibilityLabel} timeLabel={props.timeLabel}
    disabledMatcher={props.disabledMatcher} yearRange={props.yearRange}
    placement="bottom" align="start" offset={4} margin={4}
    popupStyle={popupSurface().style} popupClass={`${popupSurface().class} origin-top-left p-3 transition ${springTransition("glide")}`}
    popupStartingClass="opacity-0 scale-95"
    headerClass="mb-1 flex-row items-center justify-between" rowClass="flex-row justify-between"
    itemClass={`${touchLayout() ? "size-10" : "size-7"} items-center justify-center rounded-(--radius) text-xs tabular-nums text-foreground hover:bg-muted focus:bg-accent selected:bg-primary selected:text-primary-foreground disabled:opacity-40`}
    timeClass="mt-2 flex-row items-center gap-2"
    timeFieldClass={`flex-row items-center ${panelInputClass()}`} segmentClass="rounded-sm text-sm tabular-nums focus:bg-accent"
    onOpenChange={focus.change} onClose={focus.close}
    trigger={<View ref={focus.ref} class={`flex-row items-center justify-between gap-2 hover:bg-muted ${panelInputClass()} ${props.class ?? ""}`}>
      <Text class="text-sm tabular-nums text-foreground">{props.caption}</Text>
      <View accessibilityElementsHidden={true}><Text class="text-xs text-muted-foreground">▾</Text></View>
    </View>} />;
}

/**
 * A labelled control: the label and the control side by side on the
 * desktop (label column, baseline-aligned), stacked under touch layout.
 * `help` explains; `error` replaces it while the value is refused.
 */
export function PanelField(props: { label: string; help?: string; error?: string | null; children: JSX.Element }) {
  return <View class={touchLayout() ? "gap-1" : "flex-row items-baseline gap-3"}>
    <Text class={`text-sm font-medium text-foreground ${touchLayout() ? "" : "w-40 shrink-0"}`}>{props.label}</Text>
    <View class="min-w-0 flex-1 gap-1">
      {props.children}
      <If when={props.error} else={<If when={props.help}><Text class="text-xs text-muted-foreground">{props.help}</Text></If>}>
        <Text accessibilityLiveRegion="polite" class="text-xs text-destructive">{props.error}</Text>
      </If>
    </View>
  </View>;
}
