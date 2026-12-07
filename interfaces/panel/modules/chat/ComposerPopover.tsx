import { Text, View, type JSX } from "nsh";
import { Button, Popover } from "nsh/base";
import { PANEL_CHOICE, PANEL_POPOVER } from "../../shell/panelLook";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";

export const composerActionClass = "self-start min-h-7 rounded-md border border-border px-2 py-1 hover:bg-muted focus-visible:border-ring disabled:opacity-40";
export const composerIconClass = "size-8 shrink-0 items-center justify-center rounded-md border border-transparent hover:bg-muted focus-visible:border-ring disabled:opacity-40";

export function ComposerChoice(props: {
  title: string;
  description?: string;
  selected?: boolean;
  disabled?: boolean;
  accessibilityLabel?: string;
  onPress: () => void;
}) {
  return (
    <Button class={`w-full min-h-8 flex-row items-start gap-2 rounded-md border border-transparent px-2 py-1.5 hover:bg-muted focus-visible:border-ring ${PANEL_CHOICE}`}
      accessibilityLabel={props.accessibilityLabel ?? props.title} accessibilityDescription={props.description}
      selected={props.selected} disabled={props.disabled} onPress={props.onPress}>
      <View class="min-w-0 flex-1 gap-0.5">
        <Text class="text-xs font-medium text-foreground">{props.title}</Text>
        <If when={props.description}><Text class="text-xs text-muted-foreground">{props.description}</Text></If>
      </View>
      <If when={props.selected}><WorkbenchIcon name="check" color="foreground" /></If>
    </Button>
  );
}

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
      popupClass={`${PANEL_POPOVER} w-80 max-w-full p-2`}
      trigger={props.trigger}>
      {props.children}
    </Popover>
  );
}
