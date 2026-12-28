import { Canvas, Path2D, token, View } from "nsh";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";

const TAU = Math.PI * 2;
const SEND = "M16.72 8.97 Q18 6.35 19.28 8.97 L26.98 24.73 C27.75 26.34 26.43 27.45 24.98 26.72 L18.82 23.58 Q18 23.18 17.18 23.58 L11.02 26.72 C9.57 27.45 8.25 26.34 9.02 24.73 Z";

export function SendArrow() {
  return <Canvas testID="chat-send-arrow" class="size-9 shrink-0" accessibilityElementsHidden
    draw={(cx, { width, height }) => {
      cx.clearRect(0, 0, width, height);
      cx.save();
      cx.scale(width / 36, height / 36);
      const circle = new Path2D();
      circle.arc(18, 18, 18, 0, TAU);
      cx.fillStyle = token("foreground");
      cx.fill(circle);
      cx.fillStyle = token("background");
      cx.fill(new Path2D(SEND));
      cx.restore();
    }} />;
}

export function VoiceIcon(props: { reducedMotion: boolean; state: "idle" | "recording" | "busy"; size: number }) {
  return <View testID="chat-voice-mic" class="shrink-0 items-center justify-center" accessibilityElementsHidden
    style={{ width: props.size, height: props.size }}>
    <If when={props.state === "busy"} else={
      <WorkbenchIcon name="voice" color={props.state === "recording" ? "destructive" : "foreground"} />
    }>
      <Canvas class={props.reducedMotion ? "size-4" : "size-4 animate-spin"} style={{ animationDuration: 960 }}
        accessibilityElementsHidden draw={(cx, { width, height }) => {
          cx.clearRect(0, 0, width, height);
          cx.strokeStyle = token("primary");
          cx.lineWidth = 1.5;
          cx.lineCap = "round";
          cx.beginPath();
          cx.arc(width / 2, height / 2, 6, 0, TAU * 0.72);
          cx.stroke();
        }} />
    </If>
  </View>;
}
