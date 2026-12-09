import { Text, View, type JSX } from "nsh";
import { PanelAction, PanelPopover } from "../../ui";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";

export function ComposerChoice(props: {
  title: string;
  description?: string;
  selected?: boolean;
  disabled?: boolean;
  accessibilityLabel?: string;
  onPress: () => void;
}) {
  return (
    <PanelAction tone="quiet" class="w-full flex-row items-start justify-start gap-2 py-1.5 selected:border-primary selected:bg-accent"
      accessibilityLabel={props.accessibilityLabel ?? props.title} accessibilityDescription={props.description}
      selected={props.selected} disabled={props.disabled} onPress={props.onPress}>
      <View class="min-w-0 flex-1 gap-0.5">
        <Text class="text-xs font-medium text-foreground">{props.title}</Text>
        <If when={props.description}><Text class="text-xs text-muted-foreground">{props.description}</Text></If>
      </View>
      <If when={props.selected}><WorkbenchIcon name="check" color="foreground" /></If>
    </PanelAction>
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
    <PanelPopover open={props.open} setOpen={props.change} placement={props.placement ?? "top"}
      class="w-80 max-w-full p-2" trigger={props.trigger}>
      {props.children}
    </PanelPopover>
  );
}
