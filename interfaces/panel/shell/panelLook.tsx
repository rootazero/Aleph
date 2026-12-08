import { cleanup, createAnimatedValue, effect, reduceMotion, signal, Text, View, type JSX, type Theme, type ViewRef } from "nsh";
import { Button, Input, Tab, Tabs, type ButtonProps, type InputProps } from "nsh/base";
import { NavigationRow, PaneFrame, touchLayout } from "./PanelChrome";
export { NavigationRow, PANEL_CONTENT, PANEL_DIVIDER, PANEL_NAVIGATION } from "./PanelChrome";
export { localizedTabLabel as tabLabel } from "./view";

// Frame roles shared by the desktop workbench and compact navigation.
export const PANEL_HEADING = "text-2xl font-semibold text-foreground";
export const PANEL_FIELD = "rounded-(--radius) border border-input bg-background px-2 py-1.5 text-sm text-foreground focus-visible:border-ring";
export const PANEL_CONTROL = "rounded-(--radius) border border-border px-2 py-1 text-foreground hover:bg-accent focus-visible:border-ring disabled:opacity-40";
export const PANEL_PAGE_BODY = "min-h-0 min-w-0 flex-1 gap-3 p-4";
export const PANEL_CARD = "rounded-(--radius) border border-border bg-card";
export const PANEL_DIALOG_FRAME = "h-full w-full items-center justify-center p-4";
export const PANEL_DIALOG_BODY = `${PANEL_CARD} max-h-full w-full max-w-lg gap-3 bg-background p-4`;
export const PANEL_POPOVER = "rounded-(--radius) border border-border bg-popover shadow-lg";

const controlSize = () => touchLayout() ? "min-h-11" : "min-h-8";
const CONTROL_BORDER = "rounded-(--radius) border px-2 py-1 focus-visible:border-ring disabled:opacity-40";
const ACTION_CLASSES = {
  neutral: PANEL_CONTROL,
  primary: `${CONTROL_BORDER} border-primary bg-primary active:opacity-85`,
  quiet: `${CONTROL_BORDER} border-transparent hover:bg-muted active:bg-accent`,
  danger: `${CONTROL_BORDER} border-border hover:bg-accent active:opacity-85`,
};

export type PanelActionTone = keyof typeof ACTION_CLASSES;
export const PANEL_CHOICE = "selected:border-primary selected:bg-accent";
export const panelInputClass = () => `${PANEL_FIELD} ${controlSize()} min-w-0 disabled:opacity-40`;

type ActionProps = Pick<ButtonProps, "accessibilityDescription" | "accessibilityHint" | "accessibilityLabel" |
  "accessibilityState" | "busy" | "children" | "class" | "disabled" | "expanded" | "onPress" | "ref" |
  "selected" | "testID" | "tooltip"> & { tone?: PanelActionTone };

export function PanelAction(props: ActionProps) {
  return <Button class={`${controlSize()} items-center justify-center ${ACTION_CLASSES[props.tone ?? "neutral"]} ${props.class ?? ""}`}
    accessibilityDescription={props.accessibilityDescription} accessibilityHint={props.accessibilityHint}
    accessibilityLabel={props.accessibilityLabel} accessibilityState={props.accessibilityState}
    busy={props.busy} disabled={props.disabled} expanded={props.expanded} onPress={props.onPress}
    ref={props.ref} selected={props.selected} testID={props.testID} tooltip={props.tooltip}>{props.children}</Button>;
}

type FieldProps = Pick<InputProps, "accessibilityLabel" | "autoComplete" | "class" | "disabled" | "keyboardType" | "masked" |
  "multiline" | "onChange" | "onSubmit" | "placeholder" | "readonly" | "value" |
  "selectTextOnFocus" | "submitBehavior" | "autoCorrect" | "autoCapitalize">;

export function PanelInput(props: FieldProps) {
  return <Input class={`${panelInputClass()} ${props.class ?? ""}`} accessibilityLabel={props.accessibilityLabel}
    autoComplete={props.autoComplete} disabled={props.disabled} keyboardType={props.keyboardType}
    masked={props.masked} multiline={props.multiline}
    onChange={props.onChange} onSubmit={props.onSubmit} placeholder={props.placeholder}
    readonly={props.readonly} value={props.value} selectTextOnFocus={props.selectTextOnFocus}
    submitBehavior={props.submitBehavior} autoCorrect={props.autoCorrect} autoCapitalize={props.autoCapitalize} />;
}

export function PanelHeader(props: { title: string; children?: JSX.Element }) {
  return <View role="header" accessible={!props.children} accessibilityLevel={1} accessibilityLabel={props.title}
    class="shrink-0 flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-sidebar px-4 py-2.5">
    <Text class="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">{props.title}</Text>
    {props.children}
  </View>;
}

