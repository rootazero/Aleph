import { mount, Scroll, setColorScheme, setTheme, signal, Text, View, type ScrollRef } from "nsh";
import { groundGradient, PaneFrame, PanelHeader, panelCard } from "./ui";
import { backdrop } from "./shell/prefs";
import { PanelScrollEdge } from "./ui/TitleBand";

import { THEMES } from "./themes";

// 5 s of programmatic chat-transcript scrolling per translucency, one rAF step each.
const MODES = ["solid", "frosted", "clear"] as const;
const DURATION_MS = 5000;
const STEP = 6;
const MESSAGES = Array.from({ length: 400 }, (_, i) => i);
const frame = () => new Promise<number>((done) => requestAnimationFrame(done));
const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

function App() {
  const mode = signal<string>("starting");
  const edge = signal(false);
  const offset = signal(0);
  let scroller: ScrollRef | undefined;

  async function run() {
    setColorScheme("dark");
    await wait(3000);
    for (let round = 1; round <= 3; round++) {
      for (const withEdge of [false, true]) {
      edge.set(withEdge);
      for (const name of MODES) {
        setTheme(THEMES[name] as never);
        backdrop.set(name === "solid" ? null : "blur(24px) saturate(1.5)");
        mode.set(name);
        offset.set(0);
        scroller?.scrollTo({ y: 0, animated: false });
        await wait(1500);
        const gaps: number[] = [];
        const start = await frame();
        let last = start;
        let y = 0;
        while (last - start < DURATION_MS) {
          y += STEP;
          offset.set(y);
          scroller?.scrollTo({ y, animated: false });
          const now = await frame();
          gaps.push(now - last);
          last = now;
        }
        const sorted = [...gaps].sort((a, b) => a - b);
        const at = (p: number) => sorted[Math.min(sorted.length - 1, Math.floor(p * sorted.length))].toFixed(2);
        console.log(`BENCH round=${round} mode=${name} edge=${withEdge} frames=${gaps.length} y=${y} median=${at(0.5)} p95=${at(0.95)} p99=${at(0.99)} max=${at(1)}`);
      }
      }
    }
    console.log("BENCH done");
  }
  void run();

  return (
    <View class="flex-1 flex-row gap-2 pr-2 pb-2 pt-2" style={{ backgroundImage: groundGradient() }}>
      <PaneFrame role="navigation" column class="w-64">
        <Text class="px-3 py-2 text-sm text-foreground">{`bench: ${mode()}`}</Text>
      </PaneFrame>
      <PaneFrame role="main" column>
        <PanelHeader title="Chat transcript" />
        <View class="relative flex-1 min-h-0">
        <Scroll class="flex-1" ref={(ref: ScrollRef) => { scroller = ref; }}>
          <View class="gap-3 px-4 py-3">
            {MESSAGES.map((i) => (
              <View class={`${panelCard()} gap-1 px-3 py-2`}>
                <Text class="text-xs text-muted-foreground">{i % 2 ? "assistant" : "user"} · {i}</Text>
                <Text class="text-sm text-foreground">The title band floats above the pane while the transcript scrolls under it; this paragraph is long enough to wrap onto a second line at the default window width. 顶栏浮在面板之上，对话从它下面滚过。</Text>
              </View>
            ))}
          </View>
        </Scroll>
        <If when={edge()}><PanelScrollEdge offsetY={offset()} /></If>
        </View>
      </PaneFrame>
    </View>
  );
}
mount(App);
