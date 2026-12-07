import { Canvas, type GestureResponderEvent, type KeyEvent, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

import {
  beginDrag,
  clipEdge,
  drawSegment,
  drawSlots,
  fitCamera,
  isVisible,
  moveDrag,
  panBy,
  pickedNode,
  pickOnRelease,
  projectScene,
  relationBudget,
  suppressPick,
  zoomAt,
  type Camera,
  type DragState,
  type Edge,
  type Point,
  type ProjectedPoint,
  type Scene,
} from "./nebulaViewport";

const COMMUNITY_COLORS = ["#93c5fd", "#86efac", "#c4b5fd", "#fda4af", "#67e8f9", "#fdba74"];
const ZOOM = 1.25;
const CONTROLS = "rounded-(--radius) border border-border bg-background px-2 py-1";

export function NebulaCanvas(props: {
  scene: Scene;
  windowKey?: string;
  selected: () => number;
  onSelect: (index: number) => void;
  onClear: () => void;
  labels?: () => readonly string[];
  prominence: () => readonly number[];
  focusRequest?: () => { index: number; revision: number } | null;
  density: () => number;
  hasOverlay: () => boolean;
}) {
  const camera = signal<Camera>({ scale: 1, x: 0, y: 0, yaw: 0, pitch: 0 });
  const hover = signal(-1);
  let slots: { scene: Scene; selected: number; budget: number; edges: Edge[] } | undefined;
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
    const { width, height } = frame;
    const point = props.scene.points[index];
    if (!point || width <= 0 || height <= 0) return false;
    hover.set(-1);
    const next = { ...camera(), scale: Math.max(camera().scale, 1), x: 0, y: 0 };
    const [projected] = projectScene([point], next);
    camera.set({ ...next, x: width / 2 - projected.x, y: height / 2 - projected.y });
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
      cancelGesture();
      hover.set(-1);
    }
    fittedScene = props.scene;
    fittedWindow = props.windowKey;
    frame = { width, height };
  }

  function grant(event: GestureResponderEvent) {
    hover.set(-1);
    drag = beginDrag(event.locationX, event.locationY);
    if (event.touches.length > 1) drag = suppressPick(drag);
    return true;
  }

  function cancelGesture() {
    drag = null;
    pinch = null;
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

  function onKeyDown(event: KeyEvent) {
    if (event.modifiers.control || event.modifiers.alt || event.modifiers.platform) return;
    const { key } = event;
    if (key === "+" || key === "=") zoom(ZOOM);
    if (key === "-" || key === "−") zoom(1 / ZOOM);
    if (key === "0") fit(true);
    if (event.modifiers.shift && (key === "1" || key === "!")) fit();
    if (event.modifiers.shift && (key === "2" || key === "@")) focus(props.selected());
    if (key === "Escape") {
      hover.set(-1);
      props.onClear();
    }
  }

  return (
    <View class="relative flex-1 min-h-0 overflow-hidden rounded-(--radius)">
      <View class="flex-1 min-h-0" focusable accessibilityLabel="Graph viewport"
        captureKeys={["plus", "=", "-", "0", "shift+1", "shift+2", "Escape"]} onKeyDown={onKeyDown}>
      <Canvas
        class="flex-1 min-h-0"
        accessibilityLabel="Memory graph"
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
          const unit = event.deltaMode === "lines" ? 16 : 1;
          if (event.delta.y) zoom(Math.exp(-event.delta.y * unit * 0.01), [event.position.x, event.position.y]);
          if (event.delta.x) camera.set(panBy(camera(), -event.delta.x * unit, 0));
        }}
        onPinch={(event) => {
          if (pinch || event.delta <= -1) return;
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
          const orientation = camera();
          const scene = props.scene;
          const points = projectScene(scene.points, orientation);
          drawn = points;
          const budget = relationBudget(props.density(), scene.edges.length);
          if (slots?.scene !== scene || slots.selected !== selected || slots.budget !== budget) {
            slots = { scene, selected, budget, edges: drawSlots(scene.edges, selected, budget) };
          }
          cx.fillStyle = "#080818";
          cx.fillRect(0, 0, width, height);
          for (const edge of slots.edges) {
            const clipped = clipEdge(points, edge, width, height);
            if (!clipped) continue;
            const incident = selected === edge.from || selected === edge.to;
            cx.globalAlpha = incident || edge.surprising ? 1 : 0.45 + 0.55 * (edge.confidence ?? 0.65);
            drawSegment(cx, clipped[0], clipped[1], edge.kind, incident, edge.surprising);
          }
          const labels = props.labels?.() ?? [];
          const prominence = props.prominence();
          const hovered = hover();
          const order = points.map((_, index) => index).sort((a, b) => points[a].depth - points[b].depth);
          for (const index of order) {
            const point = points[index];
            if (!isVisible(point, width, height)) continue;
            const { x, y } = point;
            const emphasized = index === selected;
            const community = scene.communities?.[index] ?? 0;
            const color = emphasized ? "#fbbf24" : COMMUNITY_COLORS[community % COMMUNITY_COLORS.length];
            const radius = emphasized ? 6 : 2 + (prominence[index] ?? 0.72);
            cx.fillStyle = color;
            if (emphasized || index === hovered) {
              cx.globalAlpha = 0.14;
              cx.beginPath();
              cx.arc(x, y, radius + 3, 0, Math.PI * 2);
              cx.fill();
            }
            cx.globalAlpha = 1;
            cx.beginPath();
            cx.arc(x, y, radius, 0, Math.PI * 2);
            cx.fill();
            if (scene.bridges?.[index]) {
              cx.strokeStyle = "#f9a8d4";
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
            if (point && name && isVisible(point, width, height)) {
              cx.fillText(name, Math.max(2, Math.min(point.x + 8, width - cx.measureText(name).width - 2)), Math.max(13, point.y - 6));
            }
          }
        }}
      />
      </View>
      <View class={`absolute bottom-2 left-2 flex-row flex-wrap items-center gap-1 ${props.hasOverlay() ? "right-[62%]" : "right-2"}`}>
        <Button class={CONTROLS} accessibilityLabel="Zoom out" onPress={() => zoom(1 / ZOOM)}><Text>−</Text></Button>
        <Button class={CONTROLS} accessibilityLabel="Zoom in" onPress={() => zoom(ZOOM)}><Text>+</Text></Button>
        <Button class={CONTROLS} accessibilityLabel="Fit graph" onPress={() => fit()}><Text>Fit graph</Text></Button>
        <Button class={CONTROLS} onPress={() => fit(true)}><Text>Reset view</Text></Button>
        <Button class={CONTROLS} disabled={props.selected() < 0} onPress={() => focus(props.selected())}><Text>Focus note</Text></Button>
      </View>
    </View>
  );
}