export function PanelStatus(props: { message: string; error?: boolean }) {
  return <Text accessibilityLiveRegion="polite" class={props.error ? "text-sm text-destructive" : "text-sm text-muted-foreground"}>
    {props.message}
  </Text>;
}

const LIST_DETAIL_MIN_WIDTH = 624;

export function PanelListDetail(props: {
  id: string;
  compact?: boolean;
  selected: () => boolean;
  detailLabel: string;
  backLabel: string;
  back: () => void;
  returnFocus?: () => void;
  list: () => JSX.Element;
  detail: () => JSX.Element;
}) {
  const width = signal(0);
  const compact = () => props.compact || width() < LIST_DETAIL_MIN_WIDTH;
  const detailOnly = () => compact() && props.selected();
  let backButton: ViewRef | undefined;
  let focusFrame: ReturnType<typeof requestAnimationFrame> | undefined;

  function returnToList() {
    props.back();
    focusFrame = requestAnimationFrame(() => {
      if (!props.selected()) props.returnFocus?.();
    });
  }

  effect(() => {
    if (!detailOnly()) return;
    const frame = requestAnimationFrame(() => backButton?.focus());
    return () => cancelAnimationFrame(frame);
  });
  cleanup(() => {
    if (focusFrame !== undefined) cancelAnimationFrame(focusFrame);
  });

  return <View class="min-h-0 min-w-0 flex-1 flex-row" testID={`${props.id}-layout`}
    onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <View class={detailOnly() ? "hidden" : "min-h-0 min-w-0 flex-1"} testID={`${props.id}-list`}>
      {props.list()}
    </View>
    <If when={props.selected()}>
      <PaneFrame role="detail" label={props.detailLabel} detailEdge={compact() ? "none" : "left"}
        class={compact() ? "flex-1" : "w-[40%]"} testID={`${props.id}-detail`}>
        <If when={detailOnly()}>
          <PanelAction class="mx-4 mt-2 self-start" accessibilityLabel={props.backLabel} onPress={returnToList}
            ref={(ref) => { backButton = ref; }}>
            <Text class="text-sm text-foreground">{props.backLabel}</Text>
          </PanelAction>
        </If>
        {props.detail()}
      </PaneFrame>
    </If>
  </View>;
}

export function PanelWorkspace(props: { title: () => string; children: JSX.Element }) {
  return (
    <PaneFrame role="page">
      <PanelHeader title={props.title()} />
      {props.children}
    </PaneFrame>
  );
}

export function PanelTabs<Key extends string>(props: {
  label: string;
  items: readonly { key: Key; label: string; accessibilityLabel?: string }[];
  selected: Key;
  select: (key: Key) => void;
}) {
  return (
    <Tabs orientation="horizontal" accessibilityLabel={props.label} class="flex-row flex-wrap gap-1">
      <Each of={props.items} key={(item) => item.key}>
        {(item) => <Tab selected={props.selected === item().key} accessibilityLabel={item().accessibilityLabel}
          onPress={() => props.select(item().key)}
          class={`${controlSize()} relative rounded-(--radius) border border-transparent px-3 py-2 hover:bg-muted focus-visible:border-ring selected:bg-accent`}>
          <Text class={props.selected === item().key ? "text-sm font-semibold text-foreground" : "text-sm text-muted-foreground"}>
            {item().label}
          </Text>
          <If when={props.selected === item().key}>
            <View class="pointer-events-none absolute bottom-0 left-0 right-0 h-0.5 bg-primary" />
          </If>
        </Tab>}
      </Each>
    </Tabs>
  );
}

// Only the mounted surface animates. Native springs settle without a JS frame loop.
export function PanelOverlaySurface(props: { class: string; inset?: boolean; children: JSX.Element }) {
  const position = createAnimatedValue(reduceMotion() ? 0 : 6);
  effect(() => {
    if (reduceMotion()) position.set(0);
    else position.spring(0, { stiffness: 420, damping: 35 });
  });
  cleanup(() => void position.stop());
  return (
    <View class={`${props.inset ? PANEL_CARD : PANEL_POPOVER} ${props.class}`} style={{ transform: [{ translateY: position }] }}>
      {props.children}
    </View>
  );
}

export const SidebarAction = NavigationRow;

export function SidebarLabel(props: { children: string }) {
  return <Text class="text-sm text-sidebar-foreground">{props.children}</Text>;
}

function rgb(value: string | number | undefined) {
  return typeof value === "string" && /^#[\da-f]{6}$/i.test(value) ? Number.parseInt(value.slice(1), 16) : undefined;
}

export function windowTopColors(theme: Theme | undefined, dark: boolean) {
  const tokens = theme?.cssVars[dark ? "dark" : "light"];
  const background = rgb(tokens?.background);
  const sidebar = rgb(tokens?.sidebar);
  const divider = rgb(tokens?.["sidebar-border"]);
  if (background === undefined || sidebar === undefined || divider === undefined) return undefined;
  return { background, sidebar, divider };
}
