import { type Translator } from "../i18n";
import { cleanup, effect, keymap, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { PaneFrame, PanelAction } from "../ui";
import { WorkbenchIcon } from "./WorkbenchIcon";

const MAIN_MIN = 320;
const WORKSPACE_MIN = 280;
const WORKSPACE_DEFAULT = 400;
const HANDLE_SPACE = 12;
const RESIZE_STEP = 24;
/** How close a dragged width must come to the default to land on it. */
const SNAP_DISTANCE = 12;

/**
 * A detent at the default width: a drag that ends within 12 px of `rest`
 * lands on it exactly, so returning to the default needs no pixel hunting;
 * beyond that the width is the user's.
 */
export function snapWidth(size: number, rest: number): number {
  return Math.abs(size - rest) <= SNAP_DISTANCE ? rest : size;
}

export function WorkspaceToggle(props: {
  open: boolean;
  t: Translator;
  onPress: () => void;
  buttonRef?: (node: ViewRef) => void;
  openLabel?: string;
  closeLabel?: string;
  text?: string;
  icon?: boolean;
  unread?: number;
}) {
  const label = () => props.open
    ? props.closeLabel ?? (props.t("workbench.panel.collapse_workspace"))
    : props.openLabel ?? (props.t("workbench.panel.open_workspace"));
  const unread = () => props.open ? 0 : props.unread ?? 0;
  const count = () => unread() > 9 ? "9+" : String(unread());
  const description = () => unread() ? (props.t("workbench.panel.new_files", { count: unread() })) : undefined;
  return <PanelAction tone="quiet" icon={props.icon} ref={props.buttonRef} expanded={props.open} testID="panel-workspace-toggle"
    accessibilityLabel={label()} accessibilityDescription={description()} tooltip={label()}
    class={props.icon ? "relative shrink-0" : "shrink-0 flex-row gap-1.5"} onPress={props.onPress}>
    {props.icon ? <WorkbenchIcon name="workspace" /> : <Text class="text-foreground">{props.text ?? label()}</Text>}
    <If when={unread() > 0}>
      <Text accessibilityElementsHidden class={props.icon
        ? "absolute -right-0.5 -top-0.5 min-w-3.5 rounded-full bg-primary px-1 text-center text-2xs font-semibold tabular-nums text-primary-foreground"
        : "rounded-full bg-accent px-1.5 text-xs text-foreground"}>{count()}</Text>
    </If>
  </PanelAction>;
}

export function WorkspacePane(props: {
  open: boolean;
  hidden?: boolean;
  preferredWidth: number | null;
  onCommitWidth: (width: number | null) => void;
  title: string;
  closeLabel: string;
  closeText?: string;
  t: Translator;
  close: () => void;
  main: JSX.Element;
  children: JSX.Element;
}) {
  const measuredWidth = signal(0);
  const adjusting = signal(false);
  let resizer: ViewRef | undefined;
  let closeButton: ViewRef | undefined;
  effect(() => {
    if (!props.open) return;
    const frame = requestAnimationFrame(() => { if (props.open) closeButton?.focus(); });
    return () => cancelAnimationFrame(frame);
  });
  const compact = () => measuredWidth() < MAIN_MIN + WORKSPACE_MIN + HANDLE_SPACE;
  const maximum = () => Math.max(WORKSPACE_MIN, Math.min(
    Math.floor(measuredWidth() * 0.8), Math.floor(measuredWidth() - MAIN_MIN - HANDLE_SPACE),
  ));
  const clamp = (size: number) => Math.round(Math.min(maximum(), Math.max(WORKSPACE_MIN, size)));
  const width = () => clamp(props.preferredWidth ?? WORKSPACE_DEFAULT);

  effect(() => {
    if (!props.open || compact() || !adjusting()) return;
    cleanup(keymap.bind({
      arrowleft: () => props.onCommitWidth(clamp(width() + RESIZE_STEP)),
      arrowright: () => props.onCommitWidth(clamp(width() - RESIZE_STEP)),
      home: () => props.onCommitWidth(WORKSPACE_MIN),
      end: () => props.onCommitWidth(maximum()),
    }, { when: "notEditing", overFocused: true }));
  });

  return (
    <View class={props.hidden ? "hidden" : "min-h-0 min-w-0 flex-1"}
      onLayout={({ bounds }) => measuredWidth.set(bounds.size.width)}>
      <ResizablePanelGroup class="min-h-0 min-w-0 flex-1" axis="horizontal"
        handleClass="bg-border group-hover:bg-primary" handleThumbClass="h-7 w-1 rounded-full bg-muted-foreground"
        handleAccessibilityLabel={props.t("workbench.panel.resize_workspace")}>
        <ResizablePanel visible={!props.open || !compact()} minSize={props.open ? MAIN_MIN : 0}>
          {props.main}
        </ResizablePanel>
        <ResizablePanel visible={props.open} fixed={!compact()} size={compact() ? null : width()}
          minSize={compact() ? 0 : WORKSPACE_MIN} maxSize={compact() ? null : maximum()}
          onResize={({ size }) => {
            if (!props.open || compact()) return;
            const snapped = snapWidth(clamp(size), WORKSPACE_DEFAULT);
            props.onCommitWidth(snapped === WORKSPACE_DEFAULT ? null : snapped);
          }}>
          <PaneFrame role="detail" detailEdge="none" class="flex-1" label={props.title}
            testID="panel-workspace-pane" captureKeys={["escape"]} onKeyDown={({ key }) => {
              if (key.toLowerCase() === "escape" && props.open) props.close();
            }}>
            <If when={props.open}>
              <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-border px-3 py-2">
                <Text class="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">{props.title}</Text>
                <If when={!compact()}>
                  <View focusable ref={node => { resizer = node; }}
                    accessibilityLabel={props.t("workbench.panel.resize_workspace_with_keyboard")}
                    onFocus={() => adjusting.set(true)} onBlur={() => adjusting.set(false)}>
                    <PanelAction tone="quiet" accessibilityLabel={props.t("workbench.panel.reset_workspace_width")}
                      accessibilityHint={props.t("workbench.panel.use_the_left_and_right_arrow_keys_to_resize")}
                      onPress={() => { resizer?.focus(); props.onCommitWidth(null); }}>
                      <Text class="text-muted-foreground">{props.t("workbench.panel.reset_width")}</Text>
                    </PanelAction>
                  </View>
                </If>
                <PanelAction ref={(node) => { closeButton = node; }}
                  accessibilityLabel={props.closeLabel} onPress={props.close}>
                  <Text class="text-foreground">{compact() ? (props.t("workbench.panel.back")) : props.closeText ?? (props.t("workbench.panel.close"))}</Text>
                </PanelAction>
              </View>
            </If>
            {props.children}
          </PaneFrame>
        </ResizablePanel>
      </ResizablePanelGroup>
    </View>
  );
}
