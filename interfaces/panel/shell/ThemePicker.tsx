import { signal, Text, View } from "nsh";
import { Button, Popover } from "nsh/base";
import { PANEL_POPOVER } from "./panelLook";
import { glassChrome, THEME_MODES, type Appearance, type ThemeMode } from "./prefs";

export type ThemePickerProps = {
  mode: () => ThemeMode;
  material: () => Appearance["material"];
  chinese: () => boolean;
  select: (mode: ThemeMode) => void;
};

export function ThemePicker(props: ThemePickerProps & { placement?: "top" | "bottom" }) {
  const open = signal(false);
  const title = () => props.chinese() ? "Panel 主题" : "Panel theme";
  return <Popover open={open()} onOpenChange={({ open: next }) => open.set(next)}
    placement={props.placement ?? "bottom"} align="start" offset={4}
    popupClass={`${PANEL_POPOVER} w-40 p-1`}
    popupStyle={glassChrome(props.mode(), props.material())}
    trigger={<Button accessibilityLabel={title()} class="rounded-md p-1 hover:bg-muted focus-visible:bg-muted">
      <Text class="text-base text-sidebar-foreground" accessibilityElementsHidden>◐</Text>
    </Button>}>
    <View class="gap-0.5">
      <Each of={THEME_MODES} key={(option) => option.value}>
        {(option) => {
          const label = () => props.chinese() ? option().chinese : option().label;
          const selected = () => option().value === props.mode();
          return <Button accessibilityLabel={`${title()} ${label()}`} accessibilityState={{ selected: selected() }}
            class={`w-full justify-start ${selected() ? "bg-muted" : "hover:bg-muted focus-visible:bg-muted"}`}
            onPress={() => { props.select(option().value); open.set(false); }}>
            <Text class="text-popover-foreground">{label()}{selected() ? " ✓" : ""}</Text>
          </Button>;
        }}
      </Each>
    </View>
  </Popover>;
}
