import { type Translator, type MessageRef, messageSignal } from "../../i18n";
import { cleanup, host, Picker, Scroll, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { PanelAction, PanelEmpty, PanelStatus } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { encodeBase64, type DraftPayload } from "./draftAttachments";

const METHOD = "artifacts.tray";
const CHUNK_BYTES = 700 * 1024;
const MAX_BYTES = 50 * 1024 * 1024;
const BASE64_FRAGMENT_BYTES = 64 * 1024;

function fragmentBase64(data: string) {
  const parts: string[] = [];
  for (let offset = 0; offset < data.length; offset += BASE64_FRAGMENT_BYTES) {
    parts.push(data.slice(offset, offset + BASE64_FRAGMENT_BYTES));
  }
  return parts;
}
type TrayItem = { id: string; filename: string; mime_type: string; size: number };

export async function pinTrayFile(sdk: PanelSdk, file: File, active: () => boolean) {
  if (file.size > MAX_BYTES) throw new Error("File is too large for the tray");
  const id = newIdempotencyKey();
  let offset = 0;
  do {
    const end = Math.min(offset + CHUNK_BYTES, file.size);
    const data = encodeBase64(new Uint8Array(await file.slice(offset, end).arrayBuffer()));
    if (!active()) return;
    const response = await sdk.invoke(METHOD, {
      op: "upload", id, filename: file.name, mime_type: file.type, size: file.size, offset, data: fragmentBase64(data),
    }) as { item?: TrayItem | null } | null;
    if (!active()) return;
    if (!response || (end === file.size && response.item?.id !== id)) throw new Error("Tray upload unavailable");
    offset = end;
  } while (offset < file.size);
}

export async function pinTrayDraft(sdk: PanelSdk, payload: DraftPayload) {
  const id = newIdempotencyKey();
  const response = await sdk.invoke(METHOD, {
    op: "upload", id, filename: payload.name, mime_type: payload.mime_type,
    size: atob(payload.data).length, offset: 0, data: fragmentBase64(payload.data),
  }) as { item?: TrayItem } | null;
  if (response?.item?.id !== id) throw new Error("Tray upload unavailable");
}

export async function pinTrayArtifact(sdk: PanelSdk, session: string, id: string) {
  const response = await sdk.invoke(METHOD, { op: "pin_artifact", session_key: session, id }) as { item?: TrayItem } | null;
  if (!response?.item) throw new Error("Tray unavailable");
}

export function WorkspaceTray(props: {
  sdk: PanelSdk;
  t: Translator;
  capacity: () => number;
  attachmentTarget: () => string | null;
  attach: (payload: DraftPayload, size: number) => boolean;
  attached: () => void;
}) {
  const items = signal<TrayItem[] | null>(null);
  const pending = signal(false);
  const notice = messageSignal(props.t);
  let disposed = false;
  const active = () => !disposed && props.sdk.active();
  cleanup(() => { disposed = true; });

  async function refresh() {
    const response = await props.sdk.invoke(METHOD, { op: "list" }) as { items?: TrayItem[] } | null;
    if (!active()) return;
    if (!Array.isArray(response?.items)) throw new Error("Tray unavailable");
    items.set(response.items);
  }

  async function run(action: () => Promise<void>, failure: MessageRef) {
    if (pending() || !active()) return;
    pending.set(true);
    notice.set("");
    try {
      await action();
    } catch {
      if (active()) notice.set(failure);
    } finally {
      if (active()) pending.set(false);
    }
  }

  function load() { return run(refresh, { key: "workbench.panel.could_not_load_the_tray", args: undefined }); }
  void load();

  function pick() {
    return run(async () => {
      const [entry] = await Picker.pickFiles({ multiple: false, limit: 1, maxSize: MAX_BYTES });
      if (!active() || !entry) return;
      if (!entry.file) throw new Error("Tray picker could not read the file");
      await pinTrayFile(props.sdk, entry.file, active);
      if (active()) await refresh();
    }, { key: "workbench.panel.could_not_pin_this_file", args: undefined });
  }

  function download(item: TrayItem) {
    return run(async () => {
      if (PanelModel.nativeArtifactSaveAvailable()) {
        await PanelModel.saveNativeTrayItem(item.id);
        return;
      }
      const response = await host.call("aleph.downloadArtifact", { source: "tray", id: item.id, size: item.size }) as { ok?: boolean } | null;
      if (!response?.ok) throw new Error("Tray download unavailable");
    }, { key: "workbench.panel.could_not_save_this_file", args: undefined });
  }

  function attach(item: TrayItem) {
    const target = props.attachmentTarget();
    if (!target || item.size > props.capacity()) return;
    return run(async () => {
      const row = await props.sdk.invoke(METHOD, { op: "read", id: item.id, offset: 0 }) as
        { filename?: string; size?: number; offset?: number; data?: string[] } | null;
      if (!active() || props.attachmentTarget() !== target) return;
      const data = Array.isArray(row?.data) && row.data.every((part) => typeof part === "string")
        ? row.data.join("") : null;
      if (row?.filename !== item.filename || row.size !== item.size || row.offset !== 0 ||
          data === null || atob(data).length !== item.size ||
          !props.attach({ name: item.filename, mime_type: item.mime_type, data }, item.size)) {
        throw new Error("Attachment unavailable");
      }
      props.attached();
    }, { key: "workbench.panel.could_not_attach_this_file_to_the_draft", args: undefined });
  }

  function remove(item: TrayItem) {
    return run(async () => {
      await props.sdk.invoke(METHOD, { op: "remove", id: item.id });
      if (active()) await refresh();
    }, { key: "workbench.panel.could_not_remove_this_file", args: undefined });
  }

  return (
    <View class="flex-1 min-h-0 gap-2 p-3">
      <View class="flex-row flex-wrap gap-2">
        <PanelAction disabled={pending()} onPress={pick} label={props.t("workbench.panel.pin_a_file")} />
        <PanelAction disabled={pending()} onPress={load} label={props.t("workbench.panel.refresh")} />
      </View>
      <If when={notice()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={!pending() && items()?.length === 0}><PanelEmpty text={props.t("workbench.panel.no_pinned_files")} /></If>
      <Scroll class="min-h-0 flex-1" scrollbar>
        <Each of={items() ?? []} key={(item) => item.id}>
          {(item) => <View class="gap-1 border-b border-border py-2">
            <Text class="text-sm font-semibold text-foreground">{item().filename}</Text>
            <View class="flex-row flex-wrap gap-1">
              <PanelAction accessibilityLabel={props.t("workbench.panel.attach_filename", { filename: String(item().filename) })}
                disabled={pending() || !props.attachmentTarget() || item().size > props.capacity()} onPress={() => attach(item())}
                label={props.t("workbench.panel.attach")} />
              <PanelAction accessibilityLabel={props.t("workbench.panel.save_filename", { filename: String(item().filename) })}
                disabled={pending()} onPress={() => download(item())} label={props.t("workbench.panel.save")} />
              <PanelAction accessibilityLabel={props.t("workbench.panel.unpin_filename", { filename: String(item().filename) })}
                disabled={pending()} onPress={() => remove(item())} label={props.t("workbench.panel.unpin")} />
            </View>
          </View>}
        </Each>
      </Scroll>
    </View>
  );
}
