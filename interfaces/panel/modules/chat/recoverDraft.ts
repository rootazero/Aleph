import type { PanelSdk } from "../../shell/sdk";
import { encodedAttachmentsWithinLimit, type DraftPayload } from "./draftAttachments";

const chunkBytes = 48 * 1024;

type RecoveredDraft = { message: string; attachments: DraftPayload[] };

type RecoveryChunk = { offset?: unknown; data_base64?: unknown; next_offset?: unknown };

function isDraftAttachment(value: unknown): value is DraftPayload {
  if (typeof value !== "object" || value === null) return false;
  const entry = value as Partial<DraftPayload>;
  return typeof entry.name === "string" && typeof entry.mime_type === "string" && typeof entry.data === "string";
}

export async function recoverDraft(
  sdk: Pick<PanelSdk, "invoke" | "active">,
  sessionKey: string,
  recoveryId: string,
  byteLen: number,
): Promise<RecoveredDraft> {
  if (!Number.isSafeInteger(byteLen) || byteLen <= 0) throw new Error("Invalid recoverable draft length.");

  const decoder = new TextDecoder("utf-8", { fatal: true });
  const parts: string[] = [];
  for (let offset = 0; offset < byteLen;) {
    if (!sdk.active()) throw new Error("The conversation connection changed.");
    const chunk = await sdk.invoke("chat.queue.recovery.read", {
      session_key: sessionKey, recovery_id: recoveryId, offset,
    }) as RecoveryChunk | null;
    if (!sdk.active()) throw new Error("The conversation connection changed.");
    if (chunk?.offset !== offset || typeof chunk.data_base64 !== "string" ||
      chunk.data_base64.length > Math.ceil(chunkBytes / 3) * 4) {
      throw new Error("Invalid recovered draft chunk.");
    }
    const raw = atob(chunk.data_base64);
    const next = offset + raw.length;
    if (!raw.length || raw.length > chunkBytes || next > byteLen ||
      chunk.next_offset !== (next === byteLen ? null : next)) {
      throw new Error("Invalid recovered draft offset.");
    }
    parts.push(decoder.decode(Uint8Array.from(raw, character => character.charCodeAt(0)), { stream: next < byteLen }));
    offset = next;
  }

  const value = JSON.parse(parts.join("")) as Partial<RecoveredDraft> | null;
  if (typeof value?.message !== "string" || !Array.isArray(value.attachments) ||
    !value.attachments.every(isDraftAttachment) || !encodedAttachmentsWithinLimit(value.attachments)) {
    throw new Error("Invalid recovered draft content.");
  }
  return { message: value.message, attachments: value.attachments };
}
