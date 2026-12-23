import type { Translator } from "../i18n";
export function archiveDate(seconds: number, t: Translator): string {
  return new Date(seconds * 1000).toLocaleString(t.locale());
}

// The Gateway returns bounded Markdown snapshots. Preserve the snapshot verbatim
// if a record uses an unknown format or the server cut it short.
export type ArchiveRecord = { title: string; timestamp: string; body: string };

export function archiveRecords(text: string, tools: boolean, truncated: boolean): ArchiveRecord[] {
  if (truncated) return [];
  const source = text.replace(/\r\n/g, "\n");
  const sections: RegExpExecArray[] = [];
  let fenced = false;
  for (const line of source.matchAll(/^(```|~~~).*?$|^## (.+)$/gm)) {
    if (line[1]) fenced = !fenced;
    else if (!fenced) sections.push(line);
  }
  if (fenced) return [];
  const records: ArchiveRecord[] = [];
  const preamble = source.slice(0, sections[0]?.index ?? source.length).trim();
  if (!sections.length || (preamble && !(tools
    ? /^# Tool Outputs(?: - Session .+)?$/i
    : /^# Session .+(?:\n\s*Started: [^\n]+)?$/i).test(preamble))) return [];

  for (const [index, heading] of sections.entries()) {
    const title = heading[2];
    const tool = tools && /^\[([^\]]+)\] (.+)$/.exec(title);
    const message = /^(User|Assistant|System|Tool)(?: - (.+))?$/i.exec(title);
    const storedTool = tools && /^(.+) - (\d{2}:\d{2}:\d{2}|\d{4}-\d{2}-\d{2}T\S+)$/.exec(title);
    const fields = tool ? [tool[2], tool[1]] : storedTool ? storedTool.slice(1) : !tools && message ? message.slice(1) : null;
    if (!fields) return [];
    const body = source.slice(heading.index + heading[0].length, sections[index + 1]?.index).trim();
    records.push({ title: fields[0], timestamp: fields[1] ?? "", body });
  }
  return records;
}

export function archiveToolFields(body: string): { label: string; text: string }[] {
  const lines = body.split("\n");
  const fields: { label: string; text: string }[] = [];
  let content: string[] = [];
  let label = "";
  let fenced = false;
  function flush() {
    if (label) {
      const raw = content.join("\n").trim();
      const block = /^```[^\n]*\n([\s\S]*?)\n```$/.exec(raw);
      fields.push({ label, text: block?.[1] ?? raw });
    }
  }
  for (const line of lines) {
    if (line.startsWith("```")) {
      fenced = !fenced;
      content.push(line);
      continue;
    }
    const heading = !fenced && /^(?:\*\*(Arguments|Args|stdout|stderr|Exit code|Duration)(?::\*\*|\*\*:)(?:\s*(.*))?|### (stdout|stderr))$/i.exec(line);
    if (heading) {
      flush();
      label = heading[1] ?? heading[3];
      content = heading[2] ? [heading[2]] : [];
    } else {
      if (!label && line.trim()) return [];
      content.push(line);
    }
  }
  if (fenced) return [];
  flush();
  return fields;
}

// Inline previews fit in one authorized Gateway chunk. Larger files use the existing save action.
const archiveImageLimit = 700 * 1024;
const supportedImages = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

export function archiveImageSupported(mime: string, size: number): boolean {
  return supportedImages.has(mime) && Number.isSafeInteger(size) && size > 0 && size <= archiveImageLimit;
}

export function archiveImageSource(chunk: unknown, file: { filename: string; mime_type: string; size_bytes: number }): string {
  const value = chunk as { filename?: string; offset?: number; size?: number; data?: string } | null;
  const size = file.size_bytes;
  if (!archiveImageSupported(file.mime_type, size) || value?.filename !== file.filename || value.offset !== 0 || value.size !== size
    || typeof value.data !== "string" || value.data.length !== Math.ceil(size / 3) * 4) throw new Error("Invalid image preview chunk");
  const pad = (3 - size % 3) % 3;
  const data = value.data.slice(0, value.data.length - pad);
  if (/[^A-Za-z0-9+/]/.test(data) || value.data.slice(data.length) !== "=".repeat(pad)) throw new Error("Invalid image preview encoding");
  return `data:${file.mime_type};base64,${value.data}`;
}
