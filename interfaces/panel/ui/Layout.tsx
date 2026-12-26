import { cleanup, createAnimatedValue, effect, platform, Scroll, signal, Text, View, type JSX, type ScrollRef, type ViewRef } from "nsh";
import { Dialog, Popover, Tab, Tabs, type OpenChangeReason, type PopoverProps } from "nsh/base";
import { createAsyncAction } from "./asyncAction";
import { controlSize, PanelAction, type PanelActionTone } from "./Button";
import { springTo, springTransition } from "./motion";
import { PaneFrame, panelGround, PANEL_CARD, PANEL_POPOVER, popupSurface, touchLayout } from "./Surface";
import { bandInset, bandScrollOffset, claimBandTitle } from "./titleBandModel";
import { PanelScrollEdge } from "./TitleBand";

// The structures every page is made of: a header, sections of rows,
// list/detail, tabs, floating surfaces and the one confirm dialog.

export const PANEL_HEADING = "text-2xl font-semibold tracking-tight text-foreground";
export const PANEL_PAGE_BODY = "min-h-0 min-w-0 flex-1 gap-3 p-4";
export const PANEL_DIALOG_FRAME = "h-full w-full items-center justify-center p-4";
export const PANEL_DIALOG_BODY = `${PANEL_POPOVER} max-h-full w-full max-w-lg gap-3 p-4`;

export function PanelHeader(props: { title: string; children?: JSX.Element }) {
  return <View role="header" accessible={!props.children} accessibilityLevel={1} accessibilityLabel={props.title}
    class="shrink-0 flex-row flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-2">
    <Text class="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">{props.title}</Text>
    {props.children}
  </View>;
}

export function PanelStatus(props: { message: string; error?: boolean }) {
  return <Text accessibilityLiveRegion="polite" class={props.error ? "text-sm text-destructive" : "text-sm text-muted-foreground"}>
    {props.message}
  </Text>;
}

/** A card of related settings or facts, with an optional title. */
export function PanelSection(props: { children: JSX.Element; title?: string; gap?: string }) {
  return (
    <View class={`${PANEL_CARD} p-3 ${props.gap ?? "gap-2"}`}>
      <If when={props.title}>
        <Text class="text-sm font-medium text-card-foreground">{props.title}</Text>
      </If>
      {props.children}
    </View>
  );
}

/** Controls side by side, wrapping when the column is narrow. */
export function PanelRow(props: { children: JSX.Element; gap?: string }) {
  return <View class={`flex-row flex-wrap items-center ${props.gap ?? "gap-2"}`}>{props.children}</View>;
}

/** A labelled row of facts with an optional control at its trailing edge. */
export function PanelDetailRow(props: { title: string; divided?: boolean; control?: JSX.Element; children: JSX.Element }) {
  return <View class={`flex-row items-start gap-3 py-2 ${props.divided ? "border-t border-border" : ""}`}>
    <View class="min-w-0 flex-1 gap-1">
      <Text class="text-sm font-medium text-foreground">{props.title}</Text>
      {props.children}
    </View>
    {props.control}
  </View>;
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
          <PanelAction class="mx-4 mt-2 self-start" label={props.backLabel} onPress={returnToList}
            ref={(ref) => { backButton = ref; }} />
        </If>
        {props.detail()}
      </PaneFrame>
    </If>
  </View>;
}

export function PanelWorkspace(props: { title: () => string; children: JSX.Element }) {
  claimBandTitle(props.title);
  return (
    <PaneFrame role="page">
      <If when={touchLayout()}><PanelHeader title={props.title()} /></If>
      {props.children}
    </PaneFrame>
  );
}

// The indicator is drawn 100 px wide and scaled to the selected tab, since a
// transform animates on the spring while a width would change at once.
const INDICATOR_BASE_WIDTH = 100;

