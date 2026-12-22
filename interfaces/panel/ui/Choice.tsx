import { signal, Text, View, type JSX } from "nsh";
import { Checkbox, Radio, RadioGroup, Slider, Switch, type Axis } from "nsh/base";
import { controlSize } from "./Button";
import { springTransition } from "./motion";

// Picking a value: a box to tick, a switch that acts at once, one of a few
// named choices, a number on a range. The label is part of every control,
// so the whole row is the press target (Fitts) and screen readers read it.

type BooleanControl = {
  label: string;
  checked: boolean;
  disabled?: boolean;
  class?: string;
  /** Why the control is locked or what it does, read by screen readers. */
  hint?: string;
  /** One line under the label that explains the choice (shown, and read after it). */
  description?: string;
  /**
   * Applies the new value. A returned promise is a write in flight: the
   * control shows the new value at once (optimistic update) and, when the
   * promise settles, returns to `checked`, so a refused write rolls back to
   * whatever the owner still holds and a confirmed one stays.
   */
  change(next: boolean): void | Promise<unknown>;
};

/**
 * The value a boolean control shows: the one pressed while its write is in
 * flight, otherwise `checked`. Only the latest press may clear it, so an
 * earlier write that answers late cannot undo a later choice.
 */
function optimistic(props: BooleanControl) {
  const pending = signal<boolean | null>(null);
  let press = 0;
  const shown = () => pending() ?? props.checked;
  const change = (next: boolean) => {
    const result = props.change(next);
    const mine = ++press;
    // A synchronous change has already landed in `checked`: an earlier
    // write still in flight must not keep showing its value over it.
    if (!(result instanceof Promise)) {
      pending.set(null);
      return;
    }
    pending.set(next);
    const settle = () => { if (mine === press) pending.set(null); };
    result.then(settle, settle);
  };
  return { shown, change };
}

const row = () => `${controlSize()} flex-row items-center gap-2 disabled:opacity-40`;
/** With a description the indicator sits on the label's first line, not the middle of two. */
const rowWithDescription = () => `${controlSize()} flex-row items-start gap-2 py-1 disabled:opacity-40`;

/** The label, and the description under it when there is one. */
function ChoiceLabel(props: { label: string; description?: string }) {
  return <View class="min-w-0 flex-1 gap-0.5">
    <Text class="text-sm text-foreground">{props.label}</Text>
    <If when={props.description}><Text class="text-xs text-muted-foreground">{props.description}</Text></If>
  </View>;
}

/** A box to tick: a choice that takes effect when the form is saved. */
export function PanelCheck(props: BooleanControl & { accessibilityLabel?: string; trailing?: JSX.Element }) {
  const value = optimistic(props);
  return <Checkbox accessibilityLabel={props.accessibilityLabel ?? props.label} accessibilityHint={props.hint} checked={value.shown()} disabled={props.disabled}
    onChange={({ checked }) => value.change(checked === true)}
    class={`${props.description ? rowWithDescription() : row()} ${props.class ?? ""}`}
    indicatorClass={`size-3.5 shrink-0 rounded-[3px] border border-input bg-background transition ${springTransition("snap")} checked:border-primary checked:bg-primary ${props.description ? "mt-0.5" : ""}`}>
    <ChoiceLabel label={props.label} description={props.description} />
    {props.trailing}
  </Checkbox>;
}

/**
 * A set the user picks exactly one of, where each option needs its own line
 * (a description, a per-option lock). Arrow keys move along `axis`, or in
 * both directions when `axis` is null. Tab enters at the checked option.
 * For a few short names use `PanelSegmented`.
 */
export function PanelRadioGroup(props: { label: string; axis?: Axis | null; class?: string; children: JSX.Element }) {
  const axis = () => props.axis === undefined ? "vertical" : props.axis;
  return <RadioGroup accessibilityLabel={props.label} axis={axis()}
    class={`${axis() === "horizontal" ? "flex-row flex-wrap gap-1.5" : "gap-0.5"} ${props.class ?? ""}`}>
    {props.children}
  </RadioGroup>;
}

