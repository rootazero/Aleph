import { PanelAction } from "../../ui";
import type { ResultActions } from "./workspaceReferences";
import type { Translator } from "../../i18n";
import { Canvas, cleanup, effect, fontScale, lifecycle, openUrl, Path2D, Scroll, signal, Text, token, untracked, View } from "nsh";
import { createLiveTextReveal, type RevealPhase } from "./liveTextReveal";
import { TextView, type TextViewCodeBlock, type TextViewCustomNode } from "nsh/base";

// Keep TextView's 15-point body as the native and Web font-scale anchor.
const reading = {
  root: "gap-3.5 text-foreground",
  heading: "font-semibold mt-2",
  heading1: "text-2xl leading-[1.35]",
  heading2: "text-xl leading-[1.4]",
  heading3: "text-lg leading-[1.5]",
  strong: "font-semibold",
  list: "gap-0.5",
  listMarker: "text-foreground/75",
  code: "rounded bg-foreground/5 text-foreground",
  tableGrid: "border-0",
  tableHead: "bg-transparent",
  tableCell: "border-r-0 border-b border-foreground/10 pl-0 pr-3 py-2",
  tableHeaderCell: "text-foreground font-semibold",
  blockquote: "border-foreground/20",
  // style-guard-exempt bordered-box: remove the default TextView alert outline.
  alert: "rounded-xl border-0",
  rule: "bg-foreground/10",
  // style-guard-exempt bordered-box: remove the default TextView code fence outline.
  codeBlock: "rounded-2xl border-0 bg-foreground/5",
};

const codeFrame = {
  codeBlock: reading.codeBlock,
  codeBlockHeader: "opacity-100",
  codeBlockCode: "pb-3 px-4",
};

type Node = { label: string; x: number; y: number; width: number; height: number };
type Scene = { width: number; height: number; left_to_right: boolean; nodes: Node[]; edges: { from: number; to: number }[] };
export type Diagram = { scene: Scene } | { reason: string };

const MERMAID = [{ name: "mermaid", language: "mermaid" }, { name: "mermaid", language: "mmd" }];

function Flowchart(props: { t: Translator; scene: Scene }) {
  const scene = props.scene;
  return (
    <Scroll horizontal testID="chat-diagram" class="rounded-2xl bg-foreground/5">
      <Canvas style={{ width: scene.width, height: scene.height }}
        accessibilityLabel={props.t("transcript.panel.mermaid_flowchart_nodes", { nodes: String(scene.nodes.map((node) => node.label).join(", ")) })}
        draw={(cx) => {
          cx.clearRect(0, 0, scene.width, scene.height);
          cx.strokeStyle = token("muted-foreground");
          cx.lineWidth = 1.25;
          cx.lineCap = cx.lineJoin = "round";
          for (const edge of scene.edges) {
            const from = scene.nodes[edge.from];
            const to = scene.nodes[edge.to];
            const horizontal = scene.left_to_right;
            const x1 = from.x + (horizontal ? from.width : from.width / 2);
            const y1 = from.y + (horizontal ? from.height / 2 : from.height);
            const x2 = to.x + (horizontal ? 0 : to.width / 2);
            const y2 = to.y + (horizontal ? to.height / 2 : 0);
            const angle = Math.atan2(y2 - y1, x2 - x1);
            cx.beginPath();
            cx.moveTo(x1, y1);
            cx.lineTo(x2, y2);
            cx.moveTo(x2 - 8 * Math.cos(angle - 0.5), y2 - 8 * Math.sin(angle - 0.5));
            cx.lineTo(x2, y2);
            cx.lineTo(x2 - 8 * Math.cos(angle + 0.5), y2 - 8 * Math.sin(angle + 0.5));
            cx.stroke();
          }
          cx.font = "14px sans-serif";
          cx.textAlign = "center";
          cx.textBaseline = "middle";
          cx.lineWidth = 1;
          for (const node of scene.nodes) {
            const outline = new Path2D();
            outline.roundRect(node.x + 0.5, node.y + 0.5, node.width - 1, node.height - 1, 8);
            cx.fillStyle = token("background");
            cx.fill(outline);
            cx.globalAlpha = 0.55;
            cx.stroke(outline);
            cx.globalAlpha = 1;
            cx.fillStyle = token("foreground");
            cx.fillText(node.label, node.x + node.width / 2, node.y + node.height / 2, node.width - 12);
          }
        }} />
    </Scroll>
  );
}

export function ResultLinks(props: { t: Translator; results: ResultActions; run: string; call?: string }) {
  return <Each of={props.results.links(props.run, props.call)} key={item => JSON.stringify(item)}>{item =>
    <PanelAction tone="quiet" class="self-start" onPress={() => props.results.open(item())}
      label={item().ref.type === "application" ? props.t("workbench.application.result", { revision: item().ref.revision! })
        : props.t("workbench.panel.open_result", { id: item().ref.key.id })} />}
  </Each>;
}

