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
  chinese: () => boolean;
  beginCapture: () => ((capture: DesignCapture) => boolean) | null;
}) {
  const model = new ViewerModel();
  const resources = signal<Resource[]>([]);
  const managedLaunchSupported = signal(true);
  const runtimeAvailable = signal(true);
  const displayed = signal<Frame | null>(null);
  const pendingDetails = signal<{ capture: DesignCapture; finish: (capture: DesignCapture) => boolean } | null>(null);
  const busy = signal(false);
  const notice = signal("");
  const box = signal({ width: 0, height: 0 });
  let viewer: string | null = null;
  let selectedResource: string | null = null;
  let disposed = false;
  const current = () => !disposed && props.sdk.active();
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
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
      if (current()) notice.set(error instanceof Error ? error.message : label("预览暂不可用。", "Preview unavailable."));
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
    if (!frame || frame.resource_id !== resourceId) throw new Error(label("预览画面无效。", "Invalid preview frame."));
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
    const finish = props.beginCapture();
    if (!finish) return;
    void run(async () => {
      const result = await rpc<DesignCapture>({ action: "capture", viewer_id: id, request: {
        resource_id: frame.resource_id, frame: frame.frame, ...point,
      } });
      if (!current() || viewer !== id || displayed() !== frame) return;
      if (result.screenshot.status === "unavailable") {
        pendingDetails.set({ capture: result, finish });
        return;
      }
      attach(result, finish);
    });
  }

  function attach(capture: DesignCapture, finish: (capture: DesignCapture) => boolean) {
    if (!finish(capture)) notice.set(label("草稿已变更或附件已满，请重新点选。", "The draft changed or is full. Select the element again."));
  }

  void run(list);
  return (
    <View class="gap-2 border-b border-border p-2" testID="design-preview">
      <Text>{label("网页反馈", "Website feedback")}</Text>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={busy()} onPress={() => void run(refresh)} label={label("刷新预览", "Refresh preview")} />
        <Each of={resources()} key={(resource) => resource.resource_id}>{(resource, index) => (
          <PanelAction disabled={busy()} onPress={() => void run(() => open(resource()))}>
            <Text>{() => resource().redaction === "pending"
              ? label("确认可显示预览", "Confirm preview is safe to display")
              : label(`打开预览 ${index() + 1}`, `Open preview ${index() + 1}`)}</Text>
          </PanelAction>
        )}</Each>
      </View>
      <If when={!busy() && !resources().length && !notice()}>
        <PanelStatus message={!managedLaunchSupported()
          ? label("此平台暂不支持启动受管原型。", "This platform cannot start managed prototypes.")
          : runtimeAvailable()
            ? label("本会话暂无受管原型预览。", "This conversation has no managed prototype preview.")
            : label("原型预览运行时不可用。", "The prototype preview runtime is unavailable.")} />
      </If>
      <If when={notice()}><PanelStatus message={notice()} /></If>
      <If when={pendingDetails()}>{(pending) => (
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelStatus message={label("截图不可用。", "Screenshot unavailable.")} />
          <PanelAction onPress={() => {
            const { capture, finish } = pending();
            pendingDetails.set(null);
            attach(capture, finish);
          }} label={label("保留元素描述", "Keep element details")} />
          <PanelAction onPress={() => pendingDetails.set(null)} label={label("重新点选", "Select again")} />
        </View>
      )}</If>
      <If when={displayed()}>{(frame) => (
        <View class="h-60 overflow-hidden bg-muted" testID="design-preview-frame"
          onLayout={({ bounds }) => box.set(bounds.size)}
          onPress={(event) => { if (event.clickCount > 0) pick(event.position); }}>
          <Image class="flex-1 w-full" style={{ objectFit: "contain" }} src={frame().src}
            accessibilityLabel={label("点选原型元素以附加到反馈", "Select a prototype element to attach it to feedback")} />
        </View>
      )}</If>
    </View>
  );
}
