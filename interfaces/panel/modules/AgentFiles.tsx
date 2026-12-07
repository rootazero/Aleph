import { cleanup, List, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelInput } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";

type WorkspaceFile = { filename: string; size_bytes: number };
const FIXED_FILES = ["SOUL.md", "IDENTITY.md", "AGENTS.md", "TOOLS.md", "HEARTBEAT.md"] as const;

export function AgentFiles(props: { sdk: PanelSdk; agentId: string }) {
  const { sdk, agentId } = props;
  const files = signal<WorkspaceFile[] | null>(null);
  const missing = signal<string[]>([]);
  const selected = signal<string | null>(null);
  const content = signal<string | null>(null);
  const draft = signal<string | null>(null);
  const loading = signal(false);
  const saving = signal(false);
  const saved = signal(false);
  const error = signal<string | null>(null);
  let operation = 0;
  cleanup(() => { operation++; });

  function message(cause: unknown, fallback: string) {
    return cause instanceof RpcError && cause.code === -32000
      ? "Workspace file access requires administrator permission."
      : fallback;
  }

  async function readContent(filename: string) {
    const result = (await sdk.invoke("agents.files.get", { agent_id: agentId, filename })) as { filename: string; content: string };
    if (result.filename !== filename || typeof result.content !== "string") throw new Error("File mismatch");
    return result.content;
  }

  async function list() {
    const current = ++operation;
    selected.set(null);
    content.set(null);
    draft.set(null);
    saved.set(false);
    files.set(null);
    missing.set([]);
    error.set(null);
    loading.set(true);
    try {
      const result = await sdk.invoke("agents.files.list", { agent_id: agentId, include_missing_identity_files: true }) as {
        files: WorkspaceFile[];
        missing_identity_files?: string[];
      };
      if (current === operation && sdk.active()) {
        const present = new Set(result.files.map((file) => file.filename));
        files.set(result.files);
        missing.set([...new Set([...(result.missing_identity_files ?? []), ...FIXED_FILES.filter((filename) => !present.has(filename))])]);
      }
    } catch (cause) {
      if (current === operation && sdk.active()) error.set(message(cause, "Could not list workspace files."));
    } finally {
      if (current === operation && sdk.active()) loading.set(false);
    }
  }

  async function open(filename: string, create = false) {
    if (saving()) return;
    const current = ++operation;
    selected.set(filename);
    content.set(null);
    error.set(null);
    loading.set(true);
    saving.set(create);
    try {
      if (create) {
        const result = await sdk.invoke("agents.files.set", {
          agent_id: agentId, filename, content: "", create_only: true,
        }) as { success: boolean };
        if (result.success !== true) throw new Error("Creation unconfirmed");
        if (current !== operation || !sdk.active()) return;
        saved.set(true);
      }
      const value = await readContent(filename);
      if (current === operation && sdk.active()) content.set(value);
    } catch (cause) {
      if (current === operation && sdk.active()) error.set(message(cause,
        create && !saved() ? "Could not create this file. Reload the list before retrying." : "Could not read this file."));
    } finally {
      if (current === operation && sdk.active()) {
        loading.set(false);
        saving.set(false);
      }
    }
  }

  async function save(filename: string) {
    const value = draft();
    if (saving() || value === null || value === content()) return;
    const current = ++operation;
    saving.set(true);
    saved.set(false);
    error.set(null);
    try {
      const result = (await sdk.invoke("agents.files.set", { agent_id: agentId, filename, content: value })) as { success: boolean };
      if (result.success !== true) throw new Error("Save unconfirmed");
      if (current !== operation || !sdk.active()) return;
      saved.set(true);
      const stored = await readContent(filename);
      if (current !== operation || !sdk.active()) return;
      content.set(stored);
      draft.set(null);
    } catch (cause) {
      if (current === operation && sdk.active()) {
        error.set(message(cause, saved() ? "File saved. Could not reload it." : "Could not confirm the save."));
      }
    } finally {
      if (current === operation && sdk.active()) saving.set(false);
    }
  }

  void list();
  return (
    <View class="flex-1 gap-2">
      <If when={selected()} else={<View class="flex-1 gap-2">
        <If when={missing().length > 0}>
          <View class="flex-row flex-wrap gap-2">
            <Each of={missing()} key={(filename) => filename}>
              {(filename) => <Button onPress={() => void open(filename(), true)}><Text>Create {filename()}</Text></Button>}
            </Each>
          </View>
        </If>
        <If when={error()}><Button disabled={loading()} onPress={() => void list()}><Text>Retry workspace files</Text></Button></If>
        <List
          each={files() ?? []}
          keyExtractor={(file) => file.filename}
          class="flex-1"
          empty={<Text class="text-muted-foreground">{loading() ? "Loading workspace files…" : error() ?? "No workspace files"}</Text>}
        >
          {(file) => <Button onPress={() => void open(file().filename)} accessibilityLabel={`Open file ${file().filename}`}>
            <Text class="flex-1 text-foreground">{file().filename}</Text>
            <Text class="text-muted-foreground">{file().size_bytes} bytes</Text>
          </Button>}
        </List>
      </View>}>
        {(filename) => <View class="flex-1 gap-2">
          <View class="flex-row items-center gap-2">
            <Button disabled={saving()} onPress={() => void list()}><Text>All files</Text></Button>
            <Text class="flex-1 font-semibold text-foreground">{filename()}</Text>
            <If when={content() !== null && draft() === null}>
              <Button onPress={() => { saved.set(false); error.set(null); draft.set(content()); }}><Text>Edit</Text></Button>
            </If>
          </View>
          <If when={loading()}><Text class="text-muted-foreground">Loading file…</Text></If>
          <If when={error()} else={<If when={saved()}><Text class="text-muted-foreground">File saved.</Text></If>}>
            <Text class="text-destructive">{error()}</Text>
          </If>
          <If when={draft() !== null} else={<If when={content() !== null}>
            <Scroll class="flex-1">
              <Text class="font-mono text-foreground">{content() || "Empty file"}</Text>
            </Scroll>
          </If>}>
            <PanelInput
              value={draft() ?? ""}
              onChange={({ value }) => draft.set(value)}
              readonly={saving()}
              multiline
              accessibilityLabel="Workspace file contents"
              class="flex-1 rounded-(--radius) border border-input px-3 py-2 font-mono text-foreground"
            />
            <View class="flex-row gap-2">
              <Button disabled={saving() || draft() === content()} onPress={() => void save(filename())}>
                <Text>{saving() ? "Saving…" : "Save"}</Text>
              </Button>
              <Button disabled={saving()} onPress={() => { draft.set(null); error.set(null); }}><Text>Cancel</Text></Button>
            </View>
          </If>
        </View>}
      </If>
    </View>
  );
}
