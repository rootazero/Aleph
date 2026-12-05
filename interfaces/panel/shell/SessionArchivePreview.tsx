import { cleanup, host, platform, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelModel } from "aleph/panel";
import type { PanelSdk } from "./sdk";

type Preview = { session_id: string; text: string; truncated: boolean };
type Attachment = { attachment_id: string; filename: string; mime_type: string; size_bytes: number };
type AttachmentList = { session_id: string; attachments: Attachment[] };
type Section = "transcript" | "tool_outputs" | "attachments";

export function SessionArchivePreview(props: {
  sdk: PanelSdk;
  sessionId: string;
  onClose: () => void;
  onChatOpened: () => void;
}) {
  const result = signal<Preview | null>(null);
  const attachments = signal<Attachment[] | null>(null);
  const section = signal<Section>("transcript");
  const busy = signal(false);
  const error = signal(false);
  const navigationFailed = signal(false);
  const downloading = signal(false);
  const downloadFailed = signal(false);
  const nativeSave = PanelModel.nativeArtifactSaveAvailable();
  let alive = true;
  cleanup(() => { alive = false; });

  async function read(next = section()) {
    if (busy() || !props.sdk.active()) return;
    section.set(next);
    result.set(null);
    attachments.set(null);
    error.set(false);
    busy.set(true);
    try {
      const response = await props.sdk.invoke("memory.sessions.preview", {
        session_id: props.sessionId,
        ...(next === "transcript" ? {} : { section: next }),
      }) as Preview | AttachmentList;
      if (!alive || !props.sdk.active()) return;
      if (response?.session_id !== props.sessionId) throw new Error("Invalid archive preview");
      if (next === "attachments") {
        if (!("attachments" in response) || !Array.isArray(response.attachments)) {
          throw new Error("Invalid archived attachments");
        }
        attachments.set(response.attachments);
      } else {
        if (!("text" in response) || typeof response.text !== "string"
          || typeof response.truncated !== "boolean") {
          throw new Error("Invalid archived transcript preview");
        }
        result.set(response);
      }
    } catch {
      if (alive && props.sdk.active()) error.set(true);
    } finally {
      if (alive && props.sdk.active()) busy.set(false);
    }
  }

  async function download(file: Attachment) {
    if (downloading() || !props.sdk.active()) return;
    downloading.set(true);
    downloadFailed.set(false);
    try {
      if (nativeSave) {
        await PanelModel.saveNativeArchiveAttachment(props.sessionId, file.attachment_id);
      } else {
        const response = await host.call("aleph.downloadArtifact", {
          source: "archive", session_key: props.sessionId, id: file.attachment_id, size: file.size_bytes,
        }) as { ok?: boolean } | null;
        if (!response?.ok) throw new Error("Archive download was refused");
      }
    } catch {
      if (alive && props.sdk.active()) downloadFailed.set(true);
    } finally {
      if (alive && props.sdk.active()) downloading.set(false);
    }
  }

  function openChat() {
    if (props.sdk.navigate("aleph:chat", { session_key: props.sessionId })) props.onChatOpened();
    else navigationFailed.set(true);
  }

  void read();

  return (
    <View class="gap-2">
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={props.onClose}><Text>Back to session history</Text></Button>
        <Button onPress={openChat} disabled={!result() && !attachments()}><Text>Open in Chat</Text></Button>
      </View>
      <If when={navigationFailed()}><Text>Chat is unavailable.</Text></If>
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={() => void read("transcript")} disabled={busy() || section() === "transcript"}><Text>Transcript</Text></Button>
        <Button onPress={() => void read("tool_outputs")} disabled={busy() || section() === "tool_outputs"}><Text>Tool outputs</Text></Button>
        <Button onPress={() => void read("attachments")} disabled={busy() || section() === "attachments"}><Text>Archived attachments</Text></Button>
      </View>
      <Text class="text-lg text-foreground">{section() === "transcript" ? "Archived transcript" : section() === "tool_outputs" ? "Archived tool outputs" : "Attachments"}</Text>
      <Text class="text-sm text-muted-foreground">{props.sessionId}</Text>
      <If when={busy()}><Text>Loading archive preview…</Text></If>
      <If when={error()}>
        <Text>Archive preview is unavailable.</Text>
        <Button onPress={() => void read()}><Text>Retry archive preview</Text></Button>
      </If>
      <If when={attachments()?.length === 0}><Text>No attachments were recorded.</Text></If>
      <If when={section() === "attachments" && downloadFailed()}>
        <Text class="text-destructive">Could not download this attachment.</Text>
      </If>
      <Each of={attachments() ?? []} key={(item) => item.attachment_id}>
        {(item) => <View class="gap-1 rounded-md border border-border p-2">
          <Text>{item().filename}</Text>
          <Text class="text-sm text-muted-foreground">{`${item().mime_type} · ${item().size_bytes} B`}</Text>
          <If when={nativeSave || platform.os === "web"}>
            <Button accessibilityLabel={`Download ${item().filename}`} disabled={downloading()}
              onPress={() => void download(item())}><Text>{nativeSave ? "Save as…" : "Download"}</Text></Button>
          </If>
        </View>}
      </Each>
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
