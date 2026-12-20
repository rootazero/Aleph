export type RevealPhase = "live" | "succeeded" | "immediate";

const FIRST_GRAPHEMES = 4;
const EXTEND = /[\p{M}\u{1f3fb}-\u{1f3ff}\u{e0020}-\u{e007f}]/u;
const REGIONAL_INDICATOR = /[\u{1f1e6}-\u{1f1ff}]/u;
const segmenter = typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
  ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : undefined;

export function* graphemeEnds(text: string): Iterable<number> {
  if (segmenter) {
    for (const { index, segment } of segmenter.segment(text)) yield index + segment.length;
    return;
  }
  // QuickJS can omit Intl. Keep the streaming boundaries for marks, emoji
  // modifiers, joined emoji, flags, and line endings together on those hosts.
  let end = 0;
  let previous = "";
  let regionalCount = 0;
  for (const character of text) {
    const regional = REGIONAL_INDICATOR.test(character);
    const joins = EXTEND.test(character) || character === "\u200d" || previous === "\u200d" ||
      (previous === "\r" && character === "\n") || (regional && regionalCount % 2 === 1);
    if (end && !joins) yield end;
    end += character.length;
    previous = character;
    regionalCount = regional ? regionalCount + 1 : 0;
  }
  if (end) yield end;
}

export function createLiveTextReveal(readSpeed: () => number) {
  let source = "";
  const ends: number[] = [];
  let visible = 0;
  let previousMs = 0;
  let speed = 0;

  function advance(nowMs: number, rate: number) {
    const elapsed = Math.max(0, nowMs - previousMs);
    previousMs = Math.max(previousMs, nowMs);
    visible = Math.min(ends.length, visible + elapsed * rate / 1000);
  }

  return {
    update(text: string, phase: RevealPhase, nowMs: number) {
      if (phase === "immediate") {
        // Snapshots do not need a per-grapheme index. Rebuild only on reattachment.
        source = text.replace(/[\ud800-\udbff]$/, "");
        ends.length = visible = speed = 0;
        previousMs = nowMs;
        return false;
      }
      if (!speed && source) {
        for (const end of graphemeEnds(source)) ends.push(end);
        visible = ends.length;
      }
      advance(nowMs, speed);
      speed = readSpeed();
      if (text !== source) {
        const edited = !text.startsWith(source);
        const previous = ends.length;
        const restart = edited ? 0 : Math.max(0, previous - 1);
        const offset = ends[restart - 1] ?? 0;
        const incomplete = /[\ud800-\udbff]$/.test(text);
        const completing = source.length > (ends.at(-1) ?? 0);
        ends.length = restart;
        for (const end of graphemeEnds(text.slice(offset, incomplete ? -1 : undefined))) ends.push(offset + end);
        if (edited) visible = ends.length;
        else if (!previous) visible = Math.min(FIRST_GRAPHEMES, ends.length);
        // A modifier can complete the previous grapheme without adding a new one.
        else if (completing && previous < FIRST_GRAPHEMES && visible === previous &&
                 ends[previous - 1] === source.length - 1 && ends.length > previous) visible++;
        source = text;
      }
      return visible < ends.length;
    },
    frame(nowMs: number) {
      if (!speed) return { text: source, pending: false };
      speed = readSpeed();
      advance(nowMs, speed);
      return { text: source.slice(0, ends[Math.floor(visible) - 1] ?? 0), pending: visible < ends.length };
    },
  };
}