export function PanelTabs<Key extends string>(props: {
  label: string;
  items: readonly { key: Key; label: string; accessibilityLabel?: string }[];
  selected: Key;
  select: (key: Key) => void;
}) {
  const frames = signal<Partial<Record<Key, { x: number; y: number; width: number; height: number }>>>({});
  const x = createAnimatedValue(0);
  const y = createAnimatedValue(0);
  const scale = createAnimatedValue(0);
  let placed = false;
  effect(() => {
    const frame = frames()[props.selected];
    if (!frame) return;
    const bottom = frame.y + frame.height - 2;
    const width = frame.width / INDICATOR_BASE_WIDTH;
    // The first placement lands at once; later ones travel (object constancy).
    const jump = !placed;
    springTo(x, frame.x, "snap", { jump });
    springTo(y, bottom, "snap", { jump });
    springTo(scale, width, "snap", { jump });
    placed = true;
  });
  cleanup(() => { void x.stop(); void y.stop(); void scale.stop(); });
  return (
    <Tabs orientation="horizontal" accessibilityLabel={props.label} class="relative flex-row flex-wrap gap-1">
      <Each of={props.items} key={(item) => item.key}>
        {(item) => <Tab selected={props.selected === item().key} accessibilityLabel={item().accessibilityLabel}
          onPress={() => props.select(item().key)}
          onLayout={({ bounds }) => frames.set({ ...frames(), [item().key]: {
            x: bounds.origin.x, y: bounds.origin.y, width: bounds.size.width, height: bounds.size.height,
          } })}
          class={`${controlSize()} items-center justify-center rounded-(--radius) border border-transparent px-3 py-1 hover:bg-muted focus-visible:border-ring`}>
          <Text class={props.selected === item().key ? "text-sm font-semibold text-foreground" : "text-sm text-muted-foreground"}>
            {item().label}
          </Text>
        </Tab>}
      </Each>
      <View accessibilityElementsHidden class="pointer-events-none absolute left-0 top-0 h-0.5 rounded-full bg-primary"
        style={{ width: INDICATOR_BASE_WIDTH, transformOrigin: "left", transform: [{ translateX: x }, { translateY: y }, { scaleX: scale }] }} />
    </Tabs>
  );
}

/**
 * A surface floating over the pane (a popover body, the context detail, the
 * thought card): it grows in from 96 % on the glide spring. `inset` lays it
 * in the flow as a card instead.
 */
export function PanelFloat(props: { class: string; inset?: boolean; children: JSX.Element }) {
  const scale = createAnimatedValue(0.96);
  const opacity = createAnimatedValue(0);
  springTo(scale, 1, "glide");
  springTo(opacity, 1, "glide");
  cleanup(() => { void scale.stop(); void opacity.stop(); });
  return (
    <View class={`${props.inset ? PANEL_CARD : PANEL_POPOVER} ${props.class}`} style={{ opacity, transform: [{ scale }] }}>
      {props.children}
    </View>
  );
}

// Where each restorable scroll view was left, for the life of the Panel.
// The active module is unmounted on a switch, so its own state cannot hold it.
const scrollOffsets = new Map<string, number>();

/**
 * A page's scroll view that comes back where the user left it after a module
 * switch (scroll position restoration). `restoreKey` names the page; two
 * views with one key share the offset. A page scroll begins at the column's
 * top by default. Use `belowHeader` for a scroll view after fixed content.
 * The top scroll extends over the structural pane's inset and places that
 * space inside the scroller, so the content can move through the title band.
 *
 * A page often fills in after it mounts, so the saved offset may not exist
 * yet: the view would clamp to the top and that clamped position would
 * overwrite the saved one. Until the offset is reached, the user scrolls,
 * or `RESTORE_WINDOW_MS` passes, each growth of the content scrolls back to
 * the saved offset, and positions short of it are not recorded.
 */
