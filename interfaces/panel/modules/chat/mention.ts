function canMentionAt(text: string, start: number): boolean {
  if (start && /[\w-]/.test(text[start - 1])) return false;
  // Core toggles fences on whole lines, but resets inline code at each newline.
  const lines = text.slice(0, start).split("\n");
  const line = lines.pop()!;
  const fence = /^\p{White_Space}*```/u;
  if (fence.test(line) || lines.filter((row) => fence.test(row)).length % 2) return false;
  let inline = false;
  for (let i = 0; i < line.length; i++) {
    if (line[i] === "`") inline = !inline;
    else if (!inline && line[i] === "\\") {
      if (i + 1 === line.length) return false;
      i++;
    }
  }
  return !inline;
}

export function matchMention(text: string, caret: number, composing: boolean) {
  if (composing || !Number.isInteger(caret) || caret < 1 || caret > text.length
    || /[\uDC00-\uDFFF]/.test(text[caret] ?? "")) return null;
  const start = text.lastIndexOf("@", caret - 1);
  if (start < 0) return null;
  const query = text.slice(start + 1, caret);
  if (!/^[\p{L}\p{N}_-]*$/u.test(query) || !canMentionAt(text, start)) return null;
  const tail = /^[\p{L}\p{N}_-]*/u.exec(text.slice(caret))![0];
  return { start, end: caret + tail.length, query };
}

type Range = { start: number; end: number };
type TeamMention = { id: string; ranges: Range[]; damaged?: true };
export type TeamDraft = { text: string; mentions: TeamMention[] };

type PasteEdit = {
  end: number;
  before: TeamDraft;
  damaged: Map<TeamMention, TeamMention | undefined>;
};

function replaceRange(draft: TeamDraft, text: string, start: number, end: number, paste?: PasteEdit): TeamDraft {
  const delta = text.length - draft.text.length;
  const mentions: TeamMention[] = [];
  for (const item of draft.mentions) {
    let covered = false;
    const ranges: Range[] = [];
    for (const range of item.ranges) {
      if (range.end <= start) ranges.push(range);
      else if (range.start >= end) ranges.push({ start: range.start + delta, end: range.end + delta });
      else {
        covered = true;
        if (range.start < start) ranges.push({ start: range.start, end: start });
        if (range.end > end) ranges.push({ start: end + delta, end: range.end + delta });
      }
    }
    const remnant: TeamMention | undefined = ranges.length
      ? { id: item.id, ranges, damaged: covered || item.damaged } : undefined;
    if (remnant) mentions.push(remnant);
    if (paste && covered) paste.damaged.set(item, remnant);
  }
  return { text, mentions };
}

function ambiguousEdit(
  draft: TeamDraft, text: string, first: number, last: number, undo?: PasteEdit,
): TeamDraft {
  const delta = text.length - draft.text.length;
  const removed = Math.max(0, -delta);
  const unambiguous: TeamMention[] = [];
  const fragments: (Range & { id: string; linked?: Range[] })[] = Array.from(undo?.damaged.keys() ?? [])
    .flatMap(item => item.ranges.map(range => ({ ...range, id: item.id })));
  const remnants = new Set(undo?.damaged.values());
  for (const item of draft.mentions) {
    const intersects = item.ranges.some(range => range.start < last + removed && range.end > first);
    // Edits strictly inside one range always damage the same mention. Keep its split parts linked.
    const internal = item.ranges.some(range => range.start < first && last + removed < range.end);
    if ((!intersects || internal) && !remnants.has(item)) {
      unambiguous.push(item);
      continue;
    }
    // An edit between two surviving ends of one token can cross gaps in its ranges.
    // Keep those parts linked, but give possible whole copies independent selections.
    const linked: Range[] | undefined = !remnants.has(item) && item.ranges[0].start < first
      && last + removed < item.ranges[item.ranges.length - 1].end ? [] : undefined;
    // Every possible edit keeps a subset of the latest prefix and the earliest suffix.
    for (const { start, end } of item.ranges) {
      if (start < last) fragments.push({ id: item.id, linked, start, end: Math.min(end, last) });
      if (end > first + removed) fragments.push({ id: item.id, linked, start: Math.max(start, first + removed) + delta, end: end + delta });
    }
  }
  const { mentions } = replaceRange({ ...draft, mentions: unambiguous }, text, first, first + removed);
  let previous: Range | undefined;
  for (const { id, linked, start, end } of fragments.sort((a, b) => a.start - b.start)) {
    if (previous && previous.end > start) previous.end = Math.max(previous.end, end);
    else {
      previous = { start, end };
      const ranges = linked ?? [];
      if (!ranges.length) mentions.push({ id, ranges, damaged: true });
      ranges.push(previous);
    }
  }
  return { text, mentions };
}

