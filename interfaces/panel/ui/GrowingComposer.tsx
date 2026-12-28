import { signal, View, type JSX, type TextStyle } from "nsh";
import { chatGlass, glassOptions, GlassSurface } from "./Glass";
import { chatColumnWidth } from "./chatColumn";

export function composerBounds(width: number, viewport: number, lineHeight: number, controls: number) {
  const column = chatColumnWidth(width);
  const minimumEditingWidth = 5 * lineHeight;
  const paddingAndGap = 40;
  return {
    width: column,
    maxTextHeight: Math.min(6 * lineHeight, viewport / 4),
    stacked: column < controls + paddingAndGap + minimumEditingWidth,
  };
}

export function GrowingComposer(props: {
  floating: boolean;
  grouped: boolean;
  stackActions: boolean;
  width: number;
  viewport: number;
  fontFactor: number;
  onDockHeight: (height: number) => void;
  children: JSX.Element;
  tools: JSX.Element;
  inlineClass: string;
  leading: JSX.Element;
  input: (style: () => TextStyle | undefined, measure: (height: number) => void) => JSX.Element;
  actions: JSX.Element;
}) {
  const textHeight = signal(0);
  const controls = signal(0);
  const lineHeight = () => 22 * props.fontFactor;
  const bounds = () => composerBounds(props.width, props.viewport, lineHeight(), controls());
  const inset = () => Math.round((props.width - bounds().width) / 2);
  const stacked = () => props.stackActions || bounds().stacked;
  const inputStyle = (): TextStyle | undefined => props.floating ? {
    lineHeight: 22, fontSize: 15,
    height: Math.min(Math.max(lineHeight(), textHeight()), bounds().maxTextHeight),
    minWidth: 0, ...(stacked() ? { width: "100%" } : { flexGrow: 1, flexBasis: 0 }),
  } : undefined;
  const glass = () => chatGlass(props.floating);
  return (
    <View testID="chat-dock" class={!props.floating ? "gap-2 shrink-0" : props.grouped ? "self-center shrink-0" : "absolute"}
      onLayout={({ bounds }) => props.onDockHeight(bounds.size.height)}
      style={props.floating ? { width: bounds().width, pointerEvents: "box-none",
        ...(!props.grouped && { left: inset(), bottom: 24 }) } : undefined}>
      {props.children}
      <If when={props.floating}>
        <View testID="chat-composer-tools" class="flex-row flex-wrap items-center"
          style={{ pointerEvents: "box-none", gap: 4, marginBottom: 8 }}>
          {props.tools}
        </View>
      </If>
      <GlassSurface {...glassOptions} glassRadius={20} enabled={glass()} fallbackColor={null}
        testID={glass() ? "chat-glass-input" : props.floating ? "chat-capsule" : undefined}
        class={props.floating ? `border border-border ${glass() ? "" : "bg-(--float) shadow-sm"} ${stacked() ? "items-end" : "flex-row items-center"}` : props.inlineClass}
        style={props.floating ? { borderRadius: 20, minHeight: 56, paddingLeft: 20, paddingRight: 8,
          paddingVertical: 8, gap: 8 } : undefined}>
        {props.leading}
        {props.input(inputStyle, textHeight.set)}
        <If when={props.floating} else={props.actions}>
          <View class="shrink-0 flex-row items-center gap-1 self-end" onLayout={({ bounds }) => controls.set(bounds.size.width)}>
            {props.actions}
          </View>
        </If>
      </GlassSurface>
    </View>
  );
}
