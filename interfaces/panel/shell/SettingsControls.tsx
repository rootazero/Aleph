import { Text } from "nsh";
import { Button, Input, type InputProps } from "nsh/base";
import { PANEL_CONTROL, PANEL_FIELD } from "./panelLook";

type SettingsButtonProps = {
  label: string;
  tone?: "primary" | "danger";
  class?: string;
  disabled?: boolean;
  onPress?: () => void;
};

export function SettingsButton(props: SettingsButtonProps) {
  return <Button accessibilityLabel={props.label} disabled={props.disabled} onPress={props.onPress}
    class={`min-h-8 items-center justify-center ${props.tone === "primary"
      ? "rounded-(--radius) border border-primary bg-primary px-2 py-1 focus-visible:border-ring disabled:opacity-40"
      : PANEL_CONTROL} ${props.class ?? ""}`}>
    <Text class={props.tone === "primary" ? "text-primary-foreground" : props.tone === "danger" ? "text-destructive" : "text-foreground"}>{props.label}</Text>
  </Button>;
}

export function SettingsInput(props: Pick<InputProps, "accessibilityLabel" | "placeholder" | "value" | "onChange" | "disabled" | "masked" | "autoComplete">) {
  return <Input accessibilityLabel={props.accessibilityLabel} placeholder={props.placeholder} value={props.value}
    onChange={props.onChange} disabled={props.disabled} masked={props.masked} autoComplete={props.autoComplete}
    class={`min-h-8 min-w-0 disabled:opacity-40 ${PANEL_FIELD}`} />;
}
