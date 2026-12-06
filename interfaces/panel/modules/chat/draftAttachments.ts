import { cleanup, Picker, signal } from "nsh";
import type { DesignCapture } from "./DesignPreview";

export const MAX_ATTACHMENT_COUNT = 10;
export const MAX_ATTACHMENT_BYTES = 512 * 1024;

export type DraftPayload = { name: string; mime_type: string; data: string };
type DraftFile = { id: number } & (
  { file: File } | { capture: DesignCapture } | { encoded: DraftPayload; size: number }
);

export function draftAttachmentName(entry: DraftFile) {
  if ("file" in entry) return entry.file.name;
  if ("encoded" in entry) return entry.encoded.name;
  return entry.capture.locator;
}

export function draftAttachmentImage(entry: DraftFile) {
  return "capture" in entry && entry.capture.screenshot.status === "image"
    ? `data:image/jpeg;base64,${entry.capture.screenshot.jpeg_base64}` : null;
}

function attachmentBytes(entry: DraftFile) {
  if ("encoded" in entry) return entry.size;
  if ("file" in entry) return entry.file.size;
  const screenshot = entry.capture.screenshot;
  if (screenshot.status !== "image") return 0;
  const data = screenshot.jpeg_base64;
  return data.length / 4 * 3 - (data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0);
}

export function encodeBase64(bytes: Uint8Array) {
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + 8192)));
  }
  return btoa(chunks.join(""));
}

export async function draftAttachmentPayload(entry: DraftFile): Promise<DraftPayload | null> {
  if ("encoded" in entry) return entry.encoded;
  if ("file" in entry) {
    const { file } = entry;
    return { name: file.name, mime_type: file.type || "application/octet-stream",
      data: encodeBase64(new Uint8Array(await file.arrayBuffer())) };
  }
  const screenshot = entry.capture.screenshot;
  return screenshot.status === "image"
    ? { name: captureName(entry.id), mime_type: "image/jpeg", data: screenshot.jpeg_base64 }
    : null;
}

export function createDraftAttachments(active: () => boolean) {
  const files = signal<DraftFile[]>([]);
  const picking = signal(false);
  const error = signal<string | null>(null);
  let generation = 0;
  let nextId = 0;
  let disposed = false;
  const isCurrent = () => !disposed && active();
  const remainingBytes = (entries: DraftFile[]) => MAX_ATTACHMENT_BYTES -
    entries.reduce((total, entry) => total + attachmentBytes(entry), 0);
  cleanup(() => { disposed = true; });

  function replace(next: DraftFile[]) {
    ++generation;
    files.set(next);
    error.set(null);
  }

  function clear() {
    replace([]);
  }

  async function choose() {
    const saved = files();
    const remainingFiles = MAX_ATTACHMENT_COUNT - saved.length;
    const bytes = remainingBytes(saved);
    if (picking() || remainingFiles <= 0 || bytes <= 0 || !isCurrent()) return;
    const started = generation;
    picking.set(true);
    error.set(null);
    try {
      const picked = await Picker.pickFiles({ multiple: remainingFiles > 1, limit: remainingFiles, maxSize: bytes });
      if (!isCurrent() || started !== generation) return;
      let budget = bytes;
      let omitted = false;
      const added: DraftFile[] = [];
      for (const { file } of picked) {
        if (!file || file.size > budget || added.length >= remainingFiles) {
          omitted = true;
          continue;
        }
        budget -= file.size;
        added.push({ id: ++nextId, file });
      }
      if (added.length) files.set([...saved, ...added]);
      if (omitted) error.set("Some files exceed the limit of 10 attachments and 512 KiB per message.");
    } catch {
      if (isCurrent() && started === generation) error.set("Could not open the file picker.");
    } finally {
      if (isCurrent()) picking.set(false);
    }
  }

  return {
    files, error, picking, clear, replace, choose, active: isCurrent,
    available: () => files().length < MAX_ATTACHMENT_COUNT && remainingBytes(files()) > 0,
    capacity: () => files().length < MAX_ATTACHMENT_COUNT ? remainingBytes(files()) : -1,
    addEncoded(encoded: DraftPayload, size: number) {
      const saved = files();
      if (!isCurrent() || picking() || saved.length >= MAX_ATTACHMENT_COUNT || size > remainingBytes(saved)) return false;
      files.set([...saved, { id: ++nextId, encoded, size }]);
      return true;
    },
    addDesignCapture(capture: DesignCapture) {
      const entry = { id: nextId + 1, capture };
      const saved = files();
      if (!isCurrent() || picking() || saved.length >= MAX_ATTACHMENT_COUNT || attachmentBytes(entry) > remainingBytes(saved)) return false;
      ++nextId;
      files.set([...saved, entry]);
      return true;
    },
    withDesignFeedback(text: string) {
      const captures = files().flatMap((entry) => {
        if (!("capture" in entry)) return [];
        const { locator, page_url, bounds, screenshot } = entry.capture;
        return [{ locator, page_url, bounds, screenshot: screenshot.status === "image" ? captureName(entry.id) : null }];
      });
      return captures.length ? `${text}\n\nSelected prototype elements (CSS pixels):\n${JSON.stringify(captures, null, 2)}` : text;
    },
    remove: (id: number) => {
      files.set(files().filter((entry) => entry.id !== id));
      error.set(null);
    },
    async payload() {
      return (await Promise.all(files().map(draftAttachmentPayload))).filter((attachment) => attachment !== null);
    },
  };
}

function captureName(id: number) {
  return `design-element-${id}.jpg`;
}
