import { signal, Text, type ViewRef } from "nsh";
import { PanelAction, PanelPopover, PanelSegmented } from "../ui";
import { SCHEMES, type Scheme } from "./prefs";

export type ThemePickerProps = {
  scheme: () => Scheme;
  chinese: () => boolean;
  select: (scheme: Scheme) => void;
};

/** The sidebar's quick scheme switch: the three schemes side by side in a popover. */
export function ThemePicker(props: ThemePickerProps & { placement?: "top" | "bottom" }) {
  const open = signal(false);
  let trigger: ViewRef | undefined;
  const title = () => props.chinese() ? "Panel 主题" : "Panel theme";
  return (
    <PanelPopover open={open()} setOpen={(next) => open.set(next)} placement={props.placement} returnFocus={() => trigger}
      trigger={
        <PanelAction tone="quiet" icon accessibilityLabel={title()} expanded={open()} ref={(node: ViewRef) => { trigger = node; }}>
          <Text class="text-sm text-sidebar-foreground" accessibilityElementsHidden>◐</Text>
        </PanelAction>
      }>
      <PanelSegmented label="Panel theme" chineseLabel="Panel 主题" chinese={props.chinese()} choices={SCHEMES}
        selected={props.scheme()} change={(scheme) => { props.select(scheme); open.set(false); }} />
    </PanelPopover>
  );
}