/** One option of a `PanelRadioGroup`: a dot that springs in, the label, an optional description. */
export function PanelRadio(props: {
  label: string;
  /** What screen readers say when the visible label is not enough (`Alert via Webhook`). */
  accessibilityLabel?: string;
  description?: string;
  checked: boolean;
  disabled?: boolean;
  class?: string;
  choose(): void;
}) {
  return <Radio accessibilityLabel={props.accessibilityLabel ?? props.label} checked={props.checked} disabled={props.disabled}
    hitSlop={4} onChange={({ checked }) => { if (checked) props.choose(); }}
    class={`group ${props.description ? rowWithDescription() : row()} rounded-(--radius) px-1.5 hover:bg-muted focus-visible:bg-muted ${props.class ?? ""}`}>
    <View accessibilityElementsHidden
      class={`size-3.5 shrink-0 items-center justify-center rounded-full border border-input bg-background transition ${springTransition("snap")} group-checked:border-primary ${props.description ? "mt-0.5" : ""}`}>
      <View class={`size-1.5 scale-0 rounded-full bg-primary transition ${springTransition("snap")} group-checked:scale-100`} />
    </View>
    <ChoiceLabel label={props.label} description={props.description} />
  </Radio>;
}

/** A switch: on or off, taking effect at once (no Save). */
export function PanelSwitch(props: BooleanControl & {
  /** The row shows the title itself; the switch keeps it only as its label. */
  bare?: boolean;
  /** Visible text when it differs from the accessible label (`Enabled` beside a named item). */
  caption?: string;
}) {
  const value = optimistic(props);
  return <Switch accessibilityLabel={props.label} accessibilityHint={props.hint} checked={value.shown()} disabled={props.disabled}
    hitSlop={6} onChange={({ checked }) => value.change(checked)} class={`${row()} ${props.class ?? ""}`}
    trackClass={`h-4 w-7 justify-center rounded-full bg-muted transition ${springTransition("snap")} checked:bg-primary`}
    thumbClass={`size-3 translate-x-0.5 rounded-full bg-background shadow-sm transition ${springTransition("snap")} checked:translate-x-3.5`}>
    <If when={!props.bare}><Text class="text-sm text-foreground">{props.caption ?? props.label}</Text></If>
  </Switch>;
}

export type SegmentChoice<V extends string = string> = {
  value: V;
  label: string;
  chinese?: string;
  /** Colour stops shown before the label (a theme's gradient). */
  swatch?: readonly string[];
};

/**
 * The look of one option in `PanelSegmented` and `PanelCardChoice`: a quiet
 * button that is raised and ringed once checked.
 */
const option = () => `${controlSize()} rounded-(--radius) border border-border transition ${springTransition("snap")} ` +
  "hover:bg-muted focus-visible:border-ring motion-safe:active:scale-[0.97] disabled:opacity-40 " +
  "checked:border-primary checked:bg-(--pane-raised)";

type ChoiceGroupProps<V extends string, C extends SegmentChoice<V>> = {
  label: string;
  testIDPrefix?: string;
  chineseLabel?: string;
  choices: readonly C[];
  selected: V;
  chinese?: boolean;
  disabled?: boolean;
  change(value: V): void;
};

/**
 * One option of a choice group. It is a radio: screen readers say its
 * visible name and checked state, and arrow keys move between options. Tests
 * find it by `testID` (`Scheme light`), which stays the same in both languages.
 */
function ChoiceOption<V extends string, C extends SegmentChoice<V>>(props: {
  group: ChoiceGroupProps<V, C>;
  choice: C;
  class: string;
  children: (chosen: () => boolean, text: () => string) => JSX.Element;
}) {
  const chosen = () => props.group.selected === props.choice.value;
  const text = () => props.group.chinese && props.choice.chinese ? props.choice.chinese : props.choice.label;
  return <Radio checked={chosen()} disabled={props.group.disabled} accessibilityLabel={text()}
    testID={`${props.group.testIDPrefix ?? props.group.label} ${props.choice.value}`}
    onChange={({ checked }) => { if (checked) props.group.change(props.choice.value); }}
    class={`${option()} ${props.class}`}>
    {props.children(chosen, text)}
  </Radio>;
}