export function PanelScroll(props: { restoreKey: string; class?: string; belowHeader?: boolean; testID?: string; children: JSX.Element }) {
  const saved = scrollOffsets.get(props.restoreKey) ?? 0;
  const offsetY = signal(saved);
  const inset = () => props.belowHeader ? 0 : bandInset();
  // Fade the scrolling content itself so the window stays visible through the title band.
  const maskEdge = () => inset() > 0 && panelGround() !== "altitude";
  const web = platform.os === "web";
  const nativeInset = () => web ? 0 : inset();
  let restoring = saved > 0;
  let scroller: ScrollRef | undefined;
  const stopRestoring = () => { restoring = false; };
  if (restoring) {
    const timer = setTimeout(stopRestoring, RESTORE_WINDOW_MS);
    cleanup(() => clearTimeout(timer));
  }
  return <View class={props.class} style={{ marginTop: -inset() }}>
    <Scroll ref={(node: ScrollRef) => { scroller = node; }} class="min-h-0 flex-1" testID={props.testID}
      style={maskEdge() ? { maskImage: `linear-gradient(180deg, transparent ${inset() - 3}px, black ${inset()}px)` } : undefined}
      scrollbar contentOffset={{ x: 0, y: saved - nativeInset() }}
      contentInset={inset() ? { top: inset() } : undefined}
      scrollbarInset={inset() ? { top: inset() } : undefined}
      onScrollDragStart={stopRestoring}
      onScroll={({ offset }) => {
        const y = bandScrollOffset(offset.y, inset(), web);
        offsetY.set(y);
        if (restoring && Math.abs(y - saved) > 1) return;
        restoring = false;
        scrollOffsets.set(props.restoreKey, y);
      }}>
      {/* NSH 0.8.0's web/nsh.js skips content placement insets and clamps negative offsets to zero. */}
      <View style={web ? { paddingTop: inset() } : undefined}
        onLayout={() => { if (restoring) scroller?.scrollTo({ y: saved - nativeInset(), animated: false }); }}>
        {props.children}
      </View>
    </Scroll>
    <If when={inset() > 0 && !maskEdge()}><PanelScrollEdge offsetY={offsetY()} /></If>
  </View>;
}

/** How long a restored page may keep growing toward its saved offset. */
const RESTORE_WINDOW_MS = 1_500;

/**
 * A popup at its trigger on the floating surface. It grows out of the
 * trigger (spatial continuity) and goes at once when a choice is made, so
 * the result is never covered by a fading menu. When Escape closes it the
 * keyboard focus goes back to the trigger.
 */
export function PanelPopover(props: Pick<PopoverProps, "placement" | "align" | "popupStyle"> & {
  open: boolean;
  setOpen(open: boolean, reason: OpenChangeReason): void;
  trigger: JSX.Element;
  selector?: boolean;
  /**
   * The trigger's node, focused again whenever the popover closes, except
   * when the focus already went elsewhere (a press outside, a focus move).
   * A close the page makes itself, after a choice inside, counts too: the
   * focus must not fall back to the window with the popup gone.
   */
  returnFocus?: () => ViewRef | undefined;
  class?: string;
  children: JSX.Element;
}) {
  // The reason NSH gave for the latest close it reported; a close the page
  // makes by setting `open` itself has none.
  let closeReason: OpenChangeReason | null = null;
  let wasOpen = props.open;
  effect(() => {
    const open = props.open;
    const focusMovedOn = closeReason === "pressOutside" || closeReason === "focus";
    const restore = wasOpen && !open && !focusMovedOn && props.returnFocus;
    wasOpen = open;
    closeReason = null;
    if (restore) {
      const frame = requestAnimationFrame(() => { if (!props.open) restore()?.focus(); });
      return () => cancelAnimationFrame(frame);
    }
  });
  return (
    <Popover open={props.open} placement={props.placement ?? "bottom"} align={props.align ?? "start"} offset={4} margin={4}
      onOpenChange={({ open, reason }) => {
        if (!open) closeReason = reason;
        props.setOpen(open, reason);
      }}
      popupClass={`${popupSurface(!!props.selector).class} ${growOrigin(props.placement ?? "bottom", props.align ?? "start")} p-1 transition ${springTransition("glide")} ${props.class ?? ""}`}
      popupStartingClass="opacity-0 scale-95"
      popupStyle={[popupSurface(!!props.selector).style, props.popupStyle]} trigger={props.trigger}>
      {props.children}
    </Popover>
  );
}

/** The popup's corner or edge nearest its trigger, so it grows out of the trigger. */
function growOrigin(placement: NonNullable<PopoverProps["placement"]>, align: NonNullable<PopoverProps["align"]>): string {
  const side = placement.split("-")[0];
  if (side === "top" || side === "bottom") {
    const vertical = side === "bottom" ? "top" : "bottom";
    return align === "center" ? `origin-${vertical}` : `origin-${vertical}-${align === "start" ? "left" : "right"}`;
  }
  const horizontal = side === "right" ? "left" : "right";
  return align === "center" ? `origin-${horizontal}` : `origin-${align === "start" ? "top" : "bottom"}-${horizontal}`;
}

