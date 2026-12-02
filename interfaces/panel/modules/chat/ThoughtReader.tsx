import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

type Target = { session: string; run: string };
type Block = {
  thought_block_ref: { session_key: string; run_id: string; block_id: string };
  text: string;
};
type Engine = "machine" | "ai";
type Destination = { label: string; revision: string };
type Translation = { blockId: string; requestId: string; text: string; state: "pending" | "ready" | "failed" };
const TOPIC = "thought.translation.update";

export function ThoughtReader(props: { sdk: PanelSdk; target: Target; close: () => void }) {
  const { sdk, target } = props;
  const blocks = signal<Block[] | null>(null);
  const destinations = signal<Partial<Record<Engine, Destination>>>({});
  const failure = signal(false);
  const translation = signal<Translation | null>(null);
  const language = signal<"en" | "zh">("en");
  let scopeActive = true;
  const active = () => scopeActive && sdk.active() && sdk.connection().state === "connected";

  const cancel = () => {
    const previous = translation();
    if (previous?.state !== "pending") return;
    translation.set(null);
    if (active()) void sdk.invoke("thought.translation.cancel", { request_id: previous.requestId }).catch(() => undefined);
  };

  const stop = sdk.on(TOPIC, ({ topic, data }) => {
    const current = translation();
    if (topic !== TOPIC || !active() || current?.state !== "pending" || !data || typeof data !== "object") return;
    const event = data as { request_id?: string; update?: { type?: string; text?: unknown } };
    if (event.request_id !== current.requestId || !event.update) return;
    const { type, text } = event.update;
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
    if (!active() || translation()?.state === "pending") return;
    const requestId = newIdempotencyKey();
    const request: Translation = { blockId: block.thought_block_ref.block_id, requestId, text: "", state: "pending" };
    translation.set(request);
    try {
      await sdk.invoke("thought.translation.start", {
        block: block.thought_block_ref, engine, target: language(), expected_destination: destination, request_id: requestId,
      });
    } catch {
      if (active() && translation()?.requestId === requestId && translation()?.state === "pending") {
        translation.set({ ...request, state: "failed" });
      }
    }
  };

  return <View class="flex-1 gap-3 p-4">
    <View class="flex-row items-center justify-between gap-2">
      <Text class="font-semibold">Thought blocks</Text>
      <Button onPress={props.close}><Text>Back to conversation</Text></Button>
    </View>
    <If when={failure()}><Text class="text-destructive">Thought blocks could not be read.</Text></If>
    <If when={!failure() && blocks() === null}><Text>Loading thought blocks…</Text></If>
    <If when={blocks()?.length === 0}><Text>No settled thought blocks for this turn.</Text></If>
    <If when={destinations().machine || destinations().ai}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text>Translate to</Text>
        <Button selected={language() === "en"} onPress={() => { cancel(); language.set("en"); }}><Text>English</Text></Button>
        <Button selected={language() === "zh"} onPress={() => { cancel(); language.set("zh"); }}><Text>中文</Text></Button>
      </View>
    </If>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-3">
      <Each of={blocks() ?? []} key={(block) => block.thought_block_ref.block_id}>
        {(row) => <View class="gap-2 rounded border border-border p-3">
          <Text>{row().text}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Each of={["machine", "ai"] as Engine[]} key={(engine) => engine}>
              {(engine) => <If when={destinations()[engine()]}>
                {(destination) => <Button disabled={translation()?.state === "pending"}
                  onPress={() => void translate(row(), engine(), destination())}>
                  <Text>Translate with {destination().label}</Text>
                </Button>}
              </If>}
            </Each>
          </View>
          <If when={translation()?.blockId === row().thought_block_ref.block_id ? translation() : null}>
            {(attempt) => <View class="gap-1">
              <If when={attempt().state === "failed"} else={<Text>{attempt().text}</Text>}>
                <Text class="text-destructive">Translation could not be completed.</Text>
              </If>
              <If when={attempt().state === "pending"}><Button onPress={cancel}><Text>Cancel translation</Text></Button></If>
            </View>}
          </If>
        </View>}
      </Each>
      </View>
    </Scroll>
  </View>;
}
