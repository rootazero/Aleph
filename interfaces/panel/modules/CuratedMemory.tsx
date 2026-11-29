import { cleanup, Overlay, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type CuratedEntry = { text: string; chars: number };
type CuratedSnapshot = {
  entries: CuratedEntry[];
  usage_chars: number;
  usage_pct: number;
  limit: number;
  legacy: boolean;
};

const isCount = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

function readSnapshot(value: unknown): CuratedSnapshot {
  if (typeof value !== "object" || value === null) throw new Error("Invalid curated memory snapshot.");
  const snapshot = value as CuratedSnapshot;
  if (!Array.isArray(snapshot.entries) || !snapshot.entries.every(entry =>
    entry && typeof entry.text === "string" && isCount(entry.chars))
    || !isCount(snapshot.usage_chars) || !isCount(snapshot.usage_pct)
    || !isCount(snapshot.limit) || typeof snapshot.legacy !== "boolean") {
    throw new Error("Invalid curated memory snapshot.");
  }
  return snapshot;
}

export function CuratedMemory(props: { sdk: PanelSdk; close: () => void }) {
  const snapshot = signal<CuratedSnapshot | null>(null);
  const failed = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function load() {
    try {
      const response = await props.sdk.invoke("memory.curated.list", { agent_id: "main" });
      if (mounted && props.sdk.active()) snapshot.set(readSnapshot(response));
    } catch {
      if (mounted && props.sdk.active()) failed.set(true);
    }
  }

  void load();

  return <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
    <View class="w-full max-w-lg gap-3 rounded-xl border border-border bg-card p-4 shadow-xl">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-lg font-semibold">Curated memory</Text>
        <Button accessibilityLabel="Close curated memory" onPress={props.close}><Text>Close</Text></Button>
      </View>
      <If when={failed()}><Text class="text-destructive">Unable to read curated memory.</Text></If>
      <If when={!snapshot() && !failed()}><Text class="text-muted-foreground">Loading curated memory…</Text></If>
      <If when={snapshot()}>{(data) => <View class="gap-2">
        <Text>{`${data().usage_chars} / ${data().limit} characters · ${data().usage_pct}%`}</Text>
        <If when={data().legacy}><Text class="text-muted-foreground">Legacy memory format</Text></If>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2">
            <If when={!data().entries.length}><Text class="text-muted-foreground">No curated entries.</Text></If>
            <Each of={data().entries.map((entry, index) => ({ entry, index }))} key={(row) => row.index}>{(row) => <View>
              <Text>{row().entry.text}</Text>
              <Text class="text-muted-foreground">{`${row().entry.chars} characters`}</Text>
            </View>}</Each>
          </View>
        </Scroll>
      </View>}</If>
    </View>
  </Overlay>;
}
