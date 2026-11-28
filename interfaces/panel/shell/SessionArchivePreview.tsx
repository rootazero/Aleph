import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "./sdk";

type Preview = { session_id: string; text: string; truncated: boolean };
type Section = "transcript" | "tool_outputs";

export function SessionArchivePreview(props: {
  sdk: PanelSdk;
  sessionId: string;
  onClose: () => void;
}) {
  const result = signal<Preview | null>(null);
  const section = signal<Section>("transcript");
  const busy = signal(false);
  const error = signal(false);
  let alive = true;
  cleanup(() => { alive = false; });

  async function read(next = section()) {
    if (busy() || !props.sdk.active()) return;
    section.set(next);
    result.set(null);
    error.set(false);
    busy.set(true);
    try {
      const response = await props.sdk.invoke("memory.sessions.preview", {
        session_id: props.sessionId,
        ...(next === "tool_outputs" ? { section: next } : {}),
      }) as Preview;
      if (!alive || !props.sdk.active()) return;
      if (response?.session_id !== props.sessionId || typeof response.text !== "string"
        || typeof response.truncated !== "boolean") {
        throw new Error("Invalid archived transcript preview");
      }
      result.set(response);
    } catch {
      if (alive && props.sdk.active()) error.set(true);
    } finally {
      if (alive && props.sdk.active()) busy.set(false);
    }
  }

  void read();

  return (
    <View class="gap-2">
      <Button onPress={props.onClose}><Text>Back to session history</Text></Button>
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={() => void read("transcript")} disabled={busy() || section() === "transcript"}><Text>Transcript</Text></Button>
        <Button onPress={() => void read("tool_outputs")} disabled={busy() || section() === "tool_outputs"}><Text>Tool outputs</Text></Button>
      </View>
      <Text class="text-lg text-foreground">{section() === "transcript" ? "Archived transcript" : "Archived tool outputs"}</Text>
      <Text class="text-sm text-muted-foreground">{props.sessionId}</Text>
      <If when={busy()}><Text>Loading archive preview…</Text></If>
      <If when={error()}>
        <Text>Archive preview is unavailable.</Text>
        <Button onPress={() => void read()}><Text>Retry archive preview</Text></Button>
      </If>
      <If when={result()}>
        <Text class="text-sm text-foreground">{result()?.text || (section() === "transcript" ? "This archived transcript is empty." : "No tool outputs were recorded.")}</Text>
        <If when={result()?.truncated}>
          <Text class="text-sm text-muted-foreground">{section() === "transcript"
            ? "Showing the first 64 KiB of this transcript."
            : "Showing the first 64 KiB of these tool outputs."}</Text>
        </If>
      </If>
    </View>
  );
}