export function prepareTeamPaste(draft: TeamDraft, { start, end }: Range, text: string) {
  // Match NSH's single-line text_edit::pasted before comparing the reported value.
  const inserted = text.replace(/\r\n?/g, "\n").replace(/\n+$/, "").replace(/\n/g, " ");
  const value = draft.text.slice(0, start) + inserted + draft.text.slice(end);
  const caret = start + inserted.length;
  const edit: PasteEdit = { end: caret, before: draft, damaged: new Map() };
  const next = replaceRange(draft, value, start, end, edit);
  return { inserted, draft: next, edit };
}

export function editTeamDraft(draft: TeamDraft, text: string, selection: Range, paste?: PasteEdit): TeamDraft {
  const previous = draft.text;
  if (previous === text) return draft;
  const undo = paste?.before.text === text ? paste : undefined;
  if (!text || (!draft.mentions.length && !undo?.damaged.size)) return { text, mentions: [] };
  const delta = text.length - previous.length;
  let prefix = 0;
  while (prefix < previous.length && prefix < text.length && previous[prefix] === text[prefix]) prefix++;
  let suffix = previous.length;
  while (suffix > 0 && suffix + delta > 0 && previous[suffix - 1] === text[suffix + delta - 1]) suffix--;

  const removed = Math.max(0, -delta);
  const earliest = suffix - removed;
  if (removed && selection.end - selection.start === removed && earliest <= selection.start && selection.start <= prefix) {
    return replaceRange(draft, text, selection.start, selection.end);
  }
  if (earliest < prefix) return ambiguousEdit(draft, text, earliest, prefix, undo);
  const selected = earliest > prefix && selection.start <= prefix
    && selection.end >= suffix && selection.end <= previous.length;
  if (undo) {
    // NSH can report the selection before undo. A competing replacement may damage more recipients.
    const mentions = undo.before.mentions.map((item): TeamMention => {
      const affected = selected && item.ranges.some(range => range.start < selection.end + delta && range.end > selection.start);
      return affected || undo.damaged.has(item) ? { ...item, damaged: true } : item;
    });
    return { text, mentions };
  }
  return selected ? replaceRange(draft, text, selection.start, selection.end) : replaceRange(draft, text, prefix, suffix);
}

export function insertTeamMention(draft: TeamDraft, match: Range & { query?: string }, id: string, display: string) {
  const { start } = match;
  const previous = draft.mentions.find(({ ranges: [first], damaged }) => first.start === start
    || (damaged && first.start > start && first.start <= match.end && draft.text[first.start] !== "@"));
  let end = match.end;
  if (previous) {
    const [first, ...rest] = previous.ranges;
    end = first.end;
    if (previous.damaged && match.query) end = Math.max(end, start + 1 + match.query.length);
    for (const part of rest.reverse()) {
      const from = Math.max(end, part.start);
      if (from < part.end) {
        draft = replaceRange(draft, draft.text.slice(0, from) + draft.text.slice(part.end), from, part.end);
      }
    }
  }
  const tail = draft.text.slice(end);
  const token = `@${display}`;
  const text = draft.text.slice(0, start) + token + (/^\s/.test(tail) ? "" : " ") + tail;
  const next = replaceRange(draft, text, start, end);
  if (id !== "all") next.mentions.push({ id, ranges: [{ start, end: start + token.length }] });
  return { draft: next, caret: start + token.length + 1 };
}

export function teamMessage(draft: TeamDraft): string | null {
  if (!draft.mentions.length) return draft.text;
  let message = "";
  let cursor = 0;
  const positions: Range[] = [];
  const mentions = draft.mentions.slice().sort((a, b) => a.ranges[0].start - b.ranges[0].start);
  for (const { ranges, id, damaged } of mentions) {
    if (damaged) return null;
    const { start, end } = ranges[0];
    message += draft.text.slice(cursor, start);
    positions.push({ start: message.length, end: message.length + 1 + id.length });
    message += `@${id}`;
    cursor = end;
  }
  message += draft.text.slice(cursor);
  const trimmed = message.trimStart();
  const offset = message.length - trimmed.length;
  for (const { start, end } of positions) {
    if (!canMentionAt(trimmed, start - offset) || /^@?[\w-]/.test(message.slice(end, end + 2))) return null;
  }
  return message;
}
