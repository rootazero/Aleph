import { cleanup, computed, host, Image, platform, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { archiveImageSource, archiveImageSupported, archiveRecords, archiveToolFields } from "./SessionArchiveFormat";
import { PanelAction, PanelEmpty, PanelSection, PanelStatus, PanelTabs } from "../ui";
import type { PanelSdk } from "./sdk";

type Preview = { session_id: string; text: string; truncated: boolean };
type Attachment = { attachment_id: string; filename: string; mime_type: string; size_bytes: number };
type AttachmentList = { session_id: string; attachments: Attachment[] };
type Section = "transcript" | "tool_outputs" | "attachments";
const roleClass: Record<string, string> = {
  user: "font-semibold text-primary",
  assistant: "font-semibold text-foreground",
  system: "font-semibold text-muted-foreground",
};

export function SessionArchivePreview(props: {
  sdk: PanelSdk;
  sessionId: string;
  onClose?: () => void;
  chinese?: () => boolean;
  onChatOpened: () => void;
}) {
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const result = signal<Preview | null>(null);
  const attachments = signal<Attachment[] | null>(null);
  const section = signal<Section>("transcript");
  const busy = signal(false);
  const error = signal(false);
  const navigationFailed = signal(false);
  const downloading = signal(false);
  const downloadFailed = signal(false);
  const nativeSave = PanelModel.nativeArtifactSaveAvailable();
  const image = signal<{ id: string; src?: string; failed?: boolean } | null>(null);
  const records = computed(() => {
    const value = result();
    const tools = section() === "tool_outputs";
    return value ? archiveRecords(value.text, tools, value.truncated).map((record) => ({
      ...record, fields: tools ? archiveToolFields(record.body) : [],
    })) : [];
  });
  let alive = true;
  let attempt = 0;
  cleanup(() => { alive = false; });
  cleanup(props.sdk.onInvalidate(() => { attempt += 1; busy.set(false); image.set(null); downloading.set(false); }));

  async function read(next = section()) {
    if (!props.sdk.active()) return;
    const request = ++attempt;
    const current = () => alive && request === attempt && props.sdk.active();
    image.set(null);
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
      if (!current()) return;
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
      if (current()) error.set(true);
    } finally {
      if (current()) busy.set(false);
    }
  }

  async function showImage(file: Attachment) {
    if (!props.sdk.active() || !archiveImageSupported(file.mime_type, file.size_bytes)) return;
    const request = { id: file.attachment_id };
    image.set(request);
    const current = () => alive && image() === request && props.sdk.active();
    try {
      const chunk = await props.sdk.invoke("memory.sessions.preview", {
        session_id: props.sessionId, section: "attachment_chunk", attachment_id: file.attachment_id, offset: 0,
      });
      if (current()) image.set({ ...request, src: archiveImageSource(chunk, file) });
    } catch {
      if (current()) image.set({ ...request, failed: true });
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
        <If when={props.onClose}>
          <PanelAction tone="quiet" onPress={() => props.onClose?.()} label={t("Back to session history", "返回会话历史")} />
        </If>
        <PanelAction onPress={openChat} disabled={!result() && !attachments()} label={t("Open in Chat", "在聊天中打开")} />
      </View>
      <If when={navigationFailed()}><PanelStatus error message={t("Chat is unavailable.", "无法打开聊天。")} /></If>
      <PanelTabs label={t("Archive details", "归档详情")} selected={section()}
        select={(next: Section) => { if (section() !== next) void read(next); }}
        items={[
          { key: "transcript", label: t("Transcript", "对话记录") },
          { key: "tool_outputs", label: t("Tool outputs", "工具输出") },
          { key: "attachments", label: t("Archived attachments", "归档附件") },
        ]} />
      <Text class="text-lg text-foreground">{section() === "transcript" ? t("Archived transcript", "归档对话记录") : section() === "tool_outputs" ? t("Archived tool outputs", "归档工具输出") : t("Attachments", "附件")}</Text>
      <Text class="text-sm text-muted-foreground">{props.sessionId}</Text>
      <If when={busy()}><PanelStatus message={t("Loading archive preview…", "正在加载会话归档预览…")} /></If>
      <If when={error()}>
        <PanelStatus error message={t("Archive preview is unavailable.", "无法读取会话归档预览。")} />
        <PanelAction class="self-start" onPress={() => void read()} label={t("Retry archive preview", "重试读取归档预览")} />
      </If>
      <If when={attachments()?.length === 0}><PanelEmpty text={t("No attachments were recorded.", "没有保存附件。")} /></If>
      <If when={section() === "attachments" && downloadFailed()}>
        <PanelStatus error message={t("Could not download this attachment.", "无法下载此附件。")} />
      </If>
      <Each of={attachments() ?? []} key={(item) => item.attachment_id}>
        {(item) => <PanelSection gap="gap-1">
          <Text class="text-sm text-foreground">{item().filename}</Text>
          <Text class="text-xs tabular-nums text-muted-foreground">{`${item().mime_type} · ${item().size_bytes} B`}</Text>
          <If when={archiveImageSupported(item().mime_type, item().size_bytes)} else={<Text class="text-sm text-muted-foreground">{t("Inline preview unavailable.", "无法在此处预览。")}</Text>}>
            <PanelAction class="self-start" accessibilityLabel={t(`Preview ${item().filename}`, `预览${item().filename}`)}
              disabled={image()?.id === item().attachment_id && !image()?.failed} onPress={() => void showImage(item())}
              label={t("Preview image", "预览图片")} />
            <If when={image()?.id === item().attachment_id}>
              <If when={image()?.src}>
                <Image class="w-full h-48" style={{ objectFit: "contain" }} src={image()?.src} accessibilityLabel={item().filename}
                  onError={() => {
                    const current = image();
                    if (current?.id === item().attachment_id && current.src) image.set({ id: current.id, failed: true });
                  }} />
              </If>
              <If when={!image()?.src && !image()?.failed}><PanelStatus message={t("Loading image preview…", "正在加载图片预览…")} /></If>
              <If when={image()?.failed}><PanelStatus error message={t("Could not read this archived image.", "无法读取归档图片。")} /></If>
            </If>
          </If>
          <If when={nativeSave || platform.os === "web"}>
            <PanelAction class="self-start" accessibilityLabel={t(`Download ${item().filename}`, `下载${item().filename}`)} disabled={downloading()}
              onPress={() => void download(item())} label={nativeSave ? t("Save as…", "另存为…") : t("Download", "下载")} />
          </If>
        </PanelSection>}
      </Each>
      <If when={result()}>
        <If when={records().length > 0} else={
          <Text class="text-sm text-foreground">{result()?.text || (section() === "transcript" ? t("This archived transcript is empty.", "此归档对话记录为空。") : t("No tool outputs were recorded.", "没有保存工具输出。"))}</Text>
        }>
          <Each of={records()}>
            {(record) => <PanelSection gap="gap-1">
              <Text class={section() === "transcript" ? roleClass[record().title.toLowerCase()] ?? roleClass.assistant : roleClass.assistant}>{record().title}</Text>
              <If when={record().timestamp}><Text class="text-sm text-muted-foreground">{record().timestamp}</Text></If>
              <If when={record().fields.length > 0} else={
                <Text class="text-sm text-foreground">{record().body}</Text>
              }>
                <Each of={record().fields}>
                  {(field) => <View class="gap-1 rounded-md bg-muted p-2">
                    <Text class="text-sm text-muted-foreground">{field().label}</Text>
                    <Text class="font-mono text-sm text-foreground">{field().text}</Text>
                  </View>}
                </Each>
              </If>
            </PanelSection>}
          </Each>
        </If>
        <If when={result()?.truncated}>
          <Text class="text-sm text-muted-foreground">{section() === "transcript"
            ? t("Showing the first 64 KiB of this transcript.", "仅显示对话记录的前 64 KiB。")
            : t("Showing the first 64 KiB of these tool outputs.", "仅显示工具输出的前 64 KiB。")}</Text>
        </If>
      </If>
    </View>
  );
}
