import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, TextView } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";

type Artifact = {
  id: string;
  filename: string;
  size: number;
  text_preview: boolean;
};

type Preview = {
  id: string;
  mime_type?: string;
  content: string;
  truncated: boolean;
};

function isMarkdown(mime: string | undefined) {
  const mediaType = mime?.split(";", 1)[0]?.trim().toLowerCase();
  return mediaType === "text/markdown" || mediaType === "text/x-markdown";
}

export function ConversationFiles(props: { sessionKey: string; sdk: PanelSdk; close: () => void }) {
  const rows = signal<Artifact[] | null>(null);
  const preview = signal<Preview | null>(null);
  const selected = signal<Artifact | null>(null);
  const failure = signal<string | null>(null);
  let disposed = false;
  let loading = false;
  let pending = false;
  let previewRequest = 0;

  const active = () => !disposed && props.sdk.active();
  function clearPreview() {
    ++previewRequest;
    preview.set(null);
    selected.set(null);
  }

  async function refresh() {
    if (loading) { pending = true; return; }
    if (!active()) return;
    loading = true;
    try {
      const result = await props.sdk.invoke("artifacts.summary", { session_key: props.sessionKey }) as
        { session_key?: string; items?: Artifact[] } | null;
      if (!active()) return;
      if (result?.session_key !== props.sessionKey || !Array.isArray(result.items)) throw new Error();
      const items = result.items;
      if (!items.some(({ id }) => id === selected()?.id)) clearPreview();
      rows.set(items);
      failure.set(null);
    } catch {
      if (!active()) return;
      clearPreview();
      rows.set(null);
      failure.set("Could not load the conversation files.");
    } finally {
      loading = false;
      if (pending) { pending = false; void refresh(); }
    }
  }

  async function open(row: Artifact) {
    if (!row.text_preview) return;
    const ticket = ++previewRequest;
    selected.set(row);
    preview.set(null);
    failure.set(null);
    try {
      const result = await props.sdk.invoke("artifacts.read_text", { session_key: props.sessionKey, id: row.id }) as Preview | null;
      if (!active() || ticket !== previewRequest) return;
      if (result?.id !== row.id || typeof result.content !== "string") throw new Error();
      preview.set(result);
    } catch (error) {
      if (!active() || ticket !== previewRequest) return;
      clearPreview();
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) {
        rows.set(null);
        void refresh();
      }
      failure.set("Could not preview this file.");
    }
  }

  const stopFiles = props.sdk.on("session.artifact", ({ data }) => {
    if ((data as { session_key?: string } | null)?.session_key === props.sessionKey) void refresh();
  });
  const stopConnection = props.sdk.on("connection.", ({ topic }) => {
    if (topic !== "connection.warning" && topic !== "connection.stale") return;
    clearPreview();
    rows.set(null);
    void refresh();
  });
  cleanup(() => { disposed = true; stopFiles(); stopConnection(); });
  void refresh();

  return (
    <View class="flex-1 gap-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="font-medium">Conversation files</Text>
        <Button accessibilityLabel="Refresh conversation files" onPress={() => void refresh()}><Text>Refresh</Text></Button>
        <Button accessibilityLabel="Close conversation files" onPress={props.close}><Text>Close</Text></Button>
      </View>
      <If when={failure()}><Text class="text-destructive">{failure()}</Text></If>
      <If when={selected()} else={
        <Scroll class="flex-1" scrollbar>
          <If when={!failure() && rows() === null}><Text>Loading files…</Text></If>
          <If when={rows()?.length === 0}><Text>No files in this conversation.</Text></If>
          <Each of={rows() ?? []} key={(row) => row.id}>
            {(row) => (
              <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border py-2">
                <View class="min-w-0 flex-1">
                  <Text>{row().filename}</Text>
                  <Text class="text-muted-foreground">{row().size.toLocaleString()} bytes</Text>
                </View>
                <If when={row().text_preview}>
                  <Button accessibilityLabel={`Preview ${row().filename}`} onPress={() => void open(row())}><Text>Preview</Text></Button>
                </If>
              </View>
            )}
          </Each>
        </Scroll>
      }>
        {(file) => (
          <View class="flex-1 gap-2">
            <Button class="self-start" onPress={clearPreview}><Text>Back to files</Text></Button>
            <Text class="font-medium">{file().filename}</Text>
            <If when={preview()} else={<Text>Loading preview…</Text>}>
              {(text) => (
                <Scroll class="flex-1" scrollbar>
                  <If when={isMarkdown(text().mime_type)} else={<Text class="font-mono">{text().content}</Text>}>
                    <TextView markdown={text().content} options={{ html: false, mdx: false }} links="report" selectable />
                  </If>
                  <If when={text().truncated}><Text class="text-muted-foreground">Preview truncated.</Text></If>
                </Scroll>
              )}
            </If>
          </View>
        )}
      </If>
    </View>
  );
}
