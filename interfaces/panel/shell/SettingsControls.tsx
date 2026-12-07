import { Text, View, type JSX } from "nsh";
import { PANEL_CARD, PANEL_CHOICE, PanelAction, PanelInput, type PanelActionTone } from "./panelLook";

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
            <PanelAction accessibilityLabel={props.chinese() ? `${props.chineseTitle} ${label()}` : `${props.title} ${choice().value}`}
              selected={chosen()} accessibilityState={{ selected: chosen() }}
              onPress={() => props.change(choice().value)}
              class={`flex-row gap-2 px-3 ${PANEL_CHOICE}`}>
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
            </PanelAction>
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
  tone?: PanelActionTone;
  class?: string;
  disabled?: boolean;
  onPress?: () => void;
};

export function SettingsButton(props: SettingsButtonProps) {
  return <PanelAction accessibilityLabel={props.accessibilityLabel ?? props.label}
    selected={props.selected} accessibilityState={props.selected === undefined ? undefined : { selected: props.selected }}
    disabled={props.disabled} onPress={props.onPress} tone={props.tone} class={props.class}>
    <Text class={props.tone === "primary" ? "text-primary-foreground" : props.tone === "danger" ? "text-destructive" : "text-foreground"}>{props.label}</Text>
  </PanelAction>;
}

export const SettingsInput = PanelInput;
