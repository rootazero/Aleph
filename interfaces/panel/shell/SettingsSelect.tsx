import { Text, View } from "nsh";
import { Select } from "nsh/base";
import { PANEL_FIELD, PANEL_POPOVER } from "./panelLook";

export function SettingsSelect(props: {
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
    trigger={<View class={`min-h-8 flex-row items-center justify-between gap-3 hover:bg-accent disabled:opacity-40 ${PANEL_FIELD}`}>
      <Text class="text-foreground">{selectedTitle() ?? props.placeholder ?? props.label}</Text>
      <View accessibilityElementsHidden={true}><Text class="text-muted-foreground">▾</Text></View>
    </View>}
    popupClass={`p-1 ${PANEL_POPOVER}`}
    itemClass="min-h-8 rounded-(--radius) px-2 py-1.5 text-popover-foreground focus:bg-muted selected:bg-muted" />;
}
