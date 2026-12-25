import { colorScheme, mount, platform, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Window } from "nsh/desktop";
import { GlassButton, GlassGroup, GlassSurface } from "../index";

function Gallery() {
  const count = signal(0);
  const supported = platform.os === "macos";
  const enabled = signal(supported);
  const dark = () => colorScheme() === "dark";
  const foreground = () => dark() ? "#f8f9ff" : "#121d32";
  return <View class="flex-1" style={{ backgroundColor: dark() ? "#161921" : "#f3f5f7" }}>
    <Scroll class="flex-1">
      <View class="gap-4 px-8 pt-24 pb-36">
        <Text class="text-3xl font-semibold" style={{ color: foreground() }}>Liquid Glass</Text>
        <Text style={{ color: foreground() }}>Scroll the colours behind the controls</Text>
        {["#335ab8", "#04877f", "#bd6046", "#6652a2", "#337195", "#283e68"].map((backgroundColor, i) =>
          <View class="h-36 justify-end rounded-3xl p-6" style={{ backgroundColor }}>
            <Text class="text-xl font-semibold text-white">{["Cobalt", "Jade", "Clay", "Iris", "Lake", "Dusk"][i]}</Text>
          </View>)}
      </View>
    </Scroll>
    <GlassGroup enabled={enabled()} class="absolute top-5 right-8 rounded-full p-1">
      <Button testID="material" disabled={!supported} class="px-4 py-2 rounded-full hover:bg-black/10"
        onPress={() => enabled.set(!enabled())}><Text style={{ color: foreground() }}>{enabled() ? "Glass" : "Solid"}</Text></Button>
      <Button testID="reset" class="px-4 py-2 rounded-full hover:bg-black/10"
        onPress={() => count.set(0)}><Text style={{ color: foreground() }}>Reset</Text></Button>
    </GlassGroup>
    <View class="absolute bottom-6 left-8 right-8 flex-row items-center gap-3">
      <GlassButton testID="count" enabled={enabled()} accessibilityLabel="Add one" class="size-12 rounded-full items-center justify-center"
        onPress={() => count.set(count() + 1)}><Text class="text-2xl" style={{ color: foreground() }}>+</Text></GlassButton>
      <GlassSurface class="flex-1 rounded-full px-6 h-12 justify-center" enabled={enabled()}>
        <Text class="font-semibold" style={{ color: foreground() }}>Count {count()}</Text>
      </GlassSurface>
      <GlassButton testID="disabled" enabled={enabled()} disabled class="rounded-full h-12 justify-center px-5 opacity-60">
        <Text style={{ color: foreground() }}>Disabled</Text>
      </GlassButton>
    </View>
  </View>;
}

mount(() => <Window id="gallery" ref={window => window.focus()} title="Liquid Glass" defaultSize={{ width: 760, height: 520 }}>
  <Gallery />
</Window>);
