export type RevealPhase = "live" | "succeeded" | "immediate";

const SETTLE_MS = 250;
const FIRST_GRAPHEMES = 4;
const GRAPHEMES_PER_MS = 0.12;
const EXTEND = /[\p{M}\u{1f3fb}-\u{1f3ff}\u{e0020}-\u{e007f}]/u;
const REGIONAL_INDICATOR = /[\u{1f1e6}-\u{1f1ff}]/u;
const segmenter = typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
  ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : undefined;

function* graphemeEnds(text: string): Iterable<number> {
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

export function createLiveTextReveal() {
  let source = "";
  let ends: number[] = [];
  let visible = 0;
  let previousMs = 0;
  let phase: RevealPhase = "immediate";
  let successAt = 0;
  let successStart = 0;

  const frame = (nowMs: number) => {
    const elapsed = Math.max(0, nowMs - previousMs);
    previousMs = nowMs;
    if (phase === "succeeded") {
      const fraction = Math.min(1, (nowMs - successAt) / SETTLE_MS);
      visible = Math.max(visible, successStart + (ends.length - successStart) * fraction);
    } else if (phase === "live") {
      const remaining = ends.length - visible;
      visible += elapsed * Math.max(GRAPHEMES_PER_MS, remaining / 120);
    }
    visible = Math.min(ends.length, visible);
    return { text: source.slice(0, ends[Math.floor(visible) - 1] ?? 0), pending: visible < ends.length };
  };

  return {
    update(text: string, next: RevealPhase, nowMs: number) {
      frame(nowMs);
      const edited = !text.startsWith(source);
      if (text !== source) {
        const first = !ends.length;
        const restart = edited ? 0 : Math.max(0, ends.length - 1);
        const offset = ends[restart - 1] ?? 0;
        ends.length = restart;
        for (const end of graphemeEnds(text.slice(offset))) ends.push(offset + end);
        if (edited || phase === "succeeded") visible = ends.length;
        else if (first) visible = Math.min(FIRST_GRAPHEMES, ends.length);
        source = text;
      }
      if (next === "immediate") visible = ends.length;
      if (next === "succeeded" && phase !== "succeeded") {
        successAt = nowMs;
        successStart = visible;
      }
      phase = next;
    },
    frame,
  };
}
