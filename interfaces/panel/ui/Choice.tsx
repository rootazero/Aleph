import { Text, View } from "nsh";
import { Checkbox, Slider, Switch } from "nsh/base";
import { controlSize, PanelAction } from "./Button";
import { springTransition } from "./motion";

// Picking a value: a box to tick, a switch that acts at once, one of a few
// named choices, a number on a range. The label is part of every control,
// so the whole row is the press target (Fitts) and screen readers read it.

type BooleanControl = {
  label: string;
  checked: boolean;
  disabled?: boolean;
  class?: string;
  change(next: boolean): void;
};

const row = () => `${controlSize()} flex-row items-center gap-2 disabled:opacity-40`;

/** A box to tick: a choice that takes effect when the form is saved. */
export function PanelCheck(props: BooleanControl) {
  return <Checkbox accessibilityLabel={props.label} checked={props.checked} disabled={props.disabled}
    onChange={({ checked }) => props.change(checked === true)} class={`${row()} ${props.class ?? ""}`}
    indicatorClass={`size-3.5 shrink-0 rounded-[3px] border border-input bg-background transition ${springTransition("snap")} checked:border-primary checked:bg-primary`}>
    <Text class="text-sm text-foreground">{props.label}</Text>
  </Checkbox>;
}

/** A switch: on or off, taking effect at once (no Save). */
export function PanelSwitch(props: BooleanControl) {
  return <Switch accessibilityLabel={props.label} checked={props.checked} disabled={props.disabled}
    onChange={({ checked }) => props.change(checked)} class={`${row()} ${props.class ?? ""}`}
    trackClass={`h-4 w-7 justify-center rounded-full bg-muted transition ${springTransition("snap")} checked:bg-primary`}
    thumbClass={`size-3 translate-x-0.5 rounded-full bg-background shadow-sm transition ${springTransition("snap")} checked:translate-x-3.5`}>
    <Text class="text-sm text-foreground">{props.label}</Text>
  </Switch>;
}

export type SegmentChoice<V extends string = string> = {
  value: V;
  label: string;
  chinese: string;
  /** Colour stops shown before the label (a theme's gradient). */
  swatch?: readonly string[];
};

/**
 * One of a few named choices, all visible (no menu to open). The chosen one
 * is raised and ticked, so the choice never rests on colour alone.
 */
export function PanelSegmented<V extends string>(props: {
  label: string;
  chineseLabel: string;
  choices: readonly SegmentChoice<V>[];
  selected: V;
  chinese: boolean;
  change(value: V): void;
  gap?: string;
}) {
  return (
    <View role="radiogroup" accessibilityLabel={props.chinese ? props.chineseLabel : props.label}
      class={`flex-row flex-wrap items-center ${props.gap ?? "gap-1.5"}`}>
      <Each of={props.choices} key={(choice) => choice.value}>
        {(choice) => {
          const chosen = () => props.selected === choice().value;
          const text = () => props.chinese ? choice().chinese : choice().label;
          return (
            <PanelAction tone="quiet" selected={chosen()} accessibilityState={{ selected: chosen() }}
              accessibilityLabel={props.chinese ? `${props.chineseLabel} ${text()}` : `${props.label} ${choice().value}`}
              onPress={() => props.change(choice().value)}
              class="flex-row gap-1.5 border-border selected:border-primary selected:bg-(--pane-raised)">
              <If when={(choice().swatch?.length ?? 0) > 0}>
                <View testID={`swatch-${choice().value}`} accessibilityElementsHidden
                  class="h-3 w-4 overflow-hidden rounded-[3px]"
                  style={{ backgroundImage: `linear-gradient(90deg, ${(choice().swatch ?? []).join(", ")})` }} />
              </If>
              <Text class={chosen() ? "text-sm font-medium text-foreground" : "text-sm text-muted-foreground"}>
                {chosen() ? `${text()} ✓` : text()}
              </Text>
            </PanelAction>
          );
        }}
      </Each>
    </View>
  );
}

/** A number on a range, its value shown beside it in tabular figures. */
export function PanelSlider(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  disabled?: boolean;
  /** The value as shown (units, rounding); the number itself by default. */
  format?: (value: number) => string;
  change(value: number): void;
}) {
  const clamped = () => Math.min(props.max, Math.max(props.min, props.value));
  return <View class="flex-row items-center gap-3">
    <Slider accessibilityLabel={props.label} disabled={props.disabled} value={clamped()}
      min={props.min} max={props.max} step={props.step} class="min-w-0 flex-1"
      trackClass="h-5 justify-center" indicatorClass="h-1 rounded-full bg-muted" rangeClass="rounded-full bg-primary"
      thumbClass={`size-3.5 rounded-full border border-border bg-background shadow-sm transition ${springTransition("snap")} motion-safe:active:scale-110`}
      onChange={({ value }) => { if (typeof value === "number") props.change(value); }} />
    <Text class="w-10 text-right text-xs tabular-nums text-muted-foreground">
      {props.format ? props.format(clamped()) : String(clamped())}
    </Text>
  </View>;
}
