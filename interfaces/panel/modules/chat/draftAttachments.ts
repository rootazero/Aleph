import { cleanup, Picker, signal } from "nsh";

export const MAX_ATTACHMENT_COUNT = 10;
export const MAX_ATTACHMENT_BYTES = 512 * 1024;

type DraftFile = {
  id: number;
  file: File;
};

export function encodeBase64(bytes: Uint8Array) {
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + 8192)));
  }
  return btoa(chunks.join(""));
}

export function createDraftAttachments(active: () => boolean) {
  const files = signal<DraftFile[]>([]);
  const picking = signal(false);
  const error = signal<string | null>(null);
  let generation = 0;
  let nextId = 0;
  let disposed = false;
  const isCurrent = () => !disposed && active();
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
    const remainingBytes = MAX_ATTACHMENT_BYTES - saved.reduce((total, { file }) => total + file.size, 0);
    if (picking() || remainingFiles <= 0 || remainingBytes <= 0 || !isCurrent()) return;
    const started = generation;
    picking.set(true);
    error.set(null);
    try {
      const picked = await Picker.pickFiles({ multiple: remainingFiles > 1, limit: remainingFiles, maxSize: remainingBytes });
      if (!isCurrent() || started !== generation) return;
      let budget = remainingBytes;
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
    available: () => files().length < MAX_ATTACHMENT_COUNT &&
      files().reduce((total, { file }) => total + file.size, 0) < MAX_ATTACHMENT_BYTES,
    remove: (id: number) => {
      files.set(files().filter((entry) => entry.id !== id));
      error.set(null);
    },
    async payload() {
      return Promise.all(files().map(async ({ file }) => ({
        name: file.name,
        mime_type: file.type || "application/octet-stream",
        data: encodeBase64(new Uint8Array(await file.arrayBuffer())),
      })));
    },
  };
}
