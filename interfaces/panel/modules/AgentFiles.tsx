import { messageSignal, type Translator, type MessageRef } from "../i18n";
import { cleanup, horizontalSizeClass, List, signal, Text, View } from "nsh";
import { PanelAction, panelCard, PanelEmpty, PanelInput, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";

type WorkspaceFile = { filename: string; size_bytes: number | null };
const FIXED_FILES = ["SOUL.md", "IDENTITY.md", "AGENTS.md", "TOOLS.md", "HEARTBEAT.md"];

export function AgentFiles(props: { sdk: PanelSdk; agentId: string; t: Translator }) {
  const { sdk, agentId } = props;
  const files = signal<WorkspaceFile[] | null>(null);
  const selected = signal<string | null>(null);
  const content = signal<string | null>(null);
  const draft = signal<string | null>(null);
  const reading = signal(false);
  const writing = signal(false);
  const acknowledged = signal(false);
  const saved = signal(false);
  const listError = messageSignal(props.t);
  const fileError = messageSignal(props.t);
  const compact = () => horizontalSizeClass() === "compact";
  const dirty = () => draft() !== null && draft() !== content();
  let operation = 0;
  cleanup(() => { operation++; });
  const current = (token: number) => token === operation && sdk.active();

  function message(cause: unknown, fallback: MessageRef): MessageRef {
    return cause instanceof RpcError && cause.code === -32000
      ? { key: "agents.panel.files_workspace_file_access_requires_administrator_permission", args: undefined }
      : fallback;
  }

  async function readContent(filename: string) {
    const result = await sdk.invoke("agents.files.get", { agent_id: agentId, filename }) as { filename: string; content: string };
    if (result.filename !== filename || typeof result.content !== "string") throw new Error("File mismatch");
    return result.content;
  }

  async function loadFiles(token: number) {
    listError.set("");
    try {
      const result = await sdk.invoke("agents.files.list", { agent_id: agentId, include_missing_identity_files: true }) as {
        files: { filename: string; size_bytes: number }[];
      };
      if (!current(token)) return;
      const byName = new Map(result.files.filter((file) => file.filename.toLowerCase() !== "memory.md")
        .map((file) => [file.filename, file]));
      files.set([...new Set([...FIXED_FILES, ...byName.keys()])]
        .map((filename) => byName.get(filename) ?? { filename, size_bytes: null }));
    } catch (cause) {
      if (current(token)) {
        files.set(null);
        listError.set(message(cause, { key: "agents.panel.files_could_not_list_workspace_files", args: undefined }));
      }
    }
  }

  function clearEditor() {
    selected.set(null);
    content.set(null);
    draft.set(null);
    reading.set(false);
    acknowledged.set(false);
    saved.set(false);
    fileError.set("");
  }

  async function list() {
    const token = ++operation;
    clearEditor();
    files.set(null);
    await loadFiles(token);
  }

  async function confirmContent(filename: string, token: number) {
    const value = await readContent(filename);
    if (current(token)) {
      content.set(value);
      draft.set(null);
      saved.set(acknowledged());
      acknowledged.set(false);
    }
  }

  async function open(filename: string, create = false) {
    if (writing() || dirty() || acknowledged()) return;
    const token = ++operation;
    clearEditor();
    selected.set(filename);
    reading.set(true);
    writing.set(create);
    try {
      if (create) {
        const result = await sdk.invoke("agents.files.set", {
          agent_id: agentId, filename, content: "", create_only: true,
        }) as { success: boolean };
        if (result.success !== true) throw new Error("Creation unconfirmed");
        if (!current(token)) return;
        acknowledged.set(true);
        await loadFiles(token);
        if (!current(token)) return;
      }
      await confirmContent(filename, token);
    } catch (cause) {
      if (!current(token)) return;
      if (create && !acknowledged()) {
        clearEditor();
        files.set(null);
        listError.set(message(cause, { key: "agents.panel.files_could_not_create_this_file_reload", args: undefined }));
      } else {
        fileError.set(message(cause, { key: "agents.panel.files_could_not_read_this_file", args: undefined }));
      }
    } finally {
      if (current(token)) {
        reading.set(false);
        writing.set(false);
      }
    }
  }

  async function save(filename: string, retry = false) {
    if (writing() || (retry ? !acknowledged() : !dirty() || acknowledged())) return;
    const token = ++operation;
    const value = draft();
    writing.set(true);
    saved.set(false);
    fileError.set("");
    try {
      if (!retry) {
        const result = await sdk.invoke("agents.files.set", { agent_id: agentId, filename, content: value }) as { success: boolean };
        if (result.success !== true) throw new Error("Save unconfirmed");
        if (!current(token)) return;
        acknowledged.set(true);
      }
      await confirmContent(filename, token);
    } catch (cause) {
      if (current(token)) fileError.set(message(cause, acknowledged()
        ? { key: "agents.panel.files_file_saved_could_not_reload_it", args: undefined }
        : { key: "agents.panel.files_could_not_confirm_the_save", args: undefined }));
    } finally {
      if (current(token)) writing.set(false);
    }
  }

  void list();
  return <View class={`flex-1 min-h-0 gap-3 ${compact() ? "" : "flex-row"}`}>
    <If when={!compact() || !selected()}>
      <View class={`${panelCard()} min-h-0 gap-2 p-3 ${compact() ? "flex-1" : "w-64 shrink-0"}`}>
        <Text class="text-sm font-semibold text-foreground">{props.t("agents.panel.files_workspace_files")}</Text>
        <List each={files() ?? []} class="flex-1" keyExtractor={(file) => file.filename} empty={
          <If when={listError()} else={<PanelStatus message={props.t("agents.panel.files_loading_workspace_files")} />}>
            {(failure) => <View class="gap-2">
              <PanelStatus error message={failure()} />
              <PanelAction class="self-start" disabled={writing() || dirty() || acknowledged()} onPress={() => void list()}
                label={props.t("agents.panel.files_retry_workspace_files")} />
            </View>}
          </If>
        }>{(file) => <View class="mb-1 gap-1">
          <PanelAction tone="quiet" class="w-full justify-between selected:bg-muted" selected={selected() === file().filename}
            disabled={writing() || dirty() || acknowledged()}
            accessibilityLabel={file().size_bytes === null ? props.t("agents.panel.files_create_filename", { filename: String(file().filename) })
              : props.t("agents.panel.files_open_file_filename", { filename: String(file().filename) })}
            onPress={() => void open(file().filename, file().size_bytes === null)}>
            <Text class="min-w-0 flex-1 truncate text-sm text-foreground">{file().filename}</Text>
            <Text class="shrink-0 text-xs tabular-nums text-muted-foreground">{file().size_bytes === null ? props.t("agents.panel.files_create") : props.t("agents.panel.files_size_bytes_bytes", { size_bytes: String(file().size_bytes) })}</Text>
          </PanelAction>
        </View>}</List>
      </View>
    </If>
    <If when={selected()} else={<If when={!compact()}>
      <View class={`${panelCard()} flex-1 items-center justify-center p-3`}>
        <PanelEmpty text={props.t("agents.panel.files_select_a_file_to_view_or")} />
      </View>
    </If>}>
      {(filename) => <View class={`${panelCard()} min-w-0 min-h-0 flex-1 gap-2 p-3`}>
        <View class="flex-row items-center gap-2">
          <If when={compact()}>
            <PanelAction tone="quiet" disabled={writing() || dirty() || acknowledged()} onPress={() => { operation++; clearEditor(); }}
              label={props.t("agents.panel.files_all_files")} />
          </If>
          <Text class="flex-1 font-mono text-sm font-semibold text-foreground">{filename()}</Text>
        </View>
        <If when={reading()}><PanelStatus message={props.t("agents.panel.files_loading_file")} /></If>
        <If when={fileError()} else={<If when={saved()}><PanelStatus message={props.t("agents.panel.files_file_saved")} /></If>}>
          {(failure) => <PanelStatus error message={failure()} />}
        </If>
        <If when={content() !== null}>
          <PanelInput value={draft() ?? content() ?? ""} onChange={({ value }) => { draft.set(value); saved.set(false); }}
            readonly={writing() || acknowledged()} multiline submitBehavior="newline" autoCorrect={false} autoCapitalize="none"
            accessibilityLabel={props.t("agents.panel.files_workspace_file_contents")} class="flex-1 font-mono" />
          <View class="flex-row justify-end gap-2">
            <PanelAction tone="quiet" disabled={writing() || acknowledged() || !dirty()} onPress={() => { draft.set(null); fileError.set(""); }}
              label={props.t("common.cancel")} />
            <PanelAction tone="primary" busy={writing()} disabled={writing() || acknowledged() || !dirty()} onPress={() => void save(filename())}
              label={writing() ? props.t("agents.panel.files_saving") : props.t("agents.panel.files_save")} />
          </View>
        </If>
        <If when={fileError() && (content() === null || acknowledged())}>
          <PanelAction class="self-start" disabled={writing() || reading()} onPress={() => void (acknowledged() ? save(filename(), true) : open(filename()))}
            label={props.t("agents.panel.files_retry_reading_file")} />
        </If>
        <If when={fileError() && acknowledged()}>
          <PanelAction class="self-start" disabled={writing()} onPress={() => void list()}
            label={props.t("agents.panel.files_return_to_file_list")} />
        </If>
      </View>}
    </If>
  </View>;
}
