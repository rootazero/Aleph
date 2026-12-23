import type { Translator } from "../i18n";
import { Canvas, cleanup, effect, keymap, lifecycle, reduceMotion, type GestureResponderEvent, signal, Text, View } from "nsh";
import { PanelAction } from "../ui";

import {
  beginDrag,
  createViewportFrame,
  drawEdges,
  fitCamera,
  focusCamera,
  moveDrag,
  panBy,
  pickedNode,
  pickOnRelease,
  relationBudget,
  sceneCameraDistance,
  suppressPick,
  zoomAt,
  type Camera,
  type DragState,
  type Point,
  type ProjectedPoint,
  type Scene,
} from "./nebulaViewport";

const COMMUNITY_COLORS = ["#93c5fd", "#86efac", "#c4b5fd", "#fda4af", "#67e8f9", "#fdba74"];
const ZOOM = 1.25;
const AMBIENT_TICK_MS = 250;
const AMBIENT_CYCLE_TICKS = 24;
const INTERACTION_SETTLE_MS = 200;
// The view controls float over the canvas, so they need their own fill.
const CONTROLS = "bg-background";

export function NebulaCanvas(props: { t: Translator;
  scene: Scene;
  windowKey?: string;
  selected: () => number;
  onSelect: (index: number) => void;
  onClear: () => void;
  labels?: () => readonly string[];
  prominence: () => readonly number[];
  focusRequest?: () => { index: number; revision: number } | null;
  density: () => number;
  visible: () => boolean;
  hasOverlay: () => boolean;
}) {
  const camera = signal<Camera>({ scale: 1, x: 0, y: 0, yaw: 0, pitch: 0 });
  const hover = signal(-1);
  const motionPhase = signal(0);
  const interacting = signal(false);
  let settleTimer: ReturnType<typeof setTimeout> | undefined;
  const viewportFrame = createViewportFrame();
  let frame = { width: 0, height: 0 };
  let fittedScene: Scene | undefined;
  let fittedWindow: string | undefined;
  let drag: DragState | null = null;
  let pinch: { center: Point; distance: number } | null = null;
  let mousePointer: Point | null = null;
  let mouseShift = false;
  let drawn: ProjectedPoint[] = [];
  let lastFocusRevision: number | null = null;

  function fit(reset = false) {
    const { width, height } = frame;
    hover.set(-1);
    const { yaw, pitch } = camera();
    camera.set(fitCamera(props.scene.points, width, height, reset ? 0 : yaw, reset ? 0 : pitch));
  }

  function focus(index: number) {
    const next = focusCamera(props.scene, index, frame.width, frame.height, camera());
    if (!next) return false;
    hover.set(-1);
    camera.set(next);
    return true;
  }

  function setFrame(width: number, height: number) {
    if (width <= 0 || height <= 0) return;
    const windowChanged = props.windowKey === undefined ? fittedScene !== props.scene : fittedWindow !== props.windowKey;
    if (windowChanged) {
      camera.set(fitCamera(props.scene.points, width, height));
    } else if (width !== frame.width || height !== frame.height) {
      camera.set(panBy(camera(), (width - frame.width) / 2, (height - frame.height) / 2));
    }
    if (fittedScene !== props.scene) {
      if (!windowChanged) {
        const distance = sceneCameraDistance(props.scene.points);
        if (distance > (camera().distance ?? 0)) camera.update((current) => ({ ...current, distance }));
      }
      cancelGesture();
      hover.set(-1);
    }
    fittedScene = props.scene;
    fittedWindow = props.windowKey;
    frame = { width, height };
  }

  function pauseMotion(settle: boolean) {
    clearTimeout(settleTimer);
    interacting.set(true);
    if (settle) {
      settleTimer = setTimeout(() => {
        settleTimer = undefined;
        interacting.set(drag !== null);
      }, INTERACTION_SETTLE_MS);
    }
  }

  function grant(event: GestureResponderEvent) {
    pauseMotion(false);
    hover.set(-1);
    drag = beginDrag(event.locationX, event.locationY);
    if (event.touches.length > 1) drag = suppressPick(drag);
    return true;
  }

  function cancelGesture() {
    drag = null;
    pinch = null;
    clearTimeout(settleTimer);
    settleTimer = undefined;
    interacting.set(false);
  }

  function startFinger(event: GestureResponderEvent) {
    if (drag && event.touches.length > 1) drag = suppressPick(drag);
  }

  function move(event: GestureResponderEvent) {
    if (!drag) return;
    const [first, second] = event.touches;
    if (first && second) {
      const center: Point = [(first.locationX + second.locationX) / 2, (first.locationY + second.locationY) / 2];
      const distance = Math.hypot(first.locationX - second.locationX, first.locationY - second.locationY);
      if (pinch && pinch.distance > 0 && distance > 0) {
        const scaled = zoomAt(camera(), pinch.center, distance / pinch.distance);
        camera.set(panBy(scaled, center[0] - pinch.center[0], center[1] - pinch.center[1]));
      }
      pinch = { center, distance };
      drag = suppressPick(drag);
      return;
    }
    if (pinch) {
      pinch = null;
      drag = suppressPick(beginDrag(event.locationX, event.locationY));
      return;
    }
    const moved = moveDrag(drag, event.locationX, event.locationY);
    drag = moved.drag;
    if (!drag.moved) return;
    const [dx, dy] = moved.delta;
    // The Web responder wrapper omits modifiers. Mouse moves still carry them.
    if (event.modifiers?.shift ?? (event.pointerType === "mouse" && mouseShift)) {
      camera.set(panBy(camera(), dx, dy));
    } else {
      camera.update((current) => ({ ...current, yaw: current.yaw + dx * 0.009,
        pitch: Math.max(-Math.PI / 2, Math.min(Math.PI / 2, current.pitch + dy * 0.009)) }));
    }
  }

  function release(event: GestureResponderEvent) {
    if (!drag) return true;
    const { width, height } = frame;
    const index = pickOnRelease(drag, drawn, event.locationX, event.locationY, width, height, props.selected());
    cancelGesture();
    pauseMotion(true);
    if (index === null) return true;
    if (index >= 0) props.onSelect(index);
    else props.onClear();
    return true;
  }

  function zoom(factor: number, anchor?: Point) {
    hover.set(-1);
    const { width, height } = frame;
    camera.set(zoomAt(camera(), anchor ?? [width / 2, height / 2], factor));
  }

  effect(() => {
    if (!props.visible()) return;
    cleanup(keymap.bind({
      plus: () => zoom(ZOOM),
      "shift+plus": () => zoom(ZOOM),
      minus: () => zoom(1 / ZOOM),
      "0": () => fit(true),
      "shift+1": () => fit(),
      "shift+2": () => focus(props.selected()),
      escape: () => {
        hover.set(-1);
        props.onClear();
      },
    }, { when: "notEditing", repeat: true }));
  });

  effect(() => {
    if (props.visible() && lifecycle() === "active") return;
    cancelGesture();
    mousePointer = null;
    mouseShift = false;
    hover.set(-1);
  });
  effect(() => {
    if (reduceMotion()) {
      motionPhase.set(0);
      return;
    }
    if (!props.visible() || lifecycle() !== "active" || interacting() || !props.scene.points.length) return;
    const timer = setInterval(() => motionPhase.update((tick) => (tick + 1) % AMBIENT_CYCLE_TICKS), AMBIENT_TICK_MS);
    cleanup(() => clearInterval(timer));
  });
  cleanup(() => clearTimeout(settleTimer));

  return (
    <View class="relative flex-1 min-h-0 overflow-hidden rounded-(--radius)">
      <View class="flex-1 min-h-0" focusable accessibilityLabel={props.t("memory.panel.viewport")}>
      <Canvas
        class="flex-1 min-h-0"
        accessibilityLabel={props.t("memory.panel.graph")}
        onStartShouldSetResponder={() => true}
        onResponderGrant={grant}
        onResponderStart={startFinger}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={cancelGesture}
        onMouseMove={(event) => {
          mouseShift = event.modifiers.shift;
          const point: Point = [event.position.x, event.position.y];
          if (event.pressedButton === "middle" && mousePointer) {
            pauseMotion(true);
            camera.set(panBy(camera(), point[0] - mousePointer[0], point[1] - mousePointer[1]));
          }
          mousePointer = point;
          if (!drag && !event.pressedButton) {
            const index = pickedNode(drawn, point[0], point[1], frame.width, frame.height, props.selected());
            if (hover() !== index) hover.set(index);
          }
        }}
        onMouseLeave={() => { mousePointer = null; hover.set(-1); }}
        onWheel={(event) => {
          if (event.delta.x || event.delta.y) pauseMotion(true);
          const unit = event.deltaMode === "lines" ? 16 : 1;
          if (event.delta.y) zoom(Math.exp(-event.delta.y * unit * 0.01), [event.position.x, event.position.y]);
          if (event.delta.x) camera.set(panBy(camera(), -event.delta.x * unit, 0));
        }}
        onPinch={(event) => {
          if (pinch || event.delta <= -1) return;
          pauseMotion(true);
          if (drag) drag = suppressPick(drag);
          zoom(1 + event.delta, [event.position.x, event.position.y]);
        }}
        draw={(cx, { width, height }) => {
          if (width <= 0 || height <= 0) return;
          setFrame(width, height);
          const selected = props.selected();
          const request = props.focusRequest?.() ?? null;
          if (request && request.revision !== lastFocusRevision && focus(request.index)) {
            lastFocusRevision = request.revision;
          }
          const scene = props.scene;
          const budget = relationBudget(props.density(), scene.edges.length);
          const { points, order, neighbors, edges } = viewportFrame(scene, camera(), width, height, selected, budget);
          drawn = points;
          cx.fillStyle = "#080818";
          cx.fillRect(0, 0, width, height);
          drawEdges(cx, edges);
          const labels = props.labels?.() ?? [];
          const prominence = props.prominence();
          const hovered = hover();
          const twinkle = 0.89 + 0.11 * Math.cos((motionPhase() / AMBIENT_CYCLE_TICKS) * Math.PI * 2);
          for (const index of order) {
            const { x, y } = points[index];
            const emphasized = index === selected;
            const community = scene.communities?.[index] ?? 0;
            const weight = prominence[index] ?? 0.72;
            const radius = emphasized ? 6 : 2 + weight + (neighbors.has(index) ? 0.75 : 0);
            cx.fillStyle = emphasized ? "#fbbf24" : COMMUNITY_COLORS[community % COMMUNITY_COLORS.length];
            cx.globalAlpha = !emphasized && index !== hovered && index % 16 === 0 ? twinkle : 1;
            cx.beginPath();
            cx.arc(x, y, radius, 0, Math.PI * 2);
            cx.fill();
            if (emphasized || index === hovered || scene.bridges?.[index]) {
              cx.globalAlpha = 1;
              cx.strokeStyle = scene.bridges?.[index] ? "#f9a8d4" : "#dbeafe";
              cx.beginPath();
              cx.arc(x, y, radius + 2, 0, Math.PI * 2);
              cx.stroke();
            }
          }
          cx.globalAlpha = 1;
          cx.font = "11px sans-serif";
          cx.fillStyle = "#dbeafe";
          for (const index of hovered === selected ? [selected] : [selected, hovered]) {
            const point = points[index];
            const name = labels[index];
            if (point && name && order.includes(index)) {
              cx.fillText(name, Math.max(2, Math.min(point.x + 8, width - cx.measureText(name).width - 2)), Math.max(13, point.y - 6));
            }
          }
        }}
      />
      </View>
      <View class={`absolute bottom-2 left-2 flex-row flex-wrap items-center gap-1 ${props.hasOverlay() ? "right-[62%]" : "right-2"}`}>
        <PanelAction icon class={CONTROLS} accessibilityLabel={props.t("memory.panel.zoom_out")} onPress={() => zoom(1 / ZOOM)}>
          <Text class="text-sm text-foreground">−</Text>
        </PanelAction>
        <PanelAction icon class={CONTROLS} accessibilityLabel={props.t("memory.panel.zoom_in")} onPress={() => zoom(ZOOM)}>
          <Text class="text-sm text-foreground">+</Text>
        </PanelAction>
        <PanelAction class={CONTROLS} label={props.t("memory.panel.fit")} onPress={() => fit()} />
        <PanelAction class={CONTROLS} label={props.t("memory.panel.reset")} onPress={() => fit(true)} />
        <PanelAction class={CONTROLS} label={props.t("memory.panel.focus")} disabled={props.selected() < 0} onPress={() => focus(props.selected())} />
      </View>
    </View>
  );
}
