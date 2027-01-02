import { type Translator } from "../i18n";
import { cleanup, computed, effect, keymap, linkedSignal, signal, Text, untracked, View, type JSX, type ViewRef } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { claimBandWorkspace, PaneFrame, PanelAction, touchLayout, type BandWorkspace } from "../ui";
import { PanelWorkspaceTitle } from "../ui/TitleBand";
import { bandInset, railEdge } from "../ui/titleBandModel";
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
  composing?: boolean;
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
    disabled={props.composing} accessibilityLabel={label()} tooltip={label()}
    accessibilityDescription={props.composing ? props.t("workbench.panel.finish_composition") : description()}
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
  windowTop?: boolean;
  focusOnOpen?: boolean;
  band: Omit<BandWorkspace, "open" | "edge"> | null;
  preferredWidth: number | null;
  onCommitWidth: (width: number | null) => void;
  title: string;
  closeLabel: string;
  actions?: JSX.Element;
  pick?: () => void;
  picking?: boolean;
  cancelPicker?: () => void;
  t: Translator;
  close: () => void;
  main: JSX.Element;
  children: JSX.Element;
}) {
  const measuredWidth = signal(0);
  const inset = () => props.windowTop ? bandInset() : 0;
  const overlayInsets = signal({ left: 0, right: 0 });
  const compact = () => measuredWidth() < MAIN_MIN + WORKSPACE_MIN + HANDLE_SPACE;
  const mainVisible = () => !props.open || !compact();
  const maximum = () => Math.max(WORKSPACE_MIN, Math.min(
    Math.floor(measuredWidth() * 0.8), Math.floor(measuredWidth() - MAIN_MIN - HANDLE_SPACE),
  ));
  const clamp = (size: number) => Math.round(Math.min(maximum(), Math.max(WORKSPACE_MIN, size)));
  const width = () => clamp(props.preferredWidth ?? WORKSPACE_DEFAULT);

  const heldWidth = signal<number | null>(null);
  const resizing = () => heldWidth() !== null;
  const spring = railEdge(() => compact() || props.hidden ? 0 : width(), () => props.open, { heldWidth });
  const edge = () => heldWidth() ?? spring();
  const visible = computed(() => compact() ? props.open : edge() > 0);
  let closeButton: ViewRef | undefined;
  effect(() => {
    if (props.focusOnOpen === false || !props.open || props.hidden || !visible()) return;
    const frame = requestAnimationFrame(() => closeButton?.focus());
    return () => cancelAnimationFrame(frame);
  });
  const liveEdge = linkedSignal(() => edge());
  effect(() => {
    if (touchLayout() || props.hidden || !props.band) return;
    const band = props.band;
    claimBandWorkspace({ ...band, open: () => props.open, edge: liveEdge,
      mainHandlesWindowDrag: () => mainVisible() && !!band.mainHandlesWindowDrag?.(),
      onOverlayInsets: (left, right) => overlayInsets.set({ left, right }),
    });
  });

  // The pane stays mounted across closes and external hides.
  const transientFlag = () => linkedSignal(() => { props.open; props.hidden; return false; });
  const more = transientFlag();
  const adjusting = transientFlag();
  let resizer: ViewRef | undefined;
  function pick() {
    more.set(false);
    props.pick?.();
    if (props.focusOnOpen !== false) closeButton?.focus();
  }
  function dismissMore() {
    more.set(false);
    resizer?.focus();
  }
  function escape() {
    if (more()) dismissMore();
    else if (props.picking) { props.cancelPicker?.(); closeButton?.focus(); }
    else props.close();
  }
  effect(() => {
    if (!props.open || props.hidden || !props.pick || props.focusOnOpen === false) return;
    cleanup(keymap.bind("escape", escape, { when: "always", overFocused: true }));
  });
  effect(() => {
    if (!props.open || props.hidden || compact() || !adjusting()) return;
    cleanup(keymap.bind({
      arrowleft: () => props.onCommitWidth(clamp(width() + RESIZE_STEP)),
      arrowright: () => props.onCommitWidth(clamp(width() - RESIZE_STEP)),
      home: () => props.onCommitWidth(WORKSPACE_MIN),
      end: () => props.onCommitWidth(maximum()),
    }, { when: "notEditing", overFocused: true }));
  });

  return (
    <View class={props.hidden ? "hidden" : "min-h-0 min-w-0 flex-1"} style={{ marginTop: -inset() }}
      onLayout={({ bounds }) => measuredWidth.set(bounds.size.width)}>
      <ResizablePanelGroup class="min-h-0 min-w-0 flex-1" axis="horizontal"
        renderHandle={({ state }) => {
          // NSH reports onResize only on release. Keep size fixed while its handle owns the split.
          heldWidth.set(state === "pressed" || state === "dragging" ? untracked(edge) : null);
          return null;
        }}
        handleClass="bg-border group-hover:bg-primary" handleThumbClass="h-7 w-1 rounded-full bg-muted-foreground"
        handleAccessibilityLabel={props.t("workbench.panel.resize_workspace")}>
        <ResizablePanel visible={mainVisible()} minSize={props.open ? MAIN_MIN : 0}>
          <View class="min-h-0 min-w-0 flex-1" style={{ paddingTop: inset() }}>{props.main}</View>
        </ResizablePanel>
        <ResizablePanel visible={visible()} fixed={!compact()} size={compact() ? null : edge()}
          minSize={Math.min(WORKSPACE_MIN, edge())} maxSize={compact() ? null : maximum()}
          onResize={({ size }) => {
            if (compact() || (!props.open && !resizing())) return;
            if (resizing()) heldWidth.set(size);
            const snapped = snapWidth(clamp(size), WORKSPACE_DEFAULT);
            props.onCommitWidth(snapped === WORKSPACE_DEFAULT ? null : snapped);
          }}>
          <PaneFrame role="detail" detailEdge="none" class="flex-1" label={props.title}
            testID="panel-workspace-pane" onLayout={({ bounds }) => {
              // During the spring, layout reports the previous frame.
              if (!compact() && (resizing() || (props.open && edge() === width()))) liveEdge.set(bounds.size.width);
            }}
            captureKeys={["escape"]} onKeyDown={({ key }) => {
              if (key.toLowerCase() !== "escape" || !props.open) return;
              escape();
            }}>
            <If when={props.open}>
              <If when={!touchLayout()}>
                <PanelWorkspaceTitle pick={props.pick ? pick : undefined} title={props.title} windowTop={props.windowTop}
                  overlayInsets={compact() ? overlayInsets() : undefined} />
              </If>
              <View class={touchLayout() ? "shrink-0 flex-row flex-wrap items-center gap-2 border-b border-border px-3 py-2"
                : "shrink-0 flex-row flex-wrap items-center justify-end gap-1 px-3 pb-1"}>
                <If when={touchLayout() && !props.pick}>
                  <Text class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">{props.title}</Text>
                </If>
                <If when={touchLayout() && props.pick}>
                  <PanelAction testID="workspace-title" class="min-w-0 flex-1" tone="quiet" accessibilityLabel={props.title} onPress={pick}>
                    <Text role="header" accessibilityLevel={2} accessibilityLabel={props.title} class="w-full min-w-0 truncate text-sm font-semibold text-foreground">{props.title}</Text>
                  </PanelAction>
                </If>
                {props.actions}
                <If when={props.pick || !compact()}>
                  <View onFocusIn={() => adjusting.set(true)} onFocusOut={() => adjusting.set(false)}>
                    <PanelAction ref={node => { resizer = node; }} tone="quiet" expanded={more()}
                      accessibilityLabel={props.t("workbench.panel.more_workspace")}
                      accessibilityHint={compact() ? undefined : props.t("workbench.panel.use_the_left_and_right_arrow_keys_to_resize")}
                      onPress={() => more.set(!more())}>
                      <Text class="text-foreground">⋯</Text>
                    </PanelAction>
                  </View>
                </If>
                <PanelAction tone="quiet" ref={(node) => { closeButton = node; }} testID="workspace-close"
                  accessibilityLabel={compact() && props.pick ? props.t("workbench.panel.back_to_chat") : props.closeLabel}
                  onPress={() => props.close()}>
                  <Text class="text-sm text-foreground">{compact() ? props.t("workbench.panel.back") : props.t("workbench.panel.close")}</Text>
                </PanelAction>
              </View>
              <If when={more()}>
                <View class="shrink-0 flex-row flex-wrap gap-2 px-3 pb-1">
                  <If when={props.pick}><PanelAction label={props.t("workbench.panel.choose_workspace")} onPress={pick} /></If>
                  <If when={!compact()}>
                    <PanelAction accessibilityLabel={props.t("workbench.panel.reset_workspace_width")} label={props.t("workbench.panel.reset_width")}
                      onPress={() => { dismissMore(); props.onCommitWidth(null); }} />
                  </If>
                </View>
              </If>
            </If>
            {props.children}
          </PaneFrame>
        </ResizablePanel>
      </ResizablePanelGroup>
    </View>
  );
}