export function MessageBody(props: { t: Translator;
  results: ResultActions;
  run?: string;
  text: string;
  streaming: boolean;
  reveal: RevealPhase;
  typingSpeed: () => number;
  onRevealPending: (pending: boolean) => void;
  bindVisible: (read: () => { text: string; pending: boolean }) => void;
  layout: (source: string) => Diagram;
}) {
  const reveal = createLiveTextReveal(props.typingSpeed);
  const visible = signal({ text: props.reveal === "immediate" ? props.text : "", pending: false });
  props.bindVisible(visible);
  let pendingFrame: number | undefined;
  const cancel = () => {
    if (pendingFrame !== undefined) cancelAnimationFrame(pendingFrame);
    pendingFrame = undefined;
  };
  let pending = false;
  const reportPending = (next: boolean) => {
    if (pending === next) return;
    pending = next;
    untracked(() => props.onRevealPending(next));
  };
  const draw = () => {
    const view = reveal.frame(performance.now());
    const previous = untracked(visible);
    if (view.pending !== previous.pending || view.text !== previous.text) visible.set(view);
    reportPending(view.pending);
    if (!view.pending) return cancel();
    if (pendingFrame === undefined) {
      const id = requestAnimationFrame(() => {
        if (id !== pendingFrame) return;
        pendingFrame = undefined;
        draw();
      });
      pendingFrame = id;
    }
  };
  effect(() => {
    const remaining = reveal.update(props.text, props.reveal, performance.now());
    if (lifecycle() === "background") {
      cancel();
      reportPending(remaining);
    } else draw();
  });
  cleanup(() => {
    cancel();
    reportPending(false);
  });
  const streaming = () => props.streaming || visible().pending;
  // Reserve the 40-point action row or one scaled label line with 10 above and 8 below.
  const codeInset = () => Math.max(40, 18 + Math.ceil(16 * fontScale()));
  // Hand the parsed block back as a document, keeping NSH highlighting, selection and copy.
  const renderCode = (block: TextViewCodeBlock) => (
    <View class="relative min-w-0">
      <TextView document={{ blocks: [{ ...block, type: "codeBlock" }] }} selectable classes={codeFrame}
        styles={{ codeBlockCode: { paddingTop: codeInset() } }}
        codeBlockActions={[{ id: "copy", label: props.t("chat.panel.copy") }]} />
      <Text class="absolute top-2.5 left-4 right-12 truncate text-sm font-medium text-muted-foreground"
        style={{ pointerEvents: "none", userSelect: "none" }}>{block.language || "</>"}</Text>
    </View>
  );
  const renderDiagram = (node: TextViewCustomNode) => {
    const source = node.text ?? "";
    const result = props.layout(source);
    if ("scene" in result) return <Flowchart t={props.t} scene={result.scene} />;
    return (
      <View class="gap-1 rounded bg-muted p-2" selectable>
        <Text class="text-muted-foreground">{props.t("transcript.panel.mermaid_source_reason", { reason: String(result.reason) })}</Text>
        <Text class="font-mono text-sm">{source}</Text>
      </View>
    );
  };
  return (
    <View class="relative">
      <TextView markdown={visible().text} options={{ html: false, mdx: false, alerts: true, streaming: streaming() }}
        classes={reading} renderCodeBlock={streaming() ? undefined : renderCode}
        extensions={streaming() ? [] : MERMAID} renderCustom={renderDiagram} selectable
        renderImage={({ alt }) => <Text class="text-muted-foreground">{alt || props.t("transcript.panel.image_not_loaded")}</Text>}
        onLinkPress={({ url }) => {
          if (/^https?:\/\/[^\s\\/]/i.test(url)) void openUrl(url).catch(() => undefined);
        }} />
      <If when={streaming() ? undefined : props.run}>{run => <View>
        <ResultLinks t={props.t} results={props.results} run={run()} />
        <Each of={props.results.history(run())} key={call => call}>{(call, index) =>
          <PanelAction tone="quiet" class="self-start" label={props.results.history(run()).length === 1
            ? props.t("workbench.panel.history_result")
            : props.t("workbench.panel.history_result_index", { index: String(index() + 1) })}
            onPress={() => props.results.restore(run(), call())} />}
        </Each>
      </View>}</If>
      <If when={visible().pending}>
        <View testID="chat-reveal-edge" class="absolute inset-x-0 bottom-0 h-4" accessibilityElementsHidden
          style={{ pointerEvents: "none", backgroundImage: `linear-gradient(transparent, ${token("background")})` }} />
      </If>
    </View>
  );
}
