import {
  colorScheme, keyboardFrame, platform, reduceMotion, safeArea, Scroll, type ScrollRef, setColorScheme,
  signal, Text, View, windowSize,
} from "nsh";
import { Button, Input, Popover } from "nsh/base";
import { glassBackend, glassShadersAvailable, GlassButton, GlassGroup, GlassSurface } from "../index";

const modes = ["Frosted", "Clear", "Solid"] as const;
const scenes = ["Gallery", "Lens", "Bare"] as const;
const stripes = ["#2e55a4", "#148279", "#bf5335", "#6850a8", "#367899", "#293e66", "#aa365e"];
const names = ["Cobalt", "Jade", "Clay", "Iris", "Lake", "Dusk", "Berry"];
export function Gallery() {
  const mobile = platform.os === "android";
  const action = `min-h-11 min-w-11 ${mobile ? "px-1" : "px-3"} items-center justify-center rounded-full hover:bg-black/10 active:opacity-70 focus-visible:border-2 focus-visible:border-blue-500`;
  let scroll: ScrollRef | undefined;
  const mode = signal(0);
  const scene = signal(0);
  const count = signal(0);
  const dark = () => colorScheme() === "dark";
  const reduced = signal(false);
  const motion = () => !(reduceMotion() || reduced());
  const lake = signal(false);
  const menu = signal(false);
  const fg = () => dark() ? "#ffffff" : "#0a1628";
  const bg = () => dark() ? "#141923" : "#fafbff";
  const button = () => ({ color: fg(), fontWeight: "600" as const });
  const selected = () => dark() ? "#344d73" : "#ccdefa";
  const offset = signal(0);
  const surface = {
    get reducedMotion() { return !motion(); },
    get backdropVersion() { return offset(); },
    get enabled() { return modes[mode()] !== "Solid" && scene() === 0; },
    get glassTone() { return dark() ? "dark" as const : "light" as const; },
    get glassVariant() { return mode() === 1 ? "clear" as const : "frosted" as const; },
    get fallbackColor() { return bg(); },
  };
  const status = () => glassBackend(platform.os, modes[mode()] !== "Solid" && scene() !== 2, glassShadersAvailable(), platform.version);
  const top = () => safeArea().top + 10;
  const bottom = () => Math.max(safeArea().bottom, keyboardFrame().height) + 12;
  const insets = (gap: number) => ({ left: safeArea().left + gap, right: safeArea().right + gap });
  // The editor stays mounted even when a landscape keyboard leaves room for just one row.
  const room = () => windowSize().height - top() - bottom();
  const header = 96;
  const tray = 52 + 12 + 48;
  const lensHeight = 96;
  const lensTop = () => mobile && scene() === 0 ? Math.min(142, room() - tray - 12 - lensHeight) : 142;
  // Keep the same stripes and scroll offset for bare, single and grouped captures.
  return <View testID="gallery" class="flex-1" style={{ backgroundColor: bg() }}>
    <Scroll onScroll={platform.os === "linux" ? e => offset.set(e.offset.y) : undefined} ref={node => { scroll = node; }} testID="bands" class="flex-1">
      <View style={{ paddingTop: top() + 90, paddingBottom: 130 }}>
        {Array.from({ length: 84 }, (_, i) =>
          <View class="justify-center px-6" style={{ height: [32, 24, 42, 28, 34][i % 5], backgroundColor: stripes[i % 7] }}>
            <Text class="text-sm font-medium text-white">{names[i % 7]}  ·  {String(i + 1).padStart(2, "0")}</Text>
          </View>)}
        <View class="p-6 gap-4">
          <Text class="text-xl font-semibold" style={{ color: fg() }}>At the lake</Text>
          {Array.from({ length: 8 }, (_, i) => <Text style={{ color: fg() }}>
            {i + 1}  ·  The path curves around the hill. On the water the first light moves through the reeds.
            Beyond the bridge a small boat turns toward the shore.
          </Text>)}
        </View>
      </View>
    </Scroll>
    <View class="absolute flex-col items-center" style={{ ...insets(12), top: top(), display: mobile && room() < header + 48 ? "none" : undefined }}>
      <GlassGroup {...surface} class="rounded-full px-1">
        <Button testID="material" accessibilityLabel="Change material" class={action}
          onPress={() => mode.set((mode() + 1) % modes.length)}><Text style={button()}>{modes[mode()]}</Text></Button>
        <Button testID="tone" class={action} onPress={() => setColorScheme(dark() ? "light" : "dark")}><Text style={button()}>{dark() ? "Light" : "Dark"}</Text></Button>
        <Button testID="motion" disabled={reduceMotion()} class={action} onPress={() => reduced.set(!reduced())}><Text style={button()}>{motion() ? "Motion" : "Still"}</Text></Button>
        <Button testID="scene" class={action} onPress={() => scene.set((scene() + 1) % scenes.length)}><Text style={button()}>{scenes[scene()]}</Text></Button>
      </GlassGroup>
      <Text testID="route" class="mt-2 rounded-full px-3 py-1 text-xs" style={{ color: fg(), backgroundColor: bg() }}>
        {platform.os}  ·  {status() === "solid" ? "Solid" : status() + " requested"}
      </Text>
    </View>
    <If when={scene() !== 2 && (!mobile || scene() === 1 || lensTop() >= header)}>
      <GlassSurface testID="lens" {...surface} enabled={modes[mode()] !== "Solid"} glassRadius={24} class="absolute justify-center px-5"
        style={{ ...insets(24), top: top() + lensTop(), height: lensHeight, borderRadius: 24, pointerEvents: "none" }}>
        <Text class="text-xl font-semibold" style={{ color: fg() }}>Count {count()}</Text>
        <Text class="text-sm" style={{ color: fg() }}>Liquid Glass</Text>
      </GlassSurface>
    </If>
    <View class="absolute gap-3" style={{ ...insets(16), bottom: bottom(), display: scene() === 0 ? undefined : "none" }}>
      <View class="flex-row items-center justify-between" style={{ display: mobile && room() < header + tray ? "none" : undefined }}>
        <GlassGroup {...surface} class="rounded-full p-1">
          <Button testID="hill" selected={!lake()} selectedStyle={{ backgroundColor: selected() }} class={action}
            onPress={() => lake.set(false)}><Text style={button()}>Hill</Text></Button>
          <Button testID="lake" selected={lake()} selectedStyle={{ backgroundColor: selected() }} class={action}
            onPress={() => lake.set(true)}><Text style={button()}>Lake</Text></Button>
        </GlassGroup>
        <GlassGroup {...surface} class="rounded-full p-1">
          <Button testID="disabled" disabled class={action}><Text style={{ color: fg() }}>Off</Text></Button>
          <Button testID="reset" class={action} onPress={() => count.set(0)}><Text style={button()}>Reset</Text></Button>
          <Popover open={menu()} placement="top" align="end" offset={8} onOpenChange={e => menu.set(e.open)}
            trigger={<Button testID="menu" class={action} accessibilityLabel="Open menu"><Text style={button()}>•••</Text></Button>}>
            <GlassSurface {...surface} glassRadius={20} class="p-2" style={{ borderRadius: 20 }}>
              <Text class="px-3 py-2 font-semibold" style={{ color: fg() }}>{lake() ? "Lake" : "Hill"} route</Text>
              <Button testID="close" class={action} onPress={() => menu.set(false)}><Text style={button()}>Close</Text></Button>
            </GlassSurface>
          </Popover>
        </GlassGroup>
      </View>
      <View class="flex-row items-center gap-2">
        <GlassButton testID="count" {...surface} accessibilityLabel="Add one" class={action}
          onPress={() => count.set(count() + 1)}><Text class="text-xl" style={{ color: fg() }}>+</Text></GlassButton>
        <GlassSurface {...surface} class="flex-1 h-12 justify-center rounded-full px-4">
          <Input testID="editor" accessibilityLabel="Note" placeholder="Write a note"
            style={{ color: fg(), placeholderColor: fg() }} />
        </GlassSurface>
        <GlassButton testID="top" {...surface} accessibilityLabel="Read from start" class={action}
          onPress={() => scroll?.scrollTo({ y: 0, animated: motion() })}><Text style={button()}>↑</Text></GlassButton>
        <GlassButton testID="bottom" {...surface} accessibilityLabel="Go to end" class={action}
          onPress={() => scroll?.scrollToEnd({ animated: motion() })}><Text style={button()}>↓</Text></GlassButton>
      </View>
    </View>
  </View>;
}
