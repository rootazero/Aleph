import { Text, View, type JSX, type ViewRef } from "nsh";
import type { OpenChangeReason } from "nsh/base";
import { chatGlass, floatingToolClass, PanelAction, PanelPopover } from "../../ui";
import { WorkbenchIcon, type WorkbenchIconName } from "../../shell/WorkbenchIcon";

export type ComposerToolDisplay = "label" | "icon";

// Compact and full layouts mount different buttons for the same popover.
export function composerTrigger() {
  let button: ViewRef | undefined;
  return { ref: (node: ViewRef) => { button = node; }, current: () => button };
}

export function ComposerTool(props: {
  buttonRef?: (node: ViewRef) => void;
  display?: ComposerToolDisplay;
  icon: WorkbenchIconName;
  label: string;
  value?: string;
  description?: string;
  disabled?: boolean;
  children: JSX.Element;
}) {
  const iconOnly = () => props.display === "icon";
  const description = () => props.description ?? props.value;
  const tooltip = () => description() ? `${props.label} · ${description()}` : props.label;
  return <If when={props.display} else={props.children}>
    <PanelAction ref={props.buttonRef} tone="quiet" icon={iconOnly()} disabled={props.disabled}
      glass={chatGlass} testID={chatGlass() ? `chat-glass-${props.icon}` : undefined}
      class={floatingToolClass(iconOnly() ? "icon" : "label", chatGlass())}
      accessibilityLabel={props.label} accessibilityDescription={description()} tooltip={tooltip()}>
      <WorkbenchIcon name={props.icon} color="muted-foreground" />
      <If when={!iconOnly()}>
        <Text class="min-w-0 shrink truncate text-xs text-foreground">{props.value ?? props.label}</Text>
      </If>
    </PanelAction>
  </If>;
}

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
  selector?: boolean;
  returnFocus?: () => ViewRef | undefined;
  change: (open: boolean, reason: OpenChangeReason) => void;
  placement?: "top" | "bottom";
  trigger: JSX.Element;
  children: JSX.Element;
}) {
  return (
    <PanelPopover open={props.open} selector={props.selector} returnFocus={props.returnFocus} setOpen={props.change} placement={props.placement ?? "top"}
      class="w-80 max-w-full p-2" trigger={props.trigger}>
      {props.children}
    </PanelPopover>
  );
}
