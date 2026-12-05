import { type JSX } from "nsh";
import { Popover } from "nsh/base";
import { PANEL_CONTROL, PANEL_POPOVER } from "../../shell/panelLook";

export const composerActionClass = `self-start ${PANEL_CONTROL}`;

export function ComposerPopover(props: {
  open: boolean;
  change: (open: boolean) => void;
  placement?: "top" | "bottom";
  trigger: JSX.Element;
  children: JSX.Element;
}) {
  return (
    <Popover open={props.open} onOpenChange={({ open }) => props.change(open)}
      placement={props.placement ?? "top"} align="start" offset={4} margin={4}
      popupClass={`${PANEL_POPOVER} w-64 p-2`}
      trigger={props.trigger}>
      {props.children}
    </Popover>
  );
}
