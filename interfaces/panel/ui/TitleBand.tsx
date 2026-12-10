import { cleanup, computed, createAnimatedValue, effect, reduceMotion, signal, token, View, type JSX } from "nsh";
import { paneBackdrop } from "../shell/prefs";
import { springTo } from "./motion";
import { bandInset, bandLayout, EDGE_FADE_DISTANCE, TITLE_BAND_HEIGHT, windowChrome } from "./titleBandModel";

export function PanelTitleBand(props: { left: JSX.Element; right: JSX.Element }) {
  const width = signal(0);
  const leftWidth = signal(0);
  const rightWidth = signal(0);
  const layout = () => bandLayout(windowChrome(), width(), { left: leftWidth(), right: rightWidth() });
  const overlaps = () => layout().left + leftWidth() > width() - layout().right - rightWidth();
  const leftTarget = computed(() => layout().left);
  const rightTarget = computed(() => -layout().right);
  const left = createAnimatedValue(leftTarget());
  const right = createAnimatedValue(rightTarget());
  let placed = false;
  effect(() => {
    const reduced = reduceMotion();
    springTo(left, leftTarget(), "glide", { jump: !placed, reduced });
    springTo(right, rightTarget(), "glide", { jump: !placed, reduced });
    placed = true;
  });
  cleanup(() => { void left.stop(); void right.stop(); });
  return <If when={bandInset() > 0}>
    <View class="absolute inset-x-0 top-0" style={{ height: TITLE_BAND_HEIGHT, zIndex: 1, pointerEvents: layout().draggable ? "auto" : "box-none" }}
      onLayout={({ bounds }) => width.set(bounds.size.width)}
      desktop={{ windowDrag: layout().draggable }}>
      <View class="absolute bottom-0 left-0 top-0 flex-row items-center"
        onLayout={({ bounds }) => leftWidth.set(bounds.size.width)} style={{ transform: [{ translateX: left }] }}>
        {props.left}
      </View>
      <View class="absolute bottom-0 right-0 top-0 flex-row items-center"
        onLayout={({ bounds }) => rightWidth.set(bounds.size.width)}
        style={{ transform: [{ translateX: right }], zIndex: overlaps() ? 1 : undefined }}>
        {props.right}
      </View>
    </View>
  </If>;
}

export function PanelBleed(props: { children: JSX.Element }) {
  return <View class="min-h-0 min-w-0 flex-1" style={{ marginTop: -bandInset() }}>{props.children}</View>;
}

// The pane's tint opacity makes Frosted blur more strongly than Clear. The
// mask keeps the blur steady near the controls and fades it toward the content.
const EDGE_BLUR_MAX = 20;
const EDGE_BLUR_MASK = "linear-gradient(180deg, black 20%, transparent 100%)";

export function PanelScrollEdge(props: { offsetY: number }) {
  const opacity = () => Math.min(props.offsetY / EDGE_FADE_DISTANCE, 1);
  const style = () => {
    const pane = token("pane");
    const blur = (Number.parseInt(pane.slice(7, 9), 16) / 255) * EDGE_BLUR_MAX;
    return {
      height: bandInset(),
      opacity: opacity(),
      backgroundImage: `linear-gradient(180deg, ${pane}, ${pane.slice(0, 7)}00)`,
      ...(paneBackdrop() && { maskImage: EDGE_BLUR_MASK, backdropFilter: `blur(${blur}px)` }),
    };
  };
  return <If when={bandInset() > 0 && opacity() > 0}>
    <View class="pointer-events-none absolute inset-x-0 top-0" accessibilityElementsHidden style={style()} />
  </If>;
}
