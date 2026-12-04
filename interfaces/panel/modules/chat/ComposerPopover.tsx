import { type JSX } from "nsh";
import { Popover } from "nsh/base";

export const composerActionClass = "self-start rounded-md border border-input px-2 py-1 hover:bg-muted focus-visible:bg-muted";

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
      popupClass="w-64 rounded-lg border border-border bg-popover p-2 shadow-lg"
      trigger={props.trigger}>
      {props.children}
    </Popover>
  );
}
