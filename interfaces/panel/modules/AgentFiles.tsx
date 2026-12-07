import { cleanup, horizontalSizeClass, List, signal, Text, View } from "nsh";
import { PANEL_CARD, PanelAction, PanelInput } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";

type WorkspaceFile = { filename: string; size_bytes: number | null };
const FIXED_FILES = ["SOUL.md", "IDENTITY.md", "AGENTS.md", "TOOLS.md", "HEARTBEAT.md"];

export function AgentFiles(props: { sdk: PanelSdk; agentId: string; chinese: () => boolean }) {
  const { sdk, agentId } = props;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const files = signal<WorkspaceFile[] | null>(null);
  const selected = signal<string | null>(null);
  const content = signal<string | null>(null);
  const draft = signal<string | null>(null);
  const reading = signal(false);
  const writing = signal(false);
  const acknowledged = signal(false);
  const saved = signal(false);
  const listError = signal<string | null>(null);
  const fileError = signal<string | null>(null);
  const compact = () => horizontalSizeClass() === "compact";
  const dirty = () => draft() !== null && draft() !== content();
  let operation = 0;
  cleanup(() => { operation++; });
  const current = (token: number) => token === operation && sdk.active();

  function message(cause: unknown, fallback: string) {
    return cause instanceof RpcError && cause.code === -32000
      ? label("需要管理员权限才能访问工作区文件。", "Workspace file access requires administrator permission.")
      : fallback;
  }

  async function readContent(filename: string) {
    const result = await sdk.invoke("agents.files.get", { agent_id: agentId, filename }) as { filename: string; content: string };
    if (result.filename !== filename || typeof result.content !== "string") throw new Error("File mismatch");
    return result.content;
  }

  async function loadFiles(token: number) {
    listError.set(null);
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
        listError.set(message(cause, label("无法加载工作区文件。", "Could not list workspace files.")));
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
    fileError.set(null);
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
        listError.set(message(cause, label("无法创建文件。请重新加载列表后重试。", "Could not create this file. Reload the list before retrying.")));
      } else {
        fileError.set(message(cause, label("无法读取文件。", "Could not read this file.")));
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
    fileError.set(null);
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
        ? label("已保存文件，但无法重新读取。", "File saved. Could not reload it.")
        : label("未能确认文件保存。", "Could not confirm the save.")));
    } finally {
      if (current(token)) writing.set(false);
    }
  }

  void list();
  return <View class={`flex-1 min-h-0 gap-3 ${compact() ? "" : "flex-row"}`}>
    <If when={!compact() || !selected()}>
      <View class={`${PANEL_CARD} min-h-0 gap-2 p-3 ${compact() ? "flex-1" : "w-64 shrink-0"}`}>
        <Text class="font-semibold text-foreground">{label("工作区文件", "Workspace files")}</Text>
        <List each={files() ?? []} class="flex-1" keyExtractor={(file) => file.filename} empty={
          <If when={listError()} else={<Text class="text-muted-foreground">{label("正在加载工作区文件…", "Loading workspace files…")}</Text>}>
            {(failure) => <View class="gap-2">
              <Text class="text-destructive">{failure()}</Text>
              <PanelAction disabled={writing() || dirty() || acknowledged()} onPress={() => void list()}>
                <Text>{label("重试加载工作区文件", "Retry workspace files")}</Text>
              </PanelAction>
            </View>}
          </If>
        }>{(file) => <View class="mb-1 gap-1">
          <PanelAction class="w-full justify-between" selected={selected() === file().filename}
            disabled={writing() || dirty() || acknowledged()}
            accessibilityLabel={file().size_bytes === null ? label(`创建 ${file().filename}`, `Create ${file().filename}`)
              : label(`打开文件 ${file().filename}`, `Open file ${file().filename}`)}
            onPress={() => void open(file().filename, file().size_bytes === null)}>
            <Text class="min-w-0 flex-1 truncate">{file().filename}</Text>
            <Text class="shrink-0 text-xs text-muted-foreground">{file().size_bytes === null ? label("创建", "Create") : label(`${file().size_bytes} 字节`, `${file().size_bytes} bytes`)}</Text>
          </PanelAction>
        </View>}</List>
      </View>
    </If>
    <If when={selected()} else={<If when={!compact()}>
      <View class={`${PANEL_CARD} flex-1 items-center justify-center p-3`}>
        <Text class="text-muted-foreground">{label("选择一个文件以查看或编辑。", "Select a file to view or edit.")}</Text>
      </View>
    </If>}>
      {(filename) => <View class={`${PANEL_CARD} min-w-0 min-h-0 flex-1 gap-2 p-3`}>
        <View class="flex-row items-center gap-2">
          <If when={compact()}>
            <PanelAction disabled={writing() || dirty() || acknowledged()} onPress={() => { operation++; clearEditor(); }}>
              <Text>{label("全部文件", "All files")}</Text>
            </PanelAction>
          </If>
          <Text class="flex-1 font-mono font-semibold text-foreground">{filename()}</Text>
        </View>
        <If when={reading()}><Text class="text-muted-foreground">{label("正在读取文件…", "Loading file…")}</Text></If>
        <If when={fileError()} else={<If when={saved()}><Text class="text-primary">{label("已保存文件。", "File saved.")}</Text></If>}>
          {(failure) => <Text class="text-destructive">{failure()}</Text>}
        </If>
        <If when={content() !== null}>
          <PanelInput value={draft() ?? content() ?? ""} onChange={({ value }) => { draft.set(value); saved.set(false); }}
            readonly={writing() || acknowledged()} multiline submitBehavior="newline" autoCorrect={false} autoCapitalize="none"
            accessibilityLabel={label("工作区文件内容", "Workspace file contents")} class="flex-1 font-mono" />
          <View class="flex-row justify-end gap-2">
            <PanelAction disabled={writing() || acknowledged() || !dirty()} onPress={() => { draft.set(null); fileError.set(null); }}>
              <Text>{label("取消", "Cancel")}</Text>
            </PanelAction>
            <PanelAction tone="primary" busy={writing()} disabled={writing() || acknowledged() || !dirty()} onPress={() => void save(filename())}>
              <Text class="text-primary-foreground">{writing() ? label("正在保存…", "Saving…") : label("保存", "Save")}</Text>
            </PanelAction>
          </View>
        </If>
        <If when={fileError() && (content() === null || acknowledged())}>
          <PanelAction disabled={writing() || reading()} onPress={() => void (acknowledged() ? save(filename(), true) : open(filename()))}>
            <Text>{label("重试读取文件", "Retry reading file")}</Text>
          </PanelAction>
        </If>
        <If when={fileError() && acknowledged()}>
          <PanelAction disabled={writing()} onPress={() => void list()}>
            <Text>{label("返回文件列表", "Return to file list")}</Text>
          </PanelAction>
        </If>
      </View>}
    </If>
  </View>;
}
