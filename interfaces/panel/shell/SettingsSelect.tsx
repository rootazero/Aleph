import { Text, View } from "nsh";
import { Select } from "nsh/base";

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
    trigger={<View class="min-h-8 flex-row items-center justify-between gap-3 rounded-md border border-border bg-background px-3 py-1.5 hover:bg-muted focus-visible:border-ring disabled:opacity-50">
      <Text class="text-foreground">{selectedTitle() ?? props.placeholder ?? props.label}</Text>
      <View accessibilityElementsHidden={true}><Text class="text-muted-foreground">▾</Text></View>
    </View>}
    popupClass="rounded-md border border-border bg-popover p-1 shadow-md"
    itemClass="min-h-8 rounded-sm px-2 py-1.5 text-popover-foreground focus:bg-muted selected:bg-muted" />;
}
