import { cleanup, effect, horizontalSizeClass, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CARD, PANEL_CONTROL, PANEL_PAGE_BODY, PanelTabs } from "../../shell/panelLook";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

type Target = { session: string; run: string };
type Block = {
  thought_block_ref: { session_key: string; run_id: string; block_id: string };
  text: string;
};
type Engine = "machine" | "ai";
type ReadingMode = "original" | "translation" | "bilingual";
type Destination = { label: string; revision: string };
type Translation = { blockId: string; requestId: string; text: string; state: "pending" | "cancelling" | "ready" | "failed" };
const TOPIC = "thought.translation.update";

export function ThoughtReader(props: { sdk: PanelSdk; target: Target; chinese: () => boolean; close: () => void }) {
  const { sdk, target } = props;
  const blocks = signal<Block[] | null>(null);
  const destinations = signal<Partial<Record<Engine, Destination>>>({});
  const failure = signal(false);
  const translation = signal<Translation | null>(null);
  const languageChoice = signal<"en" | "zh" | null>(null);
  const language = () => languageChoice() ?? (props.chinese() ? "zh" : "en");
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const reading = signal<ReadingMode>("original");
  let scopeActive = true;
  const active = () => scopeActive && sdk.active() && sdk.connection().state === "connected";

  let startReceipt: Promise<unknown> | undefined;
  const translating = () => translation()?.state === "pending" || translation()?.state === "cancelling";
  const cancel = () => {
    const previous = translation();
    if (previous?.state !== "pending") return;
    translation.set({ ...previous, text: "", state: "cancelling" });
    // Core can identify the job only after start has registered it. Keep the
    // slot occupied locally until Core reports that cancellation has settled.
    void startReceipt?.then(async () => {
      if (!sdk.active() || sdk.connection().state !== "connected") return;
      try {
        await sdk.invoke("thought.translation.cancel", { request_id: previous.requestId });
      } catch {
        if (active() && translation()?.requestId === previous.requestId) {
          translation.set({ ...previous, text: "", state: "failed" });
        }
      }
    }, () => {
      if (active() && translation()?.requestId === previous.requestId) translation.set(null);
    });
  };

  let previousLanguage = language();
  effect(() => {
    const next = language();
    if (previousLanguage === next) return;
    previousLanguage = next;
    if (translating()) cancel();
    else translation.set(null);
    reading.set("original");
  });

  const stop = sdk.on(TOPIC, ({ topic, data }) => {
    const current = translation();
    if (topic !== TOPIC || !active() || !current || !translating() || !data || typeof data !== "object") return;
    const event = data as { request_id?: string; update?: { type?: string; text?: unknown } };
    if (event.request_id !== current.requestId || !event.update) return;
    const { type, text } = event.update;
    if (current.state === "cancelling") {
      if (type === "completed" || type === "failed") translation.set(null);
      return;
    }
    if (type === "delta" && typeof text === "string") translation.set({ ...current, text: current.text + text });
    if (type === "completed" && typeof text === "string") translation.set({ ...current, text, state: "ready" });
    if (type === "failed") translation.set({ ...current, text: "", state: "failed" });
  });
  cleanup(() => {
    cancel();
    scopeActive = false;
    stop();
  });

  effect(() => {
    void (async () => {
      try {
        const reply = await sdk.invoke("trace.by_runs", {
          session_key: target.session, run_ids: [target.run], thoughts_only: true,
        }) as { runs?: Record<string, Block[]> };
        if (!active()) return;
        const rows = reply?.runs?.[target.run];
        if (!Array.isArray(rows)) throw new Error("Invalid thought blocks");
        const visible = rows.filter((row) => row?.thought_block_ref?.session_key === target.session &&
          row.thought_block_ref.run_id === target.run && typeof row.thought_block_ref.block_id === "string" &&
          row.thought_block_ref.block_id !== "" && typeof row.text === "string" && row.text.trim() !== "");
        blocks.set(visible);
        if (visible.length === 0) return;
        const engines = await sdk.invoke("thought.translation.engines", {}) as Partial<Record<Engine, Destination>>;
        if (active() && engines) destinations.set(engines);
      } catch {
        if (active() && blocks() === null) failure.set(true);
      }
    })();
  });

  const translate = async (block: Block, engine: Engine, destination: Destination) => {
    if (!active() || translating()) return;
    const requestId = newIdempotencyKey();
    const request: Translation = { blockId: block.thought_block_ref.block_id, requestId, text: "", state: "pending" };
    translation.set(request);
    if (reading() === "original") reading.set("bilingual");
    try {
      startReceipt = sdk.invoke("thought.translation.start", {
        block: block.thought_block_ref, engine, target: language(), expected_destination: destination, request_id: requestId,
      });
      await startReceipt;
    } catch {
      if (active() && translation()?.requestId === requestId && translation()?.state === "pending") {
        translation.set({ ...request, state: "failed" });
      }
    }
  };

  return <View class={PANEL_PAGE_BODY}>
    <View class="flex-row items-center justify-between gap-2">
      <Text class="text-lg font-semibold text-foreground">{label("思考片段", "Thought blocks")}</Text>
      <Button class={PANEL_CONTROL} onPress={props.close}><Text>{label("返回对话", "Back to conversation")}</Text></Button>
    </View>
    <If when={failure()}><Text class="text-destructive">{label("无法读取思考片段。", "Thought blocks could not be read.")}</Text></If>
    <If when={!failure() && blocks() === null}><Text>{label("正在读取思考片段…", "Loading thought blocks…")}</Text></If>
    <If when={blocks()?.length === 0}><Text>{label("本轮没有已完成的思考片段。", "No settled thought blocks for this turn.")}</Text></If>
    <If when={destinations().machine || destinations().ai}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-sm text-muted-foreground">{label("翻译为", "Translate to")}</Text>
        <Button class={PANEL_CONTROL} selected={language() === "en"} onPress={() => languageChoice.set("en")}>
          <Text>English</Text>
        </Button>
        <Button class={PANEL_CONTROL} selected={language() === "zh"} onPress={() => languageChoice.set("zh")}>
          <Text>中文</Text>
        </Button>
      </View>
    </If>
    <If when={translation()?.state === "pending" || translation()?.state === "ready"}>
      <PanelTabs label={label("思考阅读方式", "Thought reading mode")} selected={reading()} select={reading.set} items={[
        { key: "original", label: label("原文", "Original") },
        { key: "translation", label: label("译文", "Translation") },
        { key: "bilingual", label: label("双语", "Bilingual") },
      ]} />
    </If>
    <Scroll class="min-h-0 flex-1" scrollbar>
      <View class="gap-3">
      <Each of={blocks() ?? []} key={(block) => block.thought_block_ref.block_id}>
        {(row) => {
          const attempt = () => translation()?.blockId === row().thought_block_ref.block_id ? translation() : null;
          const showTranslation = () => reading() !== "original" && !!attempt()?.text;
          const showOriginal = () => reading() !== "translation" || !showTranslation();
          return <View class={`${PANEL_CARD} gap-3 p-3`}>
            <View selectable class={reading() === "bilingual" && showTranslation() && horizontalSizeClass() !== "compact"
              ? "flex-row gap-4" : "gap-3"}>
              <If when={showOriginal()}>
                <Text class="min-w-0 flex-1 text-foreground">{row().text}</Text>
              </If>
              <If when={showTranslation()}>
                <Text class="min-w-0 flex-1 text-foreground">{attempt()?.text}</Text>
              </If>
            </View>
            <View class="flex-row flex-wrap items-center gap-2">
              <Each of={["machine", "ai"] as Engine[]} key={(engine) => engine}>
                {(engine) => <If when={destinations()[engine()]}>
                  {(destination) => <Button class={PANEL_CONTROL} disabled={translating()}
                    onPress={() => void translate(row(), engine(), destination())}>
                    <Text>{label(`使用 ${destination().label} 翻译`, `Translate with ${destination().label}`)}</Text>
                  </Button>}
                </If>}
              </Each>
              <If when={attempt()?.state === "cancelling"}>
                <Text class="text-muted-foreground">{label("正在取消翻译…", "Cancelling translation…")}</Text>
              </If>
              <If when={attempt()?.state === "pending"}>
                <Button class={PANEL_CONTROL} onPress={cancel}><Text>{label("取消翻译", "Cancel translation")}</Text></Button>
              </If>
            </View>
            <If when={attempt()?.state === "failed"}>
              <Text class="text-destructive">{label("翻译未能完成。", "Translation could not be completed.")}</Text>
            </If>
          </View>;
        }}
      </Each>
      </View>
    </Scroll>
  </View>;
}
