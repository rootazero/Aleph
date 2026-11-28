import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "./sdk";

type Preview = { session_id: string; text: string; truncated: boolean };

export function SessionArchivePreview(props: {
  sdk: PanelSdk;
  sessionId: string;
  onClose: () => void;
}) {
  const result = signal<Preview | null>(null);
  const busy = signal(false);
  const error = signal(false);
  let alive = true;
  cleanup(() => { alive = false; });

  async function read() {
    if (busy() || !props.sdk.active()) return;
    result.set(null);
    error.set(false);
    busy.set(true);
    try {
      const response = await props.sdk.invoke("memory.sessions.preview", {
        session_id: props.sessionId,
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
      <Text class="text-lg text-foreground">Archived transcript</Text>
      <Text class="text-sm text-muted-foreground">{props.sessionId}</Text>
      <If when={busy()}><Text>Loading archived transcript…</Text></If>
      <If when={error()}>
        <Text>Archived transcript is unavailable.</Text>
        <Button onPress={() => void read()}><Text>Retry archived transcript</Text></Button>
      </If>
      <If when={result()}>
        <Text class="text-sm text-foreground">{result()?.text || "This archived transcript is empty."}</Text>
        <If when={result()?.truncated}>
          <Text class="text-sm text-muted-foreground">Showing the first 64 KiB of this transcript.</Text>
        </If>
      </If>
    </View>
  );
}
