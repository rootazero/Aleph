import { Text, View, type JSX } from "nsh";
import { Input, Select, type InputProps } from "nsh/base";
import { controlSize } from "./Button";
import { springTransition } from "./motion";
import { PANEL_POPOVER, touchLayout } from "./Surface";

// Text entry and picking from a list. A field is a label, the control, and
// optionally one line of help or one line of error under it.

export const PANEL_FIELD = `rounded-(--radius) border border-input bg-background px-2 py-1 text-sm text-foreground transition ${springTransition("snap")} focus-visible:border-ring`;

export const panelInputClass = () => `${PANEL_FIELD} ${controlSize()} min-w-0 disabled:opacity-40`;

type FieldProps = Pick<InputProps, "accessibilityLabel" | "autoComplete" | "class" | "disabled" | "keyboardType" | "masked" |
  "multiline" | "onChange" | "onSubmit" | "placeholder" | "readonly" | "value" |
  "selectTextOnFocus" | "submitBehavior" | "autoCorrect" | "autoCapitalize">;

export function PanelInput(props: FieldProps) {
  return <Input class={`${panelInputClass()} ${props.class ?? ""}`} accessibilityLabel={props.accessibilityLabel}
    autoComplete={props.autoComplete} disabled={props.disabled} keyboardType={props.keyboardType}
    masked={props.masked} multiline={props.multiline}
    onChange={props.onChange} onSubmit={props.onSubmit} placeholder={props.placeholder}
    readonly={props.readonly} value={props.value} selectTextOnFocus={props.selectTextOnFocus}
    submitBehavior={props.submitBehavior} autoCorrect={props.autoCorrect} autoCapitalize={props.autoCapitalize} />;
}

export function PanelSelect(props: {
  label: string;
  placeholder?: string;
  value: string | null;
  items: { value: string; title: string }[];
  disabled: boolean;
  onChange: (value: string | null) => void;
}) {
  const selectedTitle = () => props.items.find(item => item.value === props.value)?.title;
  return <Select accessibilityLabel={props.label} value={props.value} items={props.items} disabled={props.disabled}
    placeholder={props.placeholder} onChange={({ value }) => props.onChange(value)}
    trigger={<View class={`flex-row items-center justify-between gap-3 hover:bg-muted ${panelInputClass()}`}>
      <Text class={selectedTitle() ? "text-foreground" : "text-muted-foreground"}>{selectedTitle() ?? props.placeholder ?? props.label}</Text>
      <View accessibilityElementsHidden={true}><Text class="text-xs text-muted-foreground">▾</Text></View>
    </View>}
    popupClass={`p-1 ${PANEL_POPOVER}`}
    itemClass={`${controlSize()} rounded-(--radius) px-2 py-1 text-sm text-popover-foreground focus:bg-muted selected:bg-muted`} />;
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
