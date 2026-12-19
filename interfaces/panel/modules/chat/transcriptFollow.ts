import type { ScrollEvent } from "nsh";

const TAIL_DISTANCE = 72;
const POSITION_EPSILON = 1;
const FOLLOW_TIME_MS = 65;

export function createTranscriptFollow(writeOffset: (offset: number) => void) {
  let following = true;
  let offset = 0;
  let target = 0;
  let previousFrame: number | undefined;
  let lastWrite: number | undefined;
  let startEnd = 0;
  let closestGap = Infinity;

  function interrupt() {
    following = false;
    startEnd = target;
    closestGap = Infinity;
    previousFrame = undefined;
    lastWrite = undefined;
  }

  function resume(end = offset) {
    following = true;
    offset = target = Math.max(0, end);
    previousFrame = lastWrite = undefined;
  }

  return {
    following: () => following,
    interrupt,
    resume,
    pause() { previousFrame = undefined; },
    layout(contentHeight: number, viewportHeight: number) {
      if (!following) return false;
      target = Math.max(0, contentHeight - viewportHeight);
      return target !== (lastWrite ?? offset);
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
      const wentUp = next < offset - POSITION_EPSILON && next < end - POSITION_EPSILON &&
        Math.abs(end - target) <= POSITION_EPSILON;
      if (following && wentUp && lastWrite === undefined) interrupt();
      // A growing list can move the anchor without closing the distance to the end.
      if (!following) {
        const gap = end - next;
        closestGap = Math.min(closestGap, gap);
        if (mayResume && next > offset && gap < target - offset && gap <= TAIL_DISTANCE) following = true;
      }
      if (!following || (lastWrite === undefined && target === offset)) target = end;
      offset = next;
      if (lastWrite !== undefined && next >= lastWrite - POSITION_EPSILON) lastWrite = undefined;
    },
    frame(nowMs: number) {
      const remaining = target - (lastWrite ?? offset);
      if (!following || remaining === 0) {
        previousFrame = undefined;
        return false;
      }
      const elapsed = previousFrame === undefined ? 16 : Math.min(nowMs - previousFrame, 50);
      previousFrame = nowMs;
      const movement = Math.max(2, remaining * (1 - Math.exp(-elapsed / FOLLOW_TIME_MS)));
      const next = remaining <= movement ? target : (lastWrite ?? offset) + movement;
      lastWrite = next;
      writeOffset(next);
      if (next === target) previousFrame = undefined;
      return next < target;
    },
    reset() { resume(0); },
  };
}
