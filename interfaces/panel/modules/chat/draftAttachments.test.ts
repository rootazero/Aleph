import { expect, test } from "nsh/test";
import type { PickedFile } from "nsh";
import { isWorkspaceSelection, workspaceFeedback } from "./workspaceSelection";
import { draftAttachmentName, draftAttachmentPayload, ATTACHMENT_LIMIT_ERROR, encodedAttachmentsWithinLimit, createDraftAttachments, MAX_ATTACHMENT_BYTES, type DraftFile } from "./draftAttachments";

test("refusal restoration keeps an active attachment chooser and its returned file", async () => {
  let finish!: (files: PickedFile[]) => void;
  const held = new Promise<PickedFile[]>((resolve) => { finish = resolve; });
  const beta = createDraftAttachments(() => true, () => held);
  const choosing = beta.choose();
  const restored = { id: 100, file: { name: "restored.txt", size: 1, type: "text/plain" } as File };
  beta.restoreSubmitted([restored]);
  expect(beta.picking()).toBe(true);
  finish([{ file: { name: "beta.txt", size: 1, type: "text/plain" } as File, name: "beta.txt", type: "text/plain", status: "read", size: 1 }]);
  await choosing;
  expect(beta.files().map((entry) => "file" in entry ? entry.file.name : "capture")).toEqual(["restored.txt", "beta.txt"]);
});

test("composer transfer forwards a pending chooser without writing the cleared source", async () => {
  let finish!: (files: PickedFile[]) => void;
  const held = new Promise<PickedFile[]>((resolve) => { finish = resolve; });
  let active = true;
  const composer = createDraftAttachments(() => active, () => held);
  const choosing = composer.choose();
  let received: string[] = [];
  composer.transfer((files) => { received = files.map((entry) => "file" in entry ? entry.file.name : "capture"); });
  active = false;
  finish([{ file: { name: "pending.txt", size: 1, type: "text/plain" } as File, name: "pending.txt", type: "text/plain", status: "read", size: 1 }]);
  await choosing;
  expect(received).toEqual(["pending.txt"]);
  expect(composer.files()).toEqual([]);
});

test("pending reservations count each submitted file once and release count capacity", async () => {
  let reserved: DraftFile[] = Array.from({ length: 9 }, (_, index) => ({ id: index + 1000, file: { name: `${index}.txt`, size: 1 } as File }));
  let limit = 0;
  const composer = createDraftAttachments(() => true, async (options) => {
    limit = options?.limit ?? 0;
    return [{ file: { name: "last.txt", size: 1 } as File, name: "last.txt", type: "text/plain", status: "read", size: 1 }];
  }, () => reserved);
  composer.replace(reserved);
  composer.replace([reserved[0]]);
  await composer.choose();
  expect(limit).toBe(1);
  expect(composer.files().length).toBe(2);
  expect(composer.available()).toBe(false);
  reserved = [];
  expect(composer.available()).toBe(true);
});
test("picker final admission uses restored lease files once after pending refusal", async () => {
  let finish!: (files: PickedFile[]) => void;
  const held = new Promise<PickedFile[]>((resolve) => { finish = resolve; });
  let reserved: DraftFile[] = [{ id: 2000, file: { name: "submitted.bin", size: 450 * 1024 } as File }];
  const composer = createDraftAttachments(() => true, () => held, () => reserved);
  const choosing = composer.choose();
  composer.restoreSubmitted(reserved);
  reserved = [];
  finish([{ file: { name: "too-large.bin", size: 70 * 1024 } as File, name: "too-large.bin", type: "application/octet-stream", status: "read", size: 70 * 1024 }]);
  await choosing;
  expect(composer.files().length).toBe(1);
  expect(composer.error()).toBe(ATTACHMENT_LIMIT_ERROR);
});
test("pre-existing oversized draft refuses encoding without reading or losing its files", async () => {
  let read = false;
  const composer = createDraftAttachments(() => true);
  composer.replace([{ id: 3000, file: { name: "large.bin", size: MAX_ATTACHMENT_BYTES + 1,
    arrayBuffer: async () => { read = true; return new ArrayBuffer(0); } } as File }]);
  let message = "";
  try { await composer.payload(); } catch (error) { message = (error as Error).message; }
  expect(message).toBe(ATTACHMENT_LIMIT_ERROR);
  expect(read).toBe(false);
  expect(composer.files().length).toBe(1);
});

test("final encoded admission accounts for per-file padding and shared count limit", () => {
  const half = "A".repeat(4 * Math.ceil(MAX_ATTACHMENT_BYTES / 2 / 3) - 2) + "==";
  expect(encodedAttachmentsWithinLimit([{ data: half }, { data: half }])).toBe(true);
  expect(encodedAttachmentsWithinLimit([{ data: half }, { data: half }, { data: "AA==" }])).toBe(false);
  expect(encodedAttachmentsWithinLimit(Array.from({ length: 11 }, () => ({ data: "AA==" })))).toBe(false);
});

test("research feedback refuses conflicts without replacing existing attachments", () => {
  const draft = createDraftAttachments(() => true);
  const study = { instance: "one", summary: "Source 2", ref: { key: { kind: "research" as const, session: "s", id: "study" },
    revision: "7", selection: { type: "evidence" as const, source_id: "second", run_id: "run", digest: "a".repeat(64) } } };
  const encoded = { name: "keep.txt", mime_type: "text/plain", data: "YQ==" };
  expect(draft.addEncoded(encoded, 1)).toBe(true);
  const original = draft.files()[0];
  expect(draft.addSelection(study, "owner")).toBe(false);
  expect(draft.files()).toEqual([original]);
  draft.remove(original.id);
  expect(draft.addSelection(study, "owner")).toBe(true);
  expect(draft.addSelection(study, "owner")).toBe(false);
  const id = draft.files()[0].id;
  expect(draft.files()).toEqual([{ id, selection: study, owner: "owner" }]);
  draft.remove(id);
  expect(draft.files()).toEqual([]);
});

test("expired research recovery replaces the locator and blocks a send until removed", async () => {
  const draft = createDraftAttachments(() => true);
  const original = { id: 42, owner: "old grant", recoveryOwner: "current text", selection: {
    instance: "one", summary: "Source 2", ref: { key: { kind: "research" as const, session: "s", id: "study" },
      revision: "7", selection: { type: "evidence" as const, source_id: "secret", run_id: "run", digest: "a".repeat(64) } } } };
  draft.replace([original]);
  const expired = { id: 42, expiredResearch: "Expired", recoveryOwner: "current text" };
  draft.restoreSubmitted([expired]);
  expect(draft.files()).toEqual([expired]);
  expect(draftAttachmentName(draft.files()[0])).toBe("Expired");
  expect(isWorkspaceSelection(draft.files()[0])).toBe(true);
  expect(workspaceFeedback(draft.files(), "Review", "s", "old grant")).toBe(undefined);
  expect(await draftAttachmentPayload(draft.files()[0])).toBe(null);
  draft.remove(42);
  expect(draft.files()).toEqual([]);
});
