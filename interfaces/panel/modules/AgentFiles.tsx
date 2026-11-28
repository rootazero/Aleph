import { cleanup, List, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type WorkspaceFile = { filename: string; size_bytes: number };

export function AgentFiles(props: { sdk: PanelSdk; agentId: string }) {
  const { sdk, agentId } = props;
  const files = signal<WorkspaceFile[] | null>(null);
  const selected = signal<string | null>(null);
  const content = signal<string | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let operation = 0;
  cleanup(() => { operation++; });

  function message(cause: unknown, fallback: string) {
    return cause instanceof RpcError && cause.code === -32000
      ? "Permission to read workspace files is required."
      : fallback;
  }

  async function list() {
    const current = ++operation;
    selected.set(null);
    content.set(null);
    files.set(null);
    error.set(null);
    loading.set(true);
    try {
      const result = (await sdk.invoke("agents.files.list", { agent_id: agentId })) as { files: WorkspaceFile[] };
      if (current === operation && sdk.active()) files.set(result.files);
    } catch (cause) {
      if (current === operation && sdk.active()) error.set(message(cause, "Could not list workspace files."));
    } finally {
      if (current === operation && sdk.active()) loading.set(false);
    }
  }

  async function open(filename: string) {
    const current = ++operation;
    selected.set(filename);
    content.set(null);
    error.set(null);
    loading.set(true);
    try {
      const result = (await sdk.invoke("agents.files.get", { agent_id: agentId, filename })) as { filename: string; content: string };
      if (result.filename !== filename || typeof result.content !== "string") throw new Error("File mismatch");
      if (current === operation && sdk.active()) content.set(result.content);
    } catch (cause) {
      if (current === operation && sdk.active()) error.set(message(cause, "Could not read this file."));
    } finally {
      if (current === operation && sdk.active()) loading.set(false);
    }
  }

  void list();
  return (
    <View class="flex-1 gap-2">
      <If when={selected()} else={<List
        each={files() ?? []}
        keyExtractor={(file) => file.filename}
        class="flex-1"
        empty={<Text class="text-muted-foreground">{loading() ? "Loading workspace files…" : error() ?? "No workspace files"}</Text>}
      >
        {(file) => <Button onPress={() => void open(file().filename)} accessibilityLabel={`Open file ${file().filename}`}>
          <Text class="flex-1 text-foreground">{file().filename}</Text>
          <Text class="text-muted-foreground">{file().size_bytes} bytes</Text>
        </Button>}
      </List>}>
        {(filename) => <View class="flex-1 gap-2">
          <View class="flex-row items-center gap-2">
            <Button onPress={() => void list()}><Text>All files</Text></Button>
            <Text class="flex-1 font-semibold text-foreground">{filename()}</Text>
          </View>
          <If when={loading()}><Text class="text-muted-foreground">Loading file…</Text></If>
          <If when={error()}><Text class="text-destructive">{error()}</Text></If>
          <If when={content() !== null}>
            <Scroll class="flex-1">
              <Text class="font-mono text-foreground">{content() || "Empty file"}</Text>
            </Scroll>
          </If>
        </View>}
      </If>
    </View>
  );
}
