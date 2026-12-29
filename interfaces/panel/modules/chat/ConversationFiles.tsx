import { type Translator, messageSignal } from "../../i18n";
import { cleanup, effect, Image, openUrl, Scroll, signal, Text, View } from "nsh";
import { TextView } from "nsh/base";
import { PanelAction, PanelEmpty, PanelStatus } from "../../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { officeMemory, sameKey, sheetPermission, type Receipt, type ResourceKey } from "./workbenchDraft";
import { conversationFileHost, downloadConversationFile, exportConversationArtifact } from "./conversationExport";
import { ProjectWorkspace } from "../ProjectWorkspace";

type Artifact = {
  id: string;
  filename: string;
  size: number;
  text_preview: boolean;
  image_preview?: boolean;
  browser_preview?: boolean;
};

type TextPreview = {
  id: string;
  mime_type?: string;
  content: string;
  truncated: boolean;
};

type Preview = { kind: "text"; text: TextPreview } | { kind: "image"; src: string };

function isMarkdown(mime: string | undefined) {
  const mediaType = mime?.split(";", 1)[0]?.trim().toLowerCase();
  return mediaType === "text/markdown" || mediaType === "text/x-markdown";
}

export { exportConversationArtifact, saveConversationMarkdown } from "./conversationExport";

export function createConversationFiles(t: Translator, sdk: PanelSdk, session: () => string | null, onArrival?: (count: number) => void) {
  const rows = signal<Artifact[] | null>(null);
  const failure = messageSignal(t);
  let scope: { key: string; connection: object; known: Set<string> | null; loading: boolean; pending: boolean } | null = null;
  const active = (current: NonNullable<typeof scope>) =>
    scope === current && session() === current.key && sdk.active() && sdk.connectionScope() === current.connection;

  async function refresh() {
    const current = scope;
    if (!current || !active(current)) return;
    if (current.loading) { current.pending = true; return; }
    current.loading = true;
    try {
      const result = await sdk.invoke("artifacts.summary", { session_key: current.key }) as
        { session_key?: string; items?: Artifact[] } | null;
      if (!active(current)) return;
      if (result?.session_key !== current.key || !Array.isArray(result.items)) throw new Error();
      const ids = new Set(result.items.map(({ id }) => id));
      const previous = current.known;
      current.known = ids;
      rows.set(result.items);
      failure.set("");
      if (onArrival && previous) {
        const count = [...ids].filter((id) => !previous.has(id)).length;
        if (count) onArrival(count);
      }
    } catch {
      if (!active(current)) return;
      rows.set(null);
      failure.set({ key: "workbench.panel.could_not_load_the_conversation_files", args: undefined });
    } finally {
      current.loading = false;
      if (current.pending && active(current)) { current.pending = false; void refresh(); }
    }
  }

  effect(() => {
    const key = session();
    const connection = sdk.connectionScope();
    if (scope?.key === key && scope.connection === connection) return;
    scope = key === null ? null : { key, connection, known: null, loading: false, pending: false };
    rows.set(null);
    failure.set("");
    if (scope) void refresh();
  });
  cleanup(sdk.on("session.artifact", ({ data }) => {
    if (scope && (data as { session_key?: string } | null)?.session_key === scope.key) void refresh();
  }));
  cleanup(sdk.on("connection.", ({ topic }) => {
    if (scope && (topic === "connection.warning" || topic === "connection.stale")) {
      scope.known = null;
      rows.set(null);
      void refresh();
    }
  }));
  cleanup(() => { scope = null; });
  return { rows, failure, refresh };
}

