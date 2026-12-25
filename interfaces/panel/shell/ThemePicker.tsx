import type { Translator } from "../i18n";
import { signal, Text, type ViewRef } from "nsh";
import { PanelAction, PanelPopover, PanelSegmented } from "../ui";
import { SCHEMES, type Scheme } from "./prefs";

export type ThemePickerProps = {
  scheme: () => Scheme;
  t: Translator;
  select: (scheme: Scheme) => void;
};

/** The sidebar's quick scheme switch: the three schemes side by side in a popover. */
export function ThemePicker(props: ThemePickerProps & { placement?: "top" | "bottom" }) {
  const open = signal(false);
  let trigger: ViewRef | undefined;
  const { t } = props;
  const title = () => t("settings.panel.appearance_panel_theme");
  return (
    <PanelPopover selector open={open()} setOpen={(next) => open.set(next)} placement={props.placement} returnFocus={() => trigger}
      trigger={
        <PanelAction tone="quiet" icon accessibilityLabel={title()} expanded={open()} ref={(node: ViewRef) => { trigger = node; }}>
          <Text class="text-sm text-sidebar-foreground" accessibilityElementsHidden>◐</Text>
        </PanelAction>
      }>
      <PanelSegmented testIDPrefix="Panel theme" label={t("settings.panel.appearance_panel_theme")} choices={SCHEMES(t)}
        selected={props.scheme()} change={(scheme) => { props.select(scheme); open.set(false); }} />
    </PanelPopover>
  );
}
