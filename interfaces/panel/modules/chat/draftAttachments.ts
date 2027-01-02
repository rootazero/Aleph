import { cleanup, computed, Picker, signal, untracked } from "nsh";
import { appendFeedback, type SelectionFeedback } from "./workspaceReferences";
import type { DesignCapture } from "./DesignPreview";

export const MAX_ATTACHMENT_COUNT = 10;
export const MAX_ATTACHMENT_BYTES = 512 * 1024;

export type DraftPayload = { name: string; mime_type: string; data: string };
export type ExpiredResearch = { id: number; expiredResearch: string; recoveryOwner: string };
export type DraftFile = ExpiredResearch | { id: number } & (
  { selection: Omit<SelectionFeedback, "note">; owner: string; recoveryOwner?: string } | { file: File } | { capture: DesignCapture; view: "browser" | "design"; owner: string } | { encoded: DraftPayload; size: number }
);

export function draftAttachmentName(entry: DraftFile) {
  if ("expiredResearch" in entry) return entry.expiredResearch;
  if ("selection" in entry) return entry.selection.summary;
  if ("file" in entry) return entry.file.name;
  if ("encoded" in entry) return entry.encoded.name;
  return entry.capture.locator === ":root" ? entry.capture.page_url : entry.capture.locator;
}

export function draftAttachmentImage(entry: DraftFile) {
  return "capture" in entry && entry.capture.screenshot.status === "image"
    ? `data:image/jpeg;base64,${entry.capture.screenshot.jpeg_base64}` : null;
}

function attachmentBytes(entry: DraftFile) {
  if ("selection" in entry || "expiredResearch" in entry) return 0;
  if ("encoded" in entry) return entry.size;
  if ("file" in entry) return entry.file.size;
  const screenshot = entry.capture.screenshot;
  if (screenshot.status !== "image") return 0;
  const data = screenshot.jpeg_base64;
  return base64Bytes(data);
}

function base64Bytes(data: string) {
  return data.length / 4 * 3 - (data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0);
}
export const ATTACHMENT_LIMIT_ERROR = "Some files exceed the limit of 10 attachments and 512 KiB per message.";
export function attachmentsWithinLimit(entries: DraftFile[]) {
  return entries.length <= MAX_ATTACHMENT_COUNT && entries.reduce((total, entry) => total + attachmentBytes(entry), 0) <= MAX_ATTACHMENT_BYTES;
}
export function encodedAttachmentsWithinLimit(entries: { data: string }[]) {
  return entries.length <= MAX_ATTACHMENT_COUNT && entries.reduce((total, entry) => total + base64Bytes(entry.data), 0) <= MAX_ATTACHMENT_BYTES;
}
export function encodeBase64(bytes: Uint8Array) {
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + 8192)));
  }
  return btoa(chunks.join(""));
}