/**
 * One of a few named choices, all visible (no menu to open). The chosen one
 * is raised and ticked, so the choice never rests on colour alone.
 */
export function PanelSegmented<V extends string>(props: ChoiceGroupProps<V, SegmentChoice<V>> & { gap?: string }) {
  return (
    <RadioGroup accessibilityLabel={props.chinese && props.chineseLabel ? props.chineseLabel : props.label} axis="horizontal"
      class={`flex-row flex-wrap items-center ${props.gap ?? "gap-1.5"}`}>
      <Each of={props.choices} key={(choice) => choice.value}>
        {(choice) => <ChoiceOption group={props} choice={choice()} class="flex-row items-center justify-center gap-1.5 px-2.5 py-1">
          {(chosen, text) => <>
            <If when={(choice().swatch?.length ?? 0) > 0}>
              <View testID={`swatch-${choice().value}`} accessibilityElementsHidden
                class="h-3 w-4 overflow-hidden rounded-[3px]"
                style={{ backgroundImage: `linear-gradient(90deg, ${(choice().swatch ?? []).join(", ")})` }} />
            </If>
            <Text class={chosen() ? "text-sm font-medium text-foreground" : "text-sm text-muted-foreground"}>
              {chosen() ? `${text()} ✓` : text()}
            </Text>
          </>}
        </ChoiceOption>}
      </Each>
    </RadioGroup>
  );
}

export type CardChoice<V extends string = string> = SegmentChoice<V> & {
  /** A short fact under the name, in tabular figures (an altitude's height). */
  meta?: string;
};

/**
 * One of several visual choices, each a card: its swatch large enough to
 * judge, the name, an optional fact. The chosen card is ringed and ticked.
 */
export function PanelCardChoice<V extends string>(props: ChoiceGroupProps<V, CardChoice<V>>) {
  return (
    <RadioGroup accessibilityLabel={props.chinese && props.chineseLabel ? props.chineseLabel : props.label} axis="horizontal"
      class="flex-row flex-wrap gap-2">
      <Each of={props.choices} key={(choice) => choice.value}>
        {(choice) => <ChoiceOption group={props} choice={choice()} class="w-24 flex-col items-stretch justify-start gap-1.5 p-1.5">
          {(chosen, text) => <>
            <View testID={`swatch-${choice().value}`} accessibilityElementsHidden
              class="h-10 overflow-hidden rounded-sm border border-(--edge)"
              style={{ backgroundImage: `linear-gradient(180deg, ${(choice().swatch ?? []).join(", ")})` }} />
            <View class="gap-0.5 px-0.5">
              <Text class={`truncate text-xs ${chosen() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
                {chosen() ? `${text()} ✓` : text()}
              </Text>
              <If when={choice().meta}>
                <Text class="text-2xs tabular-nums text-muted-foreground">{choice().meta}</Text>
              </If>
            </View>
          </>}
        </ChoiceOption>}
      </Each>
    </RadioGroup>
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
  /** Every step while dragging: a live preview. */
  change(value: number): void;
  /** The value where the drag ended: the one to store. */
  commit?(value: number): void;
}) {
  const clamped = () => Math.min(props.max, Math.max(props.min, props.value));
  return <View class="flex-row items-center gap-3">
    <Slider accessibilityLabel={props.label} disabled={props.disabled} value={clamped()}
      min={props.min} max={props.max} step={props.step} class="min-w-0 flex-1"
      trackClass="h-5 justify-center" indicatorClass="h-1 rounded-full bg-muted" rangeClass="rounded-full bg-primary"
      thumbClass={`size-3.5 rounded-full border border-border bg-background shadow-sm transition ${springTransition("snap")} motion-safe:active:scale-110`}
      onChange={({ value }) => { if (typeof value === "number") props.change(value); }}
      onChangeEnd={({ value }) => { if (typeof value === "number") props.commit?.(value); }} />
    <Text class="min-w-10 shrink-0 text-right text-xs tabular-nums text-muted-foreground">
      {props.format ? props.format(clamped()) : String(clamped())}
    </Text>
  </View>;
}
