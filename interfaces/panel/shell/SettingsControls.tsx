import { Text, View, type JSX } from "nsh";
import { Button, Input, type InputProps } from "nsh/base";
import { PANEL_CARD, PANEL_CONTROL, PANEL_FIELD } from "./panelLook";

export type SettingChoice = {
  value: string;
  label: string;
  chinese: string;
};

export function SettingsGroup(props: { children: JSX.Element; title?: string; gap?: string }) {
  return (
    <View class={`${PANEL_CARD} p-3 ${props.gap ?? "gap-2"}`}>
      <If when={props.title}>
        <Text class="font-medium text-card-foreground">{props.title}</Text>
      </If>
      {props.children}
    </View>
  );
}

export function SettingsRow(props: { children: JSX.Element; gap?: string }) {
  return <View class={`flex-row flex-wrap items-center ${props.gap ?? "gap-2"}`}>{props.children}</View>;
}

export function SettingsChoices(props: {
  choices: readonly SettingChoice[];
  title: string;
  chineseTitle: string;
  chinese: () => boolean;
  selected: () => string;
  change: (value: string) => void;
  gap: () => string;
  swatch?: (value: string) => readonly string[];
}) {
  return (
    <SettingsRow gap={props.gap()}>
      <Each of={props.choices} key={(choice) => choice.value}>
        {(choice) => {
          const chosen = () => props.selected() === choice().value;
          const label = () => props.chinese() ? choice().chinese : choice().label;
          const colors = () => props.swatch?.(choice().value) ?? [];
          return (
            <Button accessibilityLabel={props.chinese() ? `${props.chineseTitle} ${label()}` : `${props.title} ${choice().value}`}
              accessibilityState={{ selected: chosen() }}
              onPress={() => props.change(choice().value)}
              class={`flex-row items-center gap-2 ${PANEL_CONTROL} px-3 ${chosen() ? "border-primary" : ""}`}>
              <If when={colors().length > 0}>
                <View testID={`swatch-${choice().value}`} class="h-4 w-5 flex-row overflow-hidden rounded-sm border border-border" accessibilityElementsHidden>
                  <Each of={colors()} key={(color) => color}>
                    {(color) => <View class="flex-1" style={{ backgroundColor: color() }} />}
                  </Each>
                </View>
              </If>
              <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>
                {chosen() ? `${label()} ✓` : label()}
              </Text>
            </Button>
          );
        }}
      </Each>
    </SettingsRow>
  );
}

type SettingsButtonProps = {
  label: string;
  accessibilityLabel?: string;
  selected?: boolean;
  tone?: "primary" | "danger";
  class?: string;
  disabled?: boolean;
  onPress?: () => void;
};

export function SettingsButton(props: SettingsButtonProps) {
  return <Button accessibilityLabel={props.accessibilityLabel ?? props.label}
    accessibilityState={props.selected === undefined ? undefined : { selected: props.selected }}
    disabled={props.disabled} onPress={props.onPress}
    class={`min-h-8 items-center justify-center ${props.tone === "primary"
      ? "rounded-(--radius) border border-primary bg-primary px-2 py-1 focus-visible:border-ring disabled:opacity-40"
      : PANEL_CONTROL} ${props.class ?? ""}`}>
    <Text class={props.tone === "primary" ? "text-primary-foreground" : props.tone === "danger" ? "text-destructive" : "text-foreground"}>{props.label}</Text>
  </Button>;
}

export function SettingsInput(props: Pick<InputProps,
  "accessibilityLabel" | "placeholder" | "value" | "onChange" | "onSubmit" | "disabled" | "masked" | "autoComplete" | "multiline" | "keyboardType">) {
  return <Input accessibilityLabel={props.accessibilityLabel} placeholder={props.placeholder} value={props.value}
    onChange={props.onChange} onSubmit={props.onSubmit} disabled={props.disabled} masked={props.masked}
    autoComplete={props.autoComplete} multiline={props.multiline} keyboardType={props.keyboardType}
    class={`min-h-8 min-w-0 disabled:opacity-40 ${PANEL_FIELD}`} />;
}
