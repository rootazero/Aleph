import { View } from "nsh";

const SPRITE = [
  "    +++    ",
  " + +%%%+ + ",
  " ++%%%%%++ ",
  "+%%%%#%%%%+",
  "+%o%%#%%o%+",
  "+%%%%#%%%%+",
  " +%%ooo%%+ ",
  "  +%%%%%+  ",
  "  ++ + ++  ",
  "  ++   ++  ",
];

export function PixelCompanion(props: { working: boolean; complete: boolean }) {
  const color = (pixel: string) => {
    switch (pixel) {
      case "+": return "bg-muted-foreground";
      case "%": return "bg-primary";
      case "#": return props.complete ? "bg-foreground" : "bg-primary/40";
      case "o": return props.working ? "bg-foreground" : "bg-background";
      default: return "";
    }
  };
  return (
    <View testID="chat-pixel-companion" accessibilityElementsHidden style={{ pointerEvents: "none" }} class="self-center shrink-0 p-0.5">
      {SPRITE.map((row) => <View class="flex-row">
        {Array.from(row, (pixel) => <View class={`h-0.5 w-0.5 ${color(pixel)}`} />)}
      </View>)}
    </View>
  );
}
