import { Text } from "nsh";
import { Button, Input, type InputProps } from "nsh/base";

type SettingsButtonProps = {
  label: string;
  tone?: "primary" | "danger";
  class?: string;
  disabled?: boolean;
  onPress?: () => void;
};

export function SettingsButton(props: SettingsButtonProps) {
  return <Button accessibilityLabel={props.label} disabled={props.disabled} onPress={props.onPress}
    class={`min-h-8 items-center justify-center rounded-md border border-border px-3 py-1.5 focus-visible:outline focus-visible:outline-ring disabled:opacity-50 ${props.tone === "primary" ? "border-primary bg-primary" : "bg-background hover:bg-muted"} ${props.class ?? ""}`}>
    <Text class={props.tone === "primary" ? "text-primary-foreground" : props.tone === "danger" ? "text-destructive" : "text-foreground"}>{props.label}</Text>
  </Button>;
}

export function SettingsInput(props: Pick<InputProps, "accessibilityLabel" | "placeholder" | "value" | "onChange" | "disabled" | "masked" | "autoComplete">) {
  return <Input accessibilityLabel={props.accessibilityLabel} placeholder={props.placeholder} value={props.value}
    onChange={props.onChange} disabled={props.disabled} masked={props.masked} autoComplete={props.autoComplete}
    class="min-h-8 min-w-0 rounded-md border border-input bg-background px-3 py-1.5 text-foreground focus-visible:outline focus-visible:outline-ring" />;
}
