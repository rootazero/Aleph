import { MessageError, messageSignal, type Translator } from "../../i18n";
import { cleanup, Image, signal, Text, View } from "nsh";
import { PanelAction, PanelStatus } from "../../ui";
import { ViewerModel } from "aleph/panel";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import { viewportPoint } from "./viewportPoint";

const PREVIEW_UNAVAILABLE = -32033;
const PERMISSION_DENIED = -32008;

function needsResourceRefresh(error: unknown) {
  return error instanceof RpcError &&
    (error.code === PREVIEW_UNAVAILABLE || error.code === PERMISSION_DENIED);
}

export type DesignCapture = {
  source?: { resource_id: string; revision: number } | { tab_id: string; generation: number; document_epoch: number };
  locator: string;
  page_url: string;
  bounds: { x: number; y: number; width: number; height: number };
  screenshot: { status: "image"; jpeg_base64: string } | { status: "unavailable" };
};

type Resource = { resource_id: string; revision: number; redaction: string };
type Frame = {
  src: string;
  resource_id: string;
  viewport: { width: number; height: number };
  frame: { connection_epoch: number; stream_epoch: number; seq: number };
};

export function DesignPreview(props: {
  sdk: PanelSdk;
  sessionKey: string;
  t: Translator;
  beginCapture: () => ((capture: DesignCapture) => boolean) | null;
}) {
  const model = new ViewerModel();
  const resources = signal<Resource[]>([]);
  const managedLaunchSupported = signal(true);
  const runtimeAvailable = signal(true);
  const displayed = signal<Frame | null>(null);
  const pendingDetails = signal<{ capture: DesignCapture; finish: (capture: DesignCapture) => boolean } | null>(null);
  const busy = signal(false);
  const notice = messageSignal(props.t);
  const box = signal({ width: 0, height: 0 });
  let viewer: string | null = null;
  let selectedResource: string | null = null;
  let disposed = false;
  const current = () => !disposed && props.sdk.active();
  const rpc = <T,>(operation: Record<string, unknown>) => props.sdk.invokeOnConnection("browser.design_preview", {
    session_key: props.sessionKey, operation,
  }) as Promise<T>;
  const closeOnConnection = props.sdk.designPreviewCloser(props.sessionKey);
  const closeViewer = (id: string) => { void closeOnConnection(id).catch(() => {}); };

  function releaseViewer() {
    if (viewer) closeViewer(viewer);
    viewer = null;
  }

  cleanup(() => {
    disposed = true;
    releaseViewer();
  });

  async function run(action: () => Promise<void>) {
    if (!current() || busy()) return;
    busy.set(true);
    pendingDetails.set(null);
    notice.set("");
    try {
      await action();
    } catch (error) {
      if (current()) notice.set(error instanceof MessageError ? error.ref : error instanceof Error ? error.message : { key: "chat.panel.design_preview_preview_unavailable", args: undefined });
    } finally {
      if (current()) busy.set(false);
    }
  }

  async function list() {
    try {
      const result = await rpc<{
        resources: Resource[]; managed_launch_supported?: boolean; runtime_available?: boolean;
      }>({ action: "list" });
      if (current()) {
        resources.set(result.resources);
        managedLaunchSupported.set(result.managed_launch_supported !== false);
        runtimeAvailable.set(result.runtime_available !== false);
      }
    } catch (error) {
      if (current()) {
        resources.set([]);
        selectedResource = null;
        displayed.set(null);
        releaseViewer();
      }
      throw error;
    }
  }

  async function refreshFrame(id: string, resourceId: string) {
    const result = await rpc<{ frame: string }>({ action: "frame", viewer_id: id });
    if (!current() || id !== viewer) return;
    const frame = model.selectionFrame(result.frame) as Frame | null;
    if (!frame || frame.resource_id !== resourceId) throw new MessageError(props.t, { key: "chat.panel.design_preview_invalid_preview_frame", args: undefined });
    displayed.set(frame);
  }

  async function open(resource: Resource) {
    if (resource.redaction === "pending") {
      await rpc({ action: "decide", request: {
        resource_id: resource.resource_id, expected_revision: resource.revision, decision: "safe",
      } });
      if (current()) await list();
      return;
    }
    displayed.set(null);
    releaseViewer();
    selectedResource = resource.resource_id;
    try {
      const result = await rpc<{ viewer_id: string }>({ action: "open", resource_id: resource.resource_id });
      if (!current()) {
        closeViewer(result.viewer_id);
        return;
      }
      viewer = result.viewer_id;
      await refreshFrame(viewer, resource.resource_id);
    } catch (error) {
      releaseViewer();
      if (current() && needsResourceRefresh(error)) {
        await list();
        if (!current() || !selectedSafeResource()) return;
      }
      throw error;
    }
  }

  function selectedSafeResource() {
    const selected = resources().find((resource) => resource.resource_id === selectedResource);
    if (selected?.redaction === "safe") return selected;
    releaseViewer();
    if (!selected) selectedResource = null;
    return null;
  }

  async function refresh() {
    displayed.set(null);
    await list();
    if (!current()) return;
    const selected = selectedSafeResource();
    if (!selected) return;
    if (viewer) {
      try {
        await refreshFrame(viewer, selected.resource_id);
        return;
      } catch (error) {
        releaseViewer();
        if (!current()) return;
        if (!needsResourceRefresh(error)) throw error;
        // Core uses permission denial for viewer IDs whose grants have been removed.
        // List authorizes the conversation again before we request a new viewer.
        await list();
        if (!current()) return;
      }
    }
    const safe = selectedSafeResource();
    if (safe) await open(safe);
  }

  function pick(position: { x: number; y: number }) {
    const frame = displayed();
    const id = viewer;
    if (!frame || !id || !current() || busy()) return;
    const point = viewportPoint(position, box(), frame.viewport);
    if (!point) return;
    const resource = selectedSafeResource();
    if (!resource || resource.resource_id !== frame.resource_id) return;
    const finish = props.beginCapture();
    if (!finish) return;
    void run(async () => {
      const result = await rpc<DesignCapture>({ action: "capture", viewer_id: id, request: {
        resource_id: frame.resource_id, frame: frame.frame, ...point,
      } });
      if (!current() || viewer !== id || displayed() !== frame) return;
      const capture = { ...result, source: { resource_id: frame.resource_id, revision: resource.revision } };
      if (result.screenshot.status === "unavailable") {
        pendingDetails.set({ capture, finish: value => current() && viewer === id && displayed() === frame && finish(value) });
        return;
      }
      attach(capture, finish);
    });
  }

  function attach(capture: DesignCapture, finish: (capture: DesignCapture) => boolean) {
    if (!finish(capture)) notice.set({ key: "chat.panel.design_preview_the_draft_changed_or_is_full", args: undefined });
  }

  void run(list);
  return (
    <View class="gap-2 border-b border-border p-2" testID="design-preview">
      <Text>{props.t("chat.panel.design_preview_website_feedback")}</Text>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={busy()} onPress={() => void run(refresh)} label={props.t("chat.panel.design_preview_refresh_preview")} />
        <Each of={resources()} key={(resource) => resource.resource_id}>{(resource, index) => (
          <PanelAction disabled={busy()} onPress={() => void run(() => open(resource()))}>
            <Text>{() => resource().redaction === "pending"
              ? props.t("chat.panel.design_preview_confirm_preview_is_safe_to_display")
              : props.t("chat.panel.design_preview_open_preview_index", { index: String(index() + 1) })}</Text>
          </PanelAction>
        )}</Each>
      </View>
      <If when={!busy() && !resources().length && !notice()}>
        <PanelStatus message={!managedLaunchSupported()
          ? props.t("chat.panel.design_preview_this_platform_cannot_start_managed_prototypes")
          : runtimeAvailable()
            ? props.t("chat.panel.design_preview_this_conversation_has_no_managed_prototype")
            : props.t("chat.panel.design_preview_the_prototype_preview_runtime_is_unavailable")} />
      </If>
      <If when={notice()}><PanelStatus message={notice()} /></If>
      <If when={pendingDetails()}>{(pending) => (
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus message={props.t("chat.panel.design_preview_screenshot_unavailable")} />
          <PanelAction onPress={() => {
            const { capture, finish } = pending();
            pendingDetails.set(null);
            attach(capture, finish);
          }} label={props.t("chat.panel.design_preview_keep_element_details")} />
          <PanelAction onPress={() => pendingDetails.set(null)} label={props.t("chat.panel.design_preview_select_again")} />
        </View>
      )}</If>
      <If when={displayed()}>{(frame) => (
        <View class="h-60 overflow-hidden bg-muted" testID="design-preview-frame"
          onLayout={({ bounds }) => box.set(bounds.size)}
          onPress={(event) => { if (event.clickCount > 0) pick(event.position); }}>
          <Image class="flex-1 w-full" style={{ objectFit: "contain" }} src={frame().src}
            accessibilityLabel={props.t("chat.panel.design_preview_select_a_prototype_element_to_attach")} />
        </View>
      )}</If>
    </View>
  );
}
