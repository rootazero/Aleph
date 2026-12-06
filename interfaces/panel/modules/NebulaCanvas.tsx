import { Canvas, type GestureResponderEvent, signal, Text, View } from "nsh";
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
  pickOnRelease,
  projectScene,
  suppressPick,
  zoomAt,
  type Camera,
  type DragState,
  type Point,
  type ProjectedPoint,
  type Scene,
} from "./nebulaViewport";

const EDGE_DENSITY = [160, 320, 640] as const;
const COMMUNITY_COLORS = ["#93c5fd", "#86efac", "#c4b5fd", "#fda4af", "#67e8f9", "#fdba74"];

export function NebulaCanvas(props: {
  scene: Scene;
  windowKey?: string;
  selected: () => number;
  onSelect: (index: number) => void;
  labels?: () => readonly string[];
  focusRequest?: () => { index: number; revision: number } | null;
  density: () => number;
}) {
  const camera = signal<Camera>({ scale: 1, x: 0, y: 0, yaw: 0, pitch: 0 });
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
    const { yaw, pitch } = camera();
    camera.set(fitCamera(props.scene.points, width, height, reset ? 0 : yaw, reset ? 0 : pitch));
  }

  function focus(index: number) {
    const { width, height } = frame;
    const point = props.scene.points[index];
    if (!point || width <= 0 || height <= 0) return false;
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
    if (fittedScene !== props.scene) cancelGesture();
    fittedScene = props.scene;
    fittedWindow = props.windowKey;
    frame = { width, height };
  }

  function grant(event: GestureResponderEvent) {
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
    if (index >= 0) props.onSelect(index);
    return true;
  }

  function zoom(factor: number, anchor?: Point) {
    const { width, height } = frame;
    camera.set(zoomAt(camera(), anchor ?? [width / 2, height / 2], factor));
  }

  return (
    <View class="flex-1 min-h-0 gap-1">
      <View class="flex-1 min-h-0" focusable captureKeys={["plus", "=", "-", "0", "shift+1", "Enter"]}
        onKeyDown={(event) => {
          if (event.key === "+" || event.key === "=") zoom(1.25);
          if (event.key === "-") zoom(1 / 1.25);
          if (event.key === "0") fit(true);
          if (event.key === "!" || event.key === "1" && event.modifiers.shift) fit();
          if (event.key === "Enter") focus(props.selected());
        }}>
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
        }}
        onMouseLeave={() => { mousePointer = null; }}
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
          const points = projectScene(props.scene.points, orientation);
          drawn = points;
          cx.fillStyle = "#10182a";
          cx.fillRect(0, 0, width, height);
          for (const edge of drawSlots(props.scene.edges, selected, EDGE_DENSITY[props.density()])) {
            const clipped = clipEdge(points, edge, width, height);
            if (!clipped) continue;
            drawSegment(cx, clipped[0], clipped[1], edge.kind, selected === edge.from || selected === edge.to, edge.surprising);
          }
          const labels = props.labels?.() ?? [];
          const order = points.map((_, index) => index).sort((a, b) => points[a].depth - points[b].depth);
          for (const index of order) {
            const point = points[index];
            if (!isVisible(point, width, height)) continue;
            const { x, y } = point;
            const emphasized = index === selected;
            const community = props.scene.communities?.[index] ?? 0;
            cx.fillStyle = emphasized ? "#fbbf24" : COMMUNITY_COLORS[community % COMMUNITY_COLORS.length];
            const radius = emphasized ? 6 : 3;
            cx.beginPath();
            cx.arc(x, y, radius, 0, Math.PI * 2);
            cx.fill();
            if (props.scene.bridges?.[index]) {
              cx.strokeStyle = "#f9a8d4";
              cx.beginPath();
              cx.arc(x, y, radius + 2, 0, Math.PI * 2);
              cx.stroke();
            }
            const label = labels[index];
            if (label && (emphasized || orientation.scale > 1.4)) {
              cx.fillStyle = "#dbeafe";
              cx.font = "11px sans-serif";
              cx.fillText(label, x + 8, y - 6);
            }
          }
        }}
      />
      </View>
      <View class="flex-row gap-1">
        <Button accessibilityLabel="Zoom out" onPress={() => zoom(1 / 1.25)}><Text>−</Text></Button>
        <Button accessibilityLabel="Zoom in" onPress={() => zoom(1.25)}><Text>+</Text></Button>
        <Button accessibilityLabel="Fit graph" onPress={() => fit()}><Text>Fit graph</Text></Button>
        <Button onPress={() => fit(true)}><Text>Reset view</Text></Button>
      </View>
    </View>
  );
}