export function ConversationFiles(props: {
  sessionKey: string;
  projectId?: string | null;
  sdk: PanelSdk;
  files?: ReturnType<typeof createConversationFiles>;
  sheets?: () => void;
  openOffice?: (key: ResourceKey, source?: { revision: string; instance: string }) => void;
  pin?: (id: string) => Promise<void>;
  t: Translator;
}) {
  const workspace = signal(false);
  const showWorkspace = () => workspace() ? props.projectId : null;
  const openingBrowser = signal(false);
  const { rows, failure: listFailure, refresh } = props.files ?? createConversationFiles(props.t, props.sdk, () => props.sessionKey);
  const preview = signal<Preview | null>(null);
  const selected = signal<Artifact | null>(null);
  const failure = messageSignal(props.t);
  const errorMessage = () => failure() || listFailure();
  const downloading = signal(false);
  const pinning = signal(false);
  async function pin(id: string) {
    if (!props.pin || pinning()) return;
    pinning.set(true);
    try {
      await props.pin(id);
    } finally {
      if (active()) pinning.set(false);
    }
  }
  const exporting = signal(false);
  const exportStatus = messageSignal(props.t);
  let disposed = false;
  let previewRequest = 0;

  const active = () => !disposed && props.sdk.active();
  type Source = { artifact_id: string; key: ResourceKey; revision: string };
  const sources = signal<(Source & { instance: string })[]>([]);
  const importing = signal(false);
  const allowed = (kind: ResourceKey["kind"]) => !!props.openOffice && sheetPermission(props.sdk, props.sessionKey, "workbench.import", kind);
  const source = (id: string) => {
    const matches = sources().filter(item => item.artifact_id === id);
    return matches.length === 1 && allowed(matches[0].key.kind) ? matches[0] : null;
  };
  const kindFor = (name: string): ResourceKey["kind"] | null => /\.csv$/i.test(name) ? "sheet" : /\.(md|markdown)$/i.test(name) ? "document" : null;
  let lookup = 0;
  effect(() => {
    const request = ++lookup, session = props.sessionKey, scope = props.sdk.connectionScope();
    sources.set([]);
    if (!rows()?.length || !(allowed("sheet") || allowed("document"))) return;
    void props.sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }).then(value => {
      if (active() && lookup === request && scope === props.sdk.connectionScope()) {
        const result = value as { exports?: Source[]; session_instance: string };
        if (result.session_instance) sources.set((result.exports ?? []).filter(item => item.key.session === session)
          .map(item => ({ ...item, instance: result.session_instance })));
      }
    }).catch(() => { if (active() && lookup === request) failure.set({ key: "workbench.panel.cannot_load_source_records", args: undefined }); });
  });
  async function importOffice(row: Artifact) {
    const kind = kindFor(row.filename), session = props.sessionKey, scope = props.sdk.connectionScope();
    if (!kind || !allowed(kind) || importing()) return;
    const current = () => active() && scope === props.sdk.connectionScope() && session === props.sessionKey && allowed(kind);
    importing.set(true); failure.set("");
    try {
      const { session_instance } = await props.sdk.invokeOnConnection("workbench.list", { session, presentation: "editor" }) as { session_instance: string };
      if (!current() || !session_instance) return;
      const format = kind === "sheet" ? "csv" : "markdown";
      const memory = officeMemory(props.sdk, session, session_instance, "import", { kind, id: row.id }, format);
      if (!memory) return;
      const previous = memory.importing;
      const request = memory.importing ??= {
        key: { session, kind, id: newIdempotencyKey() }, request_id: newIdempotencyKey(), session_instance
      };
      let receipt = previous ? await props.sdk.invokeOnConnection("workbench.receipt", {
        key: request.key, request_id: request.request_id
      }) as Receipt | null : null;
      if (!current()) return;
      if (!receipt) receipt = await props.sdk.invokeOnConnection("workbench.import", { ...request, artifact_id: row.id, format }) as Receipt;
      if (!current()) return;
      if (!sameKey(receipt?.key, request.key) || receipt.request_id !== request.request_id || receipt.revision !== "1") throw new Error();
      if (memory.importing === request) memory.importing = undefined;
      props.openOffice?.(request.key);
    } catch { if (current()) failure.set({ key: "workbench.panel.import_failed_check_the_file_and_retry", args: undefined }); }
    finally { if (active()) importing.set(false); }
  }
  const imageSource = () => {
    const current = preview();
    return current?.kind === "image" ? current.src : null;
  };
  const textPreview = () => {
    const current = preview();
    return current?.kind === "text" ? current.text : null;
  };
  function clearPreview() {
    ++previewRequest;
    preview.set(null);
    selected.set(null);
  }

  function failImage(src: string) {
    if (!active() || imageSource() !== src) return;
    clearPreview();
    failure.set({ key: "workbench.panel.could_not_preview_this_file", args: undefined });
  }

  effect(() => {
    const items = rows();
    const id = selected()?.id;
    if (id && !items?.some((item) => item.id === id)) clearPreview();
  });

  async function open(row: Artifact) {
    if (!row.text_preview && !row.image_preview) return;
    const ticket = ++previewRequest;
    selected.set(row);
    preview.set(null);
    failure.set("");
    try {
      const params = { session_key: props.sessionKey, id: row.id };
      if (row.image_preview) {
        const result = await props.sdk.invoke("artifacts.read_image", params) as
          { id?: string; mime_type?: string; size?: number; data?: string } | null;
        if (!active() || ticket !== previewRequest) return;
        if (result?.id !== row.id || result.size !== row.size ||
            (result.mime_type !== "image/png" && result.mime_type !== "image/jpeg") ||
            typeof result.data !== "string" || result.data.length !== 4 * Math.ceil(row.size / 3) ||
            !/^[A-Za-z0-9+/]+={0,2}$/.test(result.data)) throw new Error();
        preview.set({ kind: "image", src: `data:${result.mime_type};base64,${result.data}` });
      } else {
        const result = await props.sdk.invoke("artifacts.read_text", params) as TextPreview | null;
        if (!active() || ticket !== previewRequest) return;
        if (result?.id !== row.id || typeof result.content !== "string") throw new Error();
        preview.set({ kind: "text", text: result });
      }
    } catch (error) {
      if (!active() || ticket !== previewRequest) return;
      clearPreview();
      if (error instanceof RpcError && error.code === RESOURCE_NOT_FOUND) {
        rows.set(null);
        void refresh();
      }
      failure.set({ key: "workbench.panel.could_not_preview_this_file", args: undefined });
    }
  }

  async function exportConversation(format: "html" | "markdown") {
    if (!active() || exporting()) return;
    exporting.set(true);
    exportStatus.set("");
    try {
      const filename = await exportConversationArtifact(props.sdk, props.sessionKey, format);
      if (active()) exportStatus.set({ key: "workbench.panel.exported_filename", args: { filename } });
    } catch (error) {
      if (active()) exportStatus.set(error instanceof RpcError
        ? error.message : { key: "workbench.panel.the_export_could_not_be_confirmed_check_the_file_list", args: undefined });
    } finally {
      if (active()) {
        await refresh();
        if (active()) exporting.set(false);
      }
    }
  }

  const output = conversationFileHost();
  const nativeSave = !!output.saveNativeArtifact;

  async function openInBrowser(row: Artifact) {
    const origin = props.sdk.connection().browser_origin;
    if (!active() || !origin || !row.browser_preview || openingBrowser()) return;
    openingBrowser.set(true);
    failure.set("");
    try {
      const result = await props.sdk.invoke("artifacts.list", { session_key: props.sessionKey }) as
        { session_key?: string; items?: { id: string; url: string }[] } | null;
      if (!active() || props.sdk.connection().browser_origin !== origin) return;
      const url = result?.session_key === props.sessionKey && result.items?.find(({ id }) => id === row.id)?.url;
      if (typeof url !== "string" || !url.startsWith("/artifact/")) throw new Error();
      const { opened } = await openUrl(`${origin}${url}`);
      if (!opened) throw new Error();
    } catch {
      if (active()) failure.set({ key: "workbench.panel.could_not_open_this_document_in_a_browser", args: undefined });
    } finally {
      if (active()) openingBrowser.set(false);
    }
  }

  async function download(row: Artifact) {
    if (!active() || downloading()) return;
    downloading.set(true);
    failure.set("");
    try {
      await downloadConversationFile(output, { session_key: props.sessionKey, id: row.id, size: row.size });
    } catch {
      if (active()) failure.set(nativeSave ? { key: "workbench.panel.could_not_save_this_file", args: undefined }
        : { key: "workbench.panel.could_not_download_this_file", args: undefined });
    } finally {
      if (active()) downloading.set(false);
    }
  }

  cleanup(() => { disposed = true; });

  return (
    <View class="min-h-0 flex-1 gap-2 p-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={props.sheets}><PanelAction label={props.t("workbench.panel.sheets")} onPress={() => props.sheets?.()} /></If>
        <If when={props.projectId}>
          <PanelAction onPress={() => workspace.set(!workspace())}
            label={showWorkspace() ? props.t("workbench.panel.published_files") : props.t("workbench.panel.project_workspace")} />
        </If>
        <If when={!showWorkspace()}>
          <PanelAction label={props.t("workbench.panel.refresh")} accessibilityLabel={props.t("workbench.panel.refresh_conversation_files")}
            onPress={() => { failure.set(""); void refresh(); }} />
          <PanelAction label={props.t("workbench.panel.export_html")} disabled={exporting()} onPress={() => void exportConversation("html")} />
          <PanelAction label={props.t("workbench.panel.export_markdown")} disabled={exporting()} onPress={() => void exportConversation("markdown")} />
        </If>
      </View>
      <If when={!showWorkspace()}>
        <If when={errorMessage()}>{(error) => <PanelStatus error message={error()} />}</If>
        <If when={exportStatus()}>{(status) => <PanelStatus message={status()} />}</If>
        <If when={selected()} else={
          <Scroll class="flex-1" scrollbar>
            <If when={!errorMessage() && rows() === null}>
              <PanelStatus message={props.t("workbench.panel.loading_files")} />
            </If>
            <If when={rows()?.length === 0}>
              <PanelEmpty text={props.t("workbench.panel.no_files_in_this_conversation")} />
            </If>
            <Each of={rows() ?? []} key={(row) => row.id}>
              {(row) => (
                <View class="gap-2 border-b border-border py-2">
                  <View class="min-w-0">
                    <Text>{row().filename}</Text>
                    <Text class="text-muted-foreground">{props.t("workbench.panel.bytes", { count: row().size })}</Text>
                  </View>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <If when={row().text_preview || row().image_preview}>
                      <PanelAction label={props.t("workbench.panel.preview")} accessibilityLabel={props.t("workbench.panel.preview_filename", { filename: row().filename })}
                        onPress={() => void open(row())} />
                    </If>
                    <If when={row().browser_preview && props.sdk.connection().browser_origin}>
                      <PanelAction label={props.t("workbench.panel.open_in_browser")}
                        accessibilityLabel={props.t("workbench.panel.open_filename_in_browser", { filename: row().filename })}
                        disabled={openingBrowser()} onPress={() => void openInBrowser(row())} />
                    </If>
                    <If when={!!props.pin}>
                      <PanelAction label={props.t("workbench.panel.pin")} accessibilityLabel={props.t("workbench.panel.pin_filename", { filename: row().filename })}
                        disabled={pinning()} onPress={() => void pin(row().id)} />
                    </If>
                    <If when={nativeSave || !!output.downloadArtifact}>
                      <PanelAction label={nativeSave ? props.t("workbench.panel.save_as") : props.t("workbench.panel.download")}
                        accessibilityLabel={nativeSave ? props.t("workbench.panel.save_as_filename", { filename: row().filename }) : props.t("workbench.panel.download_filename", { filename: row().filename })}
                        disabled={downloading()} onPress={() => void download(row())} />
                    </If>
                  </View>
                  <If when={source(row().id)}>{item =>
                    <PanelAction label={props.t("workbench.panel.open_source_v_revision", { revision: String(item().revision) })}
                      accessibilityLabel={props.t("chat_controls.open_source", { filename: row().filename })}
                      onPress={() => props.openOffice?.(item().key, item())} />
                  }</If>
                  <If when={kindFor(row().filename) && allowed(kindFor(row().filename)!)}>
                    <PanelAction label={props.t("workbench.panel.import_to_edit")} disabled={importing()}
                      onPress={() => void importOffice(row())} />
                  </If>
                </View>
              )}
            </Each>
          </Scroll>
        }>
          {(file) => (
            <View class="flex-1 gap-2">
              <PanelAction class="self-start" onPress={clearPreview} label={props.t("workbench.panel.back_to_files")} />
              <Text class="font-medium">{file().filename}</Text>
              <If when={preview() === null}><PanelStatus message={props.t("workbench.panel.loading_preview")} /></If>
              <If when={imageSource()}>
                {(src) => (
                  <Image src={src()} accessibilityLabel={props.t("workbench.panel.image_preview_for_filename", { filename: file().filename })}
                    class="flex-1 object-contain"
                    onError={() => failImage(src())} />
                )}
              </If>
              <If when={textPreview()}>
                {(text) => (
                  <Scroll class="flex-1" scrollbar>
                    <If when={isMarkdown(text().mime_type)} else={<Text class="font-mono">{text().content}</Text>}>
                      <TextView markdown={text().content} options={{ html: false, mdx: false }} links="report" selectable />
                    </If>
                    <If when={text().truncated}><PanelStatus message={props.t("workbench.panel.preview_truncated")} /></If>
                  </Scroll>
                )}
              </If>
            </View>
          )}
        </If>
      </If>
      <If when={showWorkspace()}>
        {(id) => <Each of={[id()]} key={(projectId) => projectId}>
          {(projectId) => <ProjectWorkspace sdk={props.sdk} projectId={projectId()} t={props.t} />}
        </Each>}
      </If>
    </View>
  );
}
