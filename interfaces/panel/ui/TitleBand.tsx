import { computed, effect, platform, signal, Text, token, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { GlassGroup, glassOptions } from "./Glass";
import { paneBackdrop } from "../shell/prefs";
import { BAND_EDGE_GAP, bandInset, bandLayout, bandTitle, bandWorkspace, EDGE_FADE_DISTANCE, foldPosition, TITLE_BAND_HEIGHT, windowChrome } from "./titleBandModel";

const inlineBrand = () => platform.os === "windows" || platform.os === "linux" || platform.os === "web";

export function PanelRailHeader(props: { offset: number; children: JSX.Element }) {
  if (!inlineBrand()) return <View class="flex-row items-center gap-2 px-1 py-1">{props.children}</View>;
  const clipOffset = () => windowChrome().left > 0 ? props.offset : 0;
  return <View class="overflow-hidden" desktop={{ windowDrag: windowChrome().top > 0 }}
    style={{ marginTop: -bandInset(), height: TITLE_BAND_HEIGHT, marginLeft: windowChrome().left + clipOffset() }}>
    <View class="flex-1 flex-row items-center gap-2 py-1"
      style={{ marginLeft: -clipOffset(), paddingRight: 28 + BAND_EDGE_GAP }}>
      {props.children}
    </View>
  </View>;
}

export function PanelPaneTitle(props: { title: string; pick?: () => void; level?: 1 | 2; leftInset?: number; rightInset?: number }) {
  const heading = () => <Text role="header" accessibilityLevel={props.level ?? 2} accessibilityLabel={props.title}
    class="min-w-0 truncate text-sm font-semibold text-foreground">{props.title}</Text>;
  return <View class="shrink-0 justify-center" desktop={{ windowDrag: windowChrome().top > 0 }}
    style={{ minHeight: TITLE_BAND_HEIGHT, paddingLeft: 12 + (props.leftInset ?? 0), paddingRight: 12 + (props.rightInset ?? 0) }}>
    {props.pick ? <Button testID="workspace-title" accessibilityLabel={props.title} onPress={props.pick}>{heading()}</Button> : heading()}
  </View>;
}

export function PanelWorkspaceTitle(props: {
  pick?: () => void;
  title: string;
  windowTop?: boolean;
  overlayInsets?: { left: number; right: number };
}) {
  return <View class="shrink-0 overflow-hidden" style={{ minHeight: props.windowTop ? windowChrome().top : 0 }}>
    <PanelPaneTitle title={props.title} pick={props.pick}
      leftInset={props.windowTop ? props.overlayInsets?.left : 0}
      rightInset={props.windowTop ? props.overlayInsets?.right ?? windowChrome().right : 0} />
  </View>;
}

const dragHeight = () => Math.min(TITLE_BAND_HEIGHT, windowChrome().top);

export function PanelTitleDragMargins(props: { width: number }) {
  const style = () => ({ width: props.width, height: dragHeight() });
  return <If when={dragHeight() > 0}>
    <View testID="panel-title-drag" class="absolute left-0 top-0" desktop={{ windowDrag: true }} style={style()} />
    <View class="absolute right-0 top-0" desktop={{ windowDrag: true }} style={style()} />
  </If>;
}

export function PanelTitleBand(props: { glass?: boolean; rightVisible?: boolean; drag?: boolean; rail?: number; pageLeft?: number; left: JSX.Element; right: JSX.Element }) {
  const width = signal(0);
  const leftWidth = signal(0);
  const rightWidth = signal(0);
  const layout = computed(() => bandLayout(windowChrome(), width(), { left: leftWidth(), right: rightWidth() }, bandWorkspace()?.edge() ?? 0));
  const left = () => foldPosition(windowChrome(), props.rail ?? 0, leftWidth());
  effect(() => {
    const workspace = bandWorkspace();
    if (!workspace) return;
    const leftInset = Math.max(0, left() + leftWidth() - (props.rail ?? 0));
    const rightInset = layout().right + rightWidth();
    // The main pane ends at the workspace edge, even mid-transition.
    workspace.onMainInsets?.(leftInset + BAND_EDGE_GAP, rightInset - workspace.edge() + BAND_EDGE_GAP);
    if (workspace.open() && !workspace.edge()) workspace.onOverlayInsets?.(leftInset, rightInset);
  });
  const height = () => platform.os === "macos" && windowChrome().top > 0
    ? dragHeight() : TITLE_BAND_HEIGHT;
  return <If when={bandInset() > 0}>
    <View testID="panel-title-controls" class="absolute inset-x-0 top-0"
      style={{ height: height(), zIndex: 1, pointerEvents: "box-none" }}
      onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <If when={props.drag !== false && layout().draggable}>
        <View testID="panel-title-drag" class="absolute top-0" desktop={{ windowDrag: true }}
          style={{ height: dragHeight(), left: inlineBrand() ? props.rail : 0, right: layout().right }} />
      </If>
      <If when={bandTitle()}>
        {(title) => <View class="absolute top-0 overflow-hidden pointer-events-none"
          style={{ left: Math.max(props.pageLeft ?? 0, left() + leftWidth()), right: layout().right + rightWidth() }}>
          <PanelPaneTitle title={title()} level={1} />
        </View>}
      </If>
      <View class="absolute bottom-0 left-0 top-0 flex-row items-center"
        onLayout={({ bounds }) => leftWidth.set(bounds.size.width)}
        style={{ left: left(), pointerEvents: "box-none", zIndex: layout().leftOnTop ? 1 : undefined }}>
        {props.left}
      </View>
      <View class="absolute bottom-0 right-0 top-0 flex-row items-center"
        onLayout={({ bounds }) => rightWidth.set(bounds.size.width)}
        style={{ right: layout().right, pointerEvents: "box-none" }}>
        <If when={props.rightVisible !== false}>
          <GlassGroup {...glassOptions} enabled={!!props.glass} fallbackColor={null} class="rounded-full"
            testID={props.glass ? "chat-glass-right" : undefined}>
            {props.right}
          </GlassGroup>
        </If>
      </View>
    </View>
  </If>;
}

export function bleedTopInset(): number {
  return Math.max(bandInset(), windowChrome().top);
}

export function PanelBleed(props: { enabled?: boolean; children: JSX.Element }) {
  return <View class="min-h-0 min-w-0 flex-1" style={{ marginTop: props.enabled === false ? 0 : -bandInset() }}>{props.children}</View>;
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
