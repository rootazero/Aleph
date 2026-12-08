import { expect, test } from "nsh/test";
import { encodeBase64 } from "./draftAttachments";
import { recoverDraft } from "./recoverDraft";

const chunkBytes = 48 * 1024;

test("queued draft recovery preserves text across a UTF-8 boundary and reads every attachment byte", async () => {
  const attachment = { name: "notes.txt", mime_type: "text/plain", data: encodeBase64(new Uint8Array(512 * 1024)) };
  const draft = { message: "x".repeat(chunkBytes - 13) + "群聊" + "y".repeat(384 * 1024), attachments: [attachment] };
  const bytes = new TextEncoder().encode(JSON.stringify(draft));
  expect(bytes.length > 1024 * 1024).toBe(true);
  expect(bytes[chunkBytes - 1]).toBe(0xe7);
  const reads: number[] = [];
  const recovered = await recoverDraft({ active: () => true, async invoke(method, params) {
    expect(method).toBe("chat.queue.recovery.read");
    expect(params?.session_key).toBe("conversation");
    expect(params?.recovery_id).toBe("recovery");
    const offset = params!.offset as number;
    reads.push(offset);
    const end = Math.min(offset + chunkBytes, bytes.length);
    return { offset, data_base64: encodeBase64(bytes.subarray(offset, end)), next_offset: end === bytes.length ? null : end };
  } }, "conversation", "recovery", bytes.length);
  expect(reads.length).toBe(Math.ceil(bytes.length / chunkBytes));
  expect(recovered.message === draft.message).toBe(true);
  expect(recovered.attachments[0]?.data === attachment.data).toBe(true);
});

test("queued draft recovery rejects a non-advancing response before reading again", async () => {
  let reads = 0;
  let error: unknown;
  try {
    await recoverDraft({ active: () => true, async invoke() {
      reads += 1;
      return { offset: 0, data_base64: "eA==", next_offset: 0 };
    } }, "conversation", "recovery", 2);
  } catch (failure) {
    error = failure;
  }
  expect(reads).toBe(1);
  expect((error as Error).message).toBe("Invalid recovered draft offset.");
});
