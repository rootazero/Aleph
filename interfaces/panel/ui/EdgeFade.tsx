import { View, type JSX } from "nsh";

export function EdgeFade(props: { edge: "top" | "bottom"; height: number; color: string }): JSX.Element {
  return <View class={`pointer-events-none absolute inset-x-0 ${props.edge === "top" ? "top-0" : "bottom-0"}`}
    accessibilityElementsHidden style={{
      height: props.height,
      backgroundImage: `linear-gradient(${props.edge === "top" ? 180 : 0}deg, ${props.color}, transparent)`,
    }} />;
}