export async function draftAttachmentPayload(entry: DraftFile): Promise<DraftPayload | null> {
  if ("selection" in entry || "expiredResearch" in entry) return null;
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

export function withDesignFeedback(text: string, entries: DraftFile[]) {
  for (const entry of entries) {
    if (!("selection" in entry)) continue;
    const ref = entry.selection.ref;
    if (ref.key.kind === "canvas" || ref.key.kind === "design_draft") {
      // Design authorization stays local. The legacy attachment references the backing canvas.
      text = appendFeedback(text, JSON.stringify({ ...ref, key: { ...ref.key, kind: "canvas" } }));
    }
  }
  const captures = entries.flatMap((entry) => {
    if (!("capture" in entry)) return [];
    const { locator, page_url, bounds, screenshot } = entry.capture;
    return [{ locator, page_url, bounds, ...entry.capture.source, screenshot: screenshot.status === "image" ? captureName(entry.id) : null }];
  });
  if (!captures.length) return text;
  const comment = text ? `${text}\n\n` : "";
  const heading = captures.some(item => item.locator === ":root") ? "Website feedback" : "Selected prototype elements";
  return `${comment}${heading} (CSS pixels):\n${JSON.stringify(captures, null, 2)}`;
}

// IDs survive composer remounts, including files held by an in-flight send.
let nextId = 0;

export function createDraftAttachments(active: () => boolean,
  pickFiles: typeof Picker.pickFiles = (options) => Picker.pickFiles(options),
  reserved: () => DraftFile[] = () => [],
  visible: (file: DraftFile) => boolean = () => true,
  onEdit: () => void = () => {},
) {
  const retained = signal<DraftFile[]>([]);
  const files = computed(() => {
    const entries = retained();
    return entries.every(visible) ? entries : entries.filter(visible);
  });
  function edit(next: DraftFile[]) {
    onEdit();
    retained.set(next);
  }
  const picking = signal(false);
  const error = signal<string | null>(null);
  let generation = 0;
  let disposed = false;
  const transfers = new Map<number, { files: DraftFile[]; receive(files: DraftFile[]): void }>();
  const isCurrent = () => !disposed && active();
  const occupied = (entries: DraftFile[]) => [...entries, ...reserved().filter(entry =>
    visible(entry) && !entries.some(file => file.id === entry.id))];
  const remainingCount = (entries: DraftFile[]) => MAX_ATTACHMENT_COUNT - occupied(entries).length;
  const remainingBytes = (entries: DraftFile[]) => MAX_ATTACHMENT_BYTES -
    occupied(entries).reduce((total, entry) => total + attachmentBytes(entry), 0);
  cleanup(() => { disposed = true; });

  function replace(next: DraftFile[]) {
    ++generation;
    // Restored entries keep their ids, so later picks must not reuse one.
    for (const entry of next) if (entry.id > nextId) nextId = entry.id;
    retained.set(next);
    error.set(null);
  }

  function clear() {
    replace([]);
  }

  async function choose() {
    const saved = files();
    const remainingFiles = remainingCount(saved);
    const bytes = remainingBytes(saved);
    if (picking() || remainingFiles <= 0 || bytes <= 0 || !isCurrent()) return;
    const started = generation;
    picking.set(true);
    error.set(null);
    try {
      const picked = await pickFiles({ multiple: remainingFiles > 1, limit: remainingFiles, maxSize: bytes });
      const transferred = transfers.get(started);
      transfers.delete(started);
      if (!transferred && (!isCurrent() || started !== generation)) return;
      const current = transferred?.files ?? files();
      let budget = remainingBytes(current);
      let omitted = false;
      const added: DraftFile[] = [];
      for (const { file } of picked) {
        if (!file || file.size > budget || added.length >= remainingCount(current)) {
          omitted = true;
          continue;
        }
        budget -= file.size;
        added.push({ id: ++nextId, file });
      }
      if (transferred) { transferred.receive(added); return; }
      if (added.length) edit([...current, ...added]);
      if (omitted) error.set(ATTACHMENT_LIMIT_ERROR);
    } catch {
      if (isCurrent() && started === generation) error.set("Could not open the file picker.");
    } finally {
      transfers.delete(started);
      if (isCurrent()) picking.set(false);
    }
  }

  return {
    files, retained, error, picking, clear, replace, choose, active: isCurrent,
    transfer: (receive: (files: DraftFile[]) => void) => untracked(() => {
      if (picking()) transfers.set(generation, { files: files(), receive });
      replace([]);
    }),
    restoreSubmitted: (restored: DraftFile[]) => untracked(() => {
      const current = retained();
      const missing = restored.filter((entry) => !current.some((file) => file.id === entry.id));
      // Invalidation keeps the chip ID but must replace the recovered locator.
      const next = current.map(file => restored.find(item => item.id === file.id && "expiredResearch" in item) ?? file);
      if (missing.length || next.some((file, index) => file !== current[index])) retained.set([...next, ...missing]);
    }),
    available: () => remainingCount(files()) > 0 && remainingBytes(files()) > 0,
    capacity: () => remainingCount(files()) > 0 ? remainingBytes(files()) : -1,
    restoreEncoded(payloads: DraftPayload[]) {
      if (!isCurrent() || picking() || files().length) return false;
      const sizes = payloads.map(payload => atob(payload.data).length);
      if (payloads.length > remainingCount([]) || sizes.reduce((total, size) => total + size, 0) > remainingBytes([])) return false;
      edit(payloads.map((encoded, index) => ({ id: ++nextId, encoded, size: sizes[index] })));
      return true;
    },
    addEncoded(encoded: DraftPayload, size: number) {
      const saved = files();
      if (!isCurrent() || picking() || remainingCount(saved) <= 0 || size > remainingBytes(saved)) return false;
      edit([...saved, { id: ++nextId, encoded, size }]);
      return true;
    },
    addSelection(selection: Omit<SelectionFeedback, "note">, owner: string) {
      const saved = files();
      if (!isCurrent() || picking() || remainingCount(saved) <= 0) return false;
      if (selection.ref.key.kind === "research" ? saved.length > 0 :
          saved.some(item => "expiredResearch" in item || ("selection" in item && item.selection.ref.key.kind === "research"))) return false;
      edit([...saved, { id: ++nextId, selection, owner }]);
      return true;
    },
    addDesignCapture(capture: DesignCapture, view: "browser" | "design", owner: string) {
      const entry = { id: nextId + 1, capture, view, owner };
      const saved = files();
      if (!isCurrent() || picking() || remainingCount(saved) <= 0 || attachmentBytes(entry) > remainingBytes(saved)) return false;
      ++nextId;
      edit([...saved, entry]);
      return true;
    },
    remove: (id: number) => {
      retained.set(retained().filter((entry) => entry.id !== id));
      error.set(null);
    },
    async payload(entries = files()) {
      if (!attachmentsWithinLimit(entries)) throw new Error(ATTACHMENT_LIMIT_ERROR);
      return (await Promise.all(entries.map(draftAttachmentPayload))).filter((attachment) => attachment !== null);
    },
  };
}

function captureName(id: number) {
  return `design-element-${id}.jpg`;
}
