import { Text, View } from "nsh";
import { PanelInput, PanelSlider } from "../ui";

export function GenerationRange(props: {
  label: string;
  sliderLabel: string;
  hint?: string;
  value: string;
  min: number;
  max: number;
  step: number;
  fallback: number;
  disabled: boolean;
  onChange: (value: string) => void;
}) {
  const sliderValue = () => {
    const parsed = props.value.trim() ? Number(props.value) : props.fallback;
    const value = Number.isFinite(parsed) ? parsed : props.fallback;
    return Math.min(props.max, Math.max(props.min, value));
  };
  return <View class="gap-1">
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Text class="text-sm font-medium text-foreground">{props.label}</Text>
      <PanelInput class="w-24" accessibilityLabel={props.label}
        disabled={props.disabled} value={props.value} onChange={({ value }) => props.onChange(value)} />
    </View>
    <PanelSlider label={props.sliderLabel} disabled={props.disabled} value={sliderValue()}
      min={props.min} max={props.max} step={props.step} change={(value) => props.onChange(String(value))} />
    {props.hint && <Text class="text-xs text-muted-foreground">{props.hint}</Text>}
  </View>;
}
