import type { ScrollEvent } from "nsh";

// Resolve against the current history before interrupting automatic follow.
export function jumpToPrompt(keys: readonly string[], key: string, topInset: number,
  interrupt: () => void, scroll: (target: { index: number; animated: false; viewOffset: number }) => void) {
  const index = keys.indexOf(key);
  if (index < 0) return;
  interrupt();
  scroll({ index, animated: false, viewOffset: topInset + 44 });
}

const TAIL_DISTANCE = 72;
const POSITION_EPSILON = 1;
const FOLLOW_TIME_MS = 65;

export function createTranscriptFollow(writeOffset: (offset: number) => void) {
  let following = true;
  let offset = 0;
  let target = 0;
  let velocity = 0;
  let previousFrame: number | undefined;
  function pause() {
    previousFrame = undefined;
    velocity = 0;
  }
  let lastWrite: { kind: "jump" | "animation" | "clampedAnimation"; offset: number } | undefined;
  let pendingAnchor: { end: number; next: number; returnTo?: number } | undefined;
  const recoveringClamp = () => pendingAnchor?.end === offset && target < offset ? pendingAnchor : undefined;
  let startEnd = 0;
  let closestGap = Infinity;

  function interrupt() {
    following = false;
    startEnd = target;
    closestGap = Infinity;
    pause();
    lastWrite = undefined;
    pendingAnchor = undefined;
  }

  function resume(end = offset, pendingJump = false) {
    following = true;
    offset = target = Math.max(0, end);
    pendingAnchor = undefined;
    pause();
    // A virtual list can report zero between replacing rows and applying scrollToEnd.
    lastWrite = pendingJump ? { kind: "jump", offset: target } : undefined;
  }

  return {
    following: () => following,
    interrupt,
    resume,
    pause,
    layout(contentHeight: number, viewportHeight: number) {
      if (!following) return false;
      const end = Math.max(0, contentHeight - viewportHeight);
      // A native clamp can arrive after several remeasurements, before the old height recovers.
      const clamp = recoveringClamp();
      if (clamp) clamp.next = Math.min(clamp.next, end);
      if (lastWrite === undefined && end !== target && end !== pendingAnchor?.end && !clamp) {
        if (end > target) pendingAnchor = { end: target, next: offset + (end - target), returnTo: offset };
        else if (end > offset && pendingAnchor?.end === offset && pendingAnchor.returnTo === offset) {
          // A wrapping row grew, then its estimate shrank before the list reported either offset.
          // The native anchor can visit the revised end and return once to the original bottom.
          pendingAnchor = { end, next: end, returnTo: offset };
        } else pendingAnchor = target === offset ? { end: target, next: end } : undefined;
      }
      target = end;
      return target !== (lastWrite?.offset ?? offset);
    },
    endDrag(start: number) {
      const gap = target - offset;
      const startGap = startEnd - start;
      const towardEnd = offset > start && gap <= startGap && closestGap < startGap;
      if (towardEnd && gap <= TAIL_DISTANCE) following = true;
      return towardEnd;
    },
    observe(event: ScrollEvent, mayResume: boolean) {
      const next = event.offset.y;
      const end = Math.max(0, event.contentSize.height - event.size.height);
      // Virtual rows can change their estimates as they mount. A height
      // correction and its offset correction describe the same viewport.
      const stableEnd = Math.abs(end - target) <= POSITION_EPSILON;
      const wentUp = stableEnd && next < offset - POSITION_EPSILON && next < end - POSITION_EPSILON;
      const anchor = pendingAnchor?.end === target ? pendingAnchor : recoveringClamp();
      const correction = stableEnd && anchor !== undefined && Math.abs(next - anchor.next) <= POSITION_EPSILON;
      pendingAnchor = correction && pendingAnchor?.returnTo !== undefined
        ? { end: target, next: pendingAnchor.returnTo }
        : undefined;
      const matchesWrite = lastWrite !== undefined && Math.abs(next - lastWrite.offset) <= POSITION_EPSILON;
      // After a clamp only the delayed animation offset can explain an upward report.
      if (following && wentUp && !correction &&
          (!lastWrite || (lastWrite.kind === "clampedAnimation" && !matchesWrite))) interrupt();
      // A growing list can move the anchor without closing the distance to the end.
      if (!following) {
        const gap = end - next;
        closestGap = Math.min(closestGap, gap);
        const closedGap = target - offset - gap;
        if (mayResume && end >= target - POSITION_EPSILON && next > offset &&
            closedGap > (stableEnd ? 0 : POSITION_EPSILON) && gap <= TAIL_DISTANCE) following = true;
      }
      if (!following || (lastWrite === undefined && target === offset)) target = end;
      // Reflow can report an anchor beyond the pending write before its own scroll event arrives.
      // A shorter measured list can acknowledge an end jump only at its clamped bottom.
      if (lastWrite && lastWrite.offset > end && stableEnd && next === end) {
        offset = next;
        if (lastWrite.kind === "jump") lastWrite = undefined;
        else lastWrite.kind = "clampedAnimation";
      } else if (lastWrite && matchesWrite) {
        offset = lastWrite.offset;
        lastWrite = undefined;
      } else offset = next;
    },
    observedOffset: () => offset,
    adjustForEditor(delta: number) {
      if (!following) writeOffset(Math.max(0, offset + delta));
    },
    frame(nowMs: number) {
      const remaining = target - (lastWrite?.offset ?? offset);
      if (!following || remaining === 0) {
        pause();
        return false;
      }
      // Exact critically damped step. Carry speed across new lines, never past the end.
      const dt = previousFrame === undefined ? 16 : Math.max(0, Math.min(nowMs - previousFrame, 50));
      previousFrame = nowMs;
      const decay = Math.exp(-dt / FOLLOW_TIME_MS);
      const slope = remaining / FOLLOW_TIME_MS - velocity;
      const gap = (remaining + slope * dt) * decay;
      velocity = (velocity + slope * dt / FOLLOW_TIME_MS) * decay;
      const next = gap <= POSITION_EPSILON || remaining <= 0 ? target : target - gap;
      pendingAnchor = undefined;
      lastWrite = { kind: "animation", offset: next };
      writeOffset(next);
      if (next === target) pause();
      return next < target;
    },
    reset() { resume(0); },
  };
}

