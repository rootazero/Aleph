import type { Translator } from "../i18n";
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
  t: Translator;
  onChatOpened: () => void;
}) {
  const { t } = props;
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
          <PanelAction tone="quiet" onPress={() => props.onClose?.()} label={t("archive.panel.back_to_session_history")} />
        </If>
        <PanelAction onPress={openChat} disabled={!result() && !attachments()} label={t("archive.panel.open_in_chat")} />
      </View>
      <If when={navigationFailed()}><PanelStatus error message={t("archive.panel.chat_is_unavailable")} /></If>
      <PanelTabs label={t("archive.panel.archive_details")} selected={section()}
        select={(next: Section) => { if (section() !== next) void read(next); }}
        items={[
          { key: "transcript", label: t("archive.panel.transcript") },
          { key: "tool_outputs", label: t("archive.panel.tool_outputs") },
          { key: "attachments", label: t("archive.panel.archived_attachments") },
        ]} />
      <Text class="text-lg text-foreground">{section() === "transcript" ? t("archive.panel.archived_transcript") : section() === "tool_outputs" ? t("archive.panel.archived_tool_outputs") : t("archive.panel.attachments")}</Text>
      <Text class="text-sm text-muted-foreground">{props.sessionId}</Text>
      <If when={busy()}><PanelStatus message={t("archive.panel.loading_archive_preview")} /></If>
      <If when={error()}>
        <PanelStatus error message={t("archive.panel.archive_preview_is_unavailable")} />
        <PanelAction class="self-start" onPress={() => void read()} label={t("archive.panel.retry_archive_preview")} />
      </If>
      <If when={attachments()?.length === 0}><PanelEmpty text={t("archive.panel.no_attachments_were_recorded")} /></If>
      <If when={section() === "attachments" && downloadFailed()}>
        <PanelStatus error message={t("archive.panel.could_not_download_this_attachment")} />
      </If>
      <Each of={attachments() ?? []} key={(item) => item.attachment_id}>
        {(item) => <PanelSection gap="gap-1">
          <Text class="text-sm text-foreground">{item().filename}</Text>
          <Text class="text-xs tabular-nums text-muted-foreground">{t("archive.panel.mime_size_b", { mime: String(item().mime_type), size: String(item().size_bytes) })}</Text>
          <If when={archiveImageSupported(item().mime_type, item().size_bytes)} else={<Text class="text-sm text-muted-foreground">{t("archive.panel.inline_preview_unavailable")}</Text>}>
            <PanelAction class="self-start" accessibilityLabel={t("archive.panel.preview_filename", { filename: String(item().filename) })}
              disabled={image()?.id === item().attachment_id && !image()?.failed} onPress={() => void showImage(item())}
              label={t("archive.panel.preview_image")} />
            <If when={image()?.id === item().attachment_id}>
              <If when={image()?.src}>
                <Image class="w-full h-48" style={{ objectFit: "contain" }} src={image()?.src} accessibilityLabel={item().filename}
                  onError={() => {
                    const current = image();
                    if (current?.id === item().attachment_id && current.src) image.set({ id: current.id, failed: true });
                  }} />
              </If>
              <If when={!image()?.src && !image()?.failed}><PanelStatus message={t("archive.panel.loading_image_preview")} /></If>
              <If when={image()?.failed}><PanelStatus error message={t("archive.panel.could_not_read_this_archived_image")} /></If>
            </If>
          </If>
          <If when={nativeSave || platform.os === "web"}>
            <PanelAction class="self-start" accessibilityLabel={t("archive.panel.download_filename", { filename: String(item().filename) })} disabled={downloading()}
              onPress={() => void download(item())} label={nativeSave ? t("archive.panel.save_as") : t("archive.panel.download")} />
          </If>
        </PanelSection>}
      </Each>
      <If when={result()}>
        <If when={records().length > 0} else={
          <Text class="text-sm text-foreground">{result()?.text || (section() === "transcript" ? t("archive.panel.this_archived_transcript_is_empty") : t("archive.panel.no_tool_outputs_were_recorded"))}</Text>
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
            ? t("archive.panel.showing_the_first_64_kib_of_this_transcript")
            : t("archive.panel.showing_the_first_64_kib_of_these_tool_outputs")}</Text>
        </If>
      </If>
    </View>
  );
}