type DialogAction = { label: string; tone?: PanelActionTone; disabled?: boolean; testID?: string; run(): void | Promise<unknown> };

/**
 * The confirm dialog: title, body, Cancel on the left of the confirm action.
 * Enter confirms, Escape cancels. A confirm that returns a promise runs once
 * however often it is pressed, and both buttons wait while it runs.
 */
export function PanelDialog(props: {
  title: string;
  role?: "dialog" | "alertdialog";
  confirm: DialogAction;
  cancel: { label: string; run(): void };
  testID?: string;
  children?: JSX.Element;
}) {
  // The confirm action holds the focus as the dialog opens, so Enter presses
  // it the platform's way (the default button); Tab reaches Cancel, and a
  // focused comment input keeps its Enter as a newline. A danger action is
  // never the default: Cancel holds the focus, so a reflexive Enter keeps
  // the current state and the destructive step takes a deliberate press.
  let confirmButton: ViewRef | undefined;
  let cancelButton: ViewRef | undefined;
  const confirming = createAsyncAction(async () => { await props.confirm.run(); });
  const pending = () => confirming.state().phase === "pending";
  // A confirm that throws re-enables both buttons; the reason stays in view
  // so the user knows the action did not happen.
  const failure = () => {
    const state = confirming.state();
    return state.phase === "failed" ? state.reason : null;
  };
  const confirm = () => {
    if (!props.confirm.disabled && !pending()) void confirming.start();
  };
  const cancel = () => {
    if (!pending()) props.cancel.run();
  };
  return <Dialog open role={props.role ?? "alertdialog"} class={PANEL_DIALOG_FRAME} animation="fade"
    backdropClass="bg-black/40" closeOnBackdropPress={false} accessibilityLabel={props.title} testID={props.testID}
    onCancel={cancel} onOpenChange={({ open }) => { if (!open) cancel(); }}
    onOpen={() => (props.confirm.tone === "danger" ? cancelButton : confirmButton)?.focus()}>
    <View class={PANEL_DIALOG_BODY}>
      <Text role="header" class="text-lg font-semibold text-foreground">{props.title}</Text>
      {props.children}
      <If when={failure()}>{(reason) => <PanelStatus error message={reason()} />}</If>
      <View class="flex-row flex-wrap justify-end gap-2">
        <PanelAction tone="quiet" label={props.cancel.label} disabled={pending()} onPress={cancel}
          ref={(node: ViewRef) => { cancelButton = node; }} />
        <PanelAction tone={props.confirm.tone ?? "primary"} label={props.confirm.label} busy={pending()} testID={props.confirm.testID}
          ref={(node: ViewRef) => { confirmButton = node; }}
          disabled={props.confirm.disabled || pending()} onPress={confirm} />
      </View>
    </View>
  </Dialog>;
}

/**
 * A content dialog: a form or a browser that is more than one decision (an
 * editor, an installer, a team's details). The title heads it, the body
 * scrolls, and the footer holds the actions. Escape closes it unless a write
 * is in flight (`busy`); a backdrop press never does, so a stray click cannot
 * discard a half-filled form. A single yes/no decision is `PanelDialog`.
 */
export function PanelSheet(props: {
  title: string;
  busy?: boolean;
  close(): void;
  /** `tall` keeps a fixed height for a body that loads after it opens. */
  height?: "content" | "tall";
  testID?: string;
  footer?: JSX.Element;
  children: JSX.Element;
}) {
  const close = () => {
    if (!props.busy) props.close();
  };
  const tall = () => props.height === "tall";
  return <Dialog open role="dialog" class={PANEL_DIALOG_FRAME} animation="fade" backdropClass="bg-black/40"
    accessibilityLabel={props.title} testID={props.testID} closeOnBackdropPress={false} closeOnEscape={!props.busy}
    onCancel={close} onOpenChange={({ open }) => { if (!open) close(); }}>
    <PanelFloat class={`max-h-full w-full max-w-2xl gap-3 p-4 ${tall() ? "h-[70%]" : ""}`}>
      <Text role="header" class="text-lg font-semibold text-foreground">{props.title}</Text>
      <Scroll class={tall() ? "min-h-0 flex-1" : "min-h-0"} scrollbar>
        <View class="gap-3">{props.children}</View>
      </Scroll>
      {props.footer}
    </PanelFloat>
  </Dialog>;
}
