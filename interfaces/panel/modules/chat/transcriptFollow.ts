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

  function interrupt() {
    following = false;
    previousFrame = undefined;
    lastWrite = undefined;
  }

  return {
    following: () => following,
    interrupt,
    resume() { following = true; },
    measure(gap: number) {
      target = Math.max(0, offset + gap);
    },
    observe(event: ScrollEvent, mayResume: boolean) {
      const next = event.offset.y;
      const end = Math.max(0, event.contentSize.height - event.size.height);
      // Virtual rows can change their estimates as they mount. A height
      // correction and its offset correction describe the same viewport.
      const wentUp = next < offset - POSITION_EPSILON && Math.abs(end - target) <= POSITION_EPSILON;
      if (following && wentUp && lastWrite === undefined) interrupt();
      if (!following && mayResume && end - next <= TAIL_DISTANCE && next >= offset) following = true;
      offset = next;
      target = end;
      lastWrite = undefined;
    },
    frame(nowMs: number) {
      const remaining = target - (lastWrite ?? offset);
      if (!following || remaining <= 0) {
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
    reset() {
      following = true;
      offset = 0;
      target = 0;
      previousFrame = undefined;
      lastWrite = undefined;
    },
  };
}