export type AnswerOrder = { keys: string[]; key?: string; edits?: object; source_seq?: string };
export function answerCommitKeys(previous: AnswerOrder, next: AnswerOrder) {
  const { keys, key, edits } = next;
  if (!key || key !== previous.key || !edits || edits !== previous.edits ||
      previous.source_seq !== undefined || next.source_seq === undefined) return keys;
  const from = previous.keys.lastIndexOf(key), to = keys.lastIndexOf(key);
  if (from < 0 || to < 0 || (from === 0 && to === 0)) return keys;
  const suffix = keys.slice(to);
  if (previous.keys.length - from === suffix.length && suffix.every((item, i) => item === previous.keys[from + i])) return keys;
  const prefix = previous.keys.slice(0, from);
  const incoming = new Set(suffix);
  if (prefix.some(item => incoming.has(item))) return keys;
  // Web List 0.11 applies one splice per snapshot. Change the suffix first,
  // keeping the editor in the shared prefix, then in the shared suffix.
  return prefix.concat(suffix);
}

type EditorMeasureTarget = {
  measure(): Promise<{ pagePosition: { y: number }; bounds: { size: { height: number } } } | null | undefined>;
};

/** Keep the focused answer input inside the unobscured part of the transcript. */
export function createEditorVisibility(follow: ReturnType<typeof createTranscriptFollow>) {
  let focus: { node: EditorMeasureTarget } | undefined;
  let version = 0;
  const release = () => {
    ++version;
    focus = undefined;
  };
  return {
    active: () => !!focus,
    release,
    invalidate() { ++version; },
    focus(node: EditorMeasureTarget) {
      const current = { node };
      focus = current;
      return () => { if (focus === current) release(); };
    },
    async measure(list: EditorMeasureTarget, topInset: number, bottomInset: number, paused: () => boolean) {
      const current = focus;
      const request = ++version;
      if (!current || paused()) return;
      const offset = follow.observedOffset();
      const [viewport, body] = await Promise.all([list.measure(), current.node.measure()]);
      if (request !== version || current !== focus || offset !== follow.observedOffset() || !viewport || !body || paused()) return;
      const y = body.pagePosition.y - viewport.pagePosition.y;
      const bottom = viewport.bounds.size.height - bottomInset;
      const lastTop = Math.max(topInset, bottom - body.bounds.size.height);
      const delta = y - Math.max(topInset, Math.min(y, lastTop));
      if (Math.abs(delta) >= 1) follow.adjustForEditor(delta);
    },
  };
}
