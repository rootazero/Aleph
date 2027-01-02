import { expect, test } from "nsh/test";
import { answerCommitKeys, createEditorVisibility, createTranscriptFollow, jumpToPrompt } from "./transcriptFollow";

test("a removed pinned source leaves the scroll position and follow state alone", () => {
  let offset = 230, interrupted = false;
  const jump = (keys: string[]) => jumpToPrompt(keys, "second", 16,
    () => { interrupted = true; }, ({ index, viewOffset }) => { offset = index * 100 - viewOffset; });
  jump(["first", "reply"]);
  expect([interrupted, offset]).toEqual([false, 230]);
  jump(["history", "first", "reply", "second"]);
  expect([interrupted, offset]).toEqual([true, 240]);
});

const scroll = (y: number, end: number) => ({
  offset: { x: 0, y }, contentSize: { width: 400, height: end + 300 },
  size: { width: 400, height: 300 }, zoomScale: 1,
});

test("tool after text moves partway on the first frame and settles without a scroll event", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.observe(scroll(80, 80), false);
  follow.layout(580, 300);
  expect(follow.frame(0)).toBe(true);
  expect(writes[0] > 80 && writes[0] < 280).toBe(true);
  for (let now = 16; now < 1000 && follow.frame(now); now += 16) {}
  expect(Math.abs(writes.at(-1)! - 280) <= 1).toBe(true);
  const count = writes.length;
  expect(follow.frame(1000)).toBe(false);
  expect(writes.length).toBe(count);
});

test("a shrinking tool clamps an unacknowledged write to the new bottom", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.layout(800, 300);
  follow.frame(0);
  expect(writes[0] > 10).toBe(true);
  follow.layout(310, 300);
  expect(follow.frame(16)).toBe(false);
  expect(writes.at(-1)).toBe(10);
  follow.observe(scroll(10, 10), false);
  expect(follow.following()).toBe(true);
});

test("an interrupted measurement cannot restart motion after resume or reset", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.layout(500, 300);
  follow.interrupt();
  follow.layout(700, 300);
  follow.resume();
  expect(follow.frame(16)).toBe(false);
  follow.layout(500, 300);
  follow.reset();
  expect(follow.frame(32)).toBe(false);
  expect(writes).toEqual([]);
});

test("a reflow cannot turn an upward drag into consent to follow", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(200);
  follow.interrupt();
  follow.observe(scroll(180, 200), false);
  follow.observe(scroll(280, 300), false);
  const inertia = follow.endDrag(200);
  follow.observe(scroll(380, 390), inertia);
  expect(follow.following()).toBe(false);
  expect(follow.frame(16)).toBe(false);
  expect(writes).toEqual([]);
});

test("an unchanged offset near the bottom cannot resume after an upward gesture", () => {
  const follow = createTranscriptFollow(() => {});
  follow.observe(scroll(200, 200), false);
  follow.interrupt();
  follow.observe(scroll(170, 200), true);
  follow.observe(scroll(170, 200), true);
  expect(follow.following()).toBe(false);
  follow.observe(scroll(180, 200), true);
  expect(follow.following()).toBe(true);
});

test("content size includes earlier rows and the footer and stays idle off bottom", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  expect(follow.layout(200, 300)).toBe(false);
  follow.observe(scroll(100, 100), false);
  expect(follow.layout(600, 300)).toBe(true);
  follow.frame(0);
  expect(writes[0] > 100 && writes[0] < 300).toBe(true);
  follow.interrupt();
  expect(follow.layout(800, 200)).toBe(false);
  expect(follow.frame(16)).toBe(false);
  expect(writes.length).toBe(1);
});

test("rounded native offsets preserve the last fraction of a spring step", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.layout(337, 300);
  for (let t = 0; t < 800 && follow.frame(t); t += 8) {
    follow.observe(scroll(Math.round(writes.at(-1)!), 37), false);
  }
  expect(writes.at(-1)).toBe(37);
  expect(follow.frame(800)).toBe(false);
});

test("resuming after a pause only spends a normal frame of motion", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.layout(500, 300);
  follow.frame(0);
  follow.pause();
  follow.frame(10000);
  expect(writes[1] > writes[0] && writes[1] - writes[0] < writes[0]).toBe(true);
});

test("native snapshot positioning hands off at the bottom before the first scroll report", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(1000);
  expect(follow.layout(1300, 300)).toBe(false);
  follow.layout(1500, 300);
  follow.frame(0);
  expect(writes[0] > 1000 && writes[0] < 1200).toBe(true);
});

test("native end positioning clamped by initial row measurements stays anchored across later measurements", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(2906, true);
  for (const [index, end] of [2672, 2876, 3080].entries()) {
    follow.layout(end + 300, 300);
    follow.observe(scroll(end, end), false);
    follow.frame(index * 16);
  }
  expect(writes).toEqual([]);
  expect(follow.observedOffset()).toBe(3080);
  expect(follow.following()).toBe(true);
});

test("a delayed bottom report for a shorter list cannot acknowledge the current end jump", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(2906, true);
  follow.layout(3206, 300);
  follow.observe(scroll(2672, 2672), false);
  follow.frame(0);
  expect(writes).toEqual([]);
  expect(follow.following()).toBe(true);
});

test("a native correction preserving the gap is not a gesture toward the bottom", () => {
  const follow = createTranscriptFollow(() => {});
  follow.observe(scroll(100, 100), false);
  follow.interrupt();
  follow.observe(scroll(80, 100), true);
  follow.observe(scroll(180, 200), true);
  expect(follow.following()).toBe(false);
});

test("downward dragging can finish near the bottom without a later scroll report", () => {
  const follow = createTranscriptFollow(() => {});
  follow.observe(scroll(0, 200), false);
  follow.interrupt();
  follow.observe(scroll(175, 200), false);
  expect(follow.following()).toBe(false);
  follow.endDrag(0);
  expect(follow.following()).toBe(true);
  follow.interrupt();
  follow.observe(scroll(160, 200), false);
  follow.endDrag(175);
  expect(follow.following()).toBe(false);
});

test("an upward scroll on a stable layout interrupts following without a drag signal", () => {
  const follow = createTranscriptFollow(() => {});
  follow.resume(258);
  follow.layout(1071, 813);
  follow.observe(scroll(231, 258), false);
  expect(follow.following()).toBe(false);
});

test("a delayed clamp to a transient bottom keeps following only for that report", () => {
  const follow = createTranscriptFollow(() => {});
  follow.resume(258);
  follow.layout(1071, 813);
  follow.layout(1044, 813);
  follow.layout(1071, 813);
  follow.observe(scroll(231, 258), false);
  expect(follow.following()).toBe(true);
  follow.observe(scroll(258, 258), false);
  expect(follow.following()).toBe(true);
  follow.observe(scroll(231, 258), false);
  expect(follow.following()).toBe(false);
});

test("a delayed clamp survives a partial recovery and is consumed once", () => {
  const follow = createTranscriptFollow(() => {});
  follow.resume(258);
  follow.layout(1044, 813);
  follow.layout(1057, 813);
  follow.layout(1071, 813);
  follow.observe(scroll(231, 258), false);
  expect(follow.following()).toBe(true);
  follow.observe(scroll(258, 258), false);
  follow.observe(scroll(231, 258), false);
  expect(follow.following()).toBe(false);
});

test("workspace collapse keeps following a delayed clamp before the old height fully recovers", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(700);
  for (const end of [164, 215, 163, 163, 189]) follow.layout(end + 815, 815);
  follow.observe(scroll(163, 189), false);
  expect(follow.following()).toBe(true);
  for (let now = 0; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(189);
  follow.observe(scroll(189, 189), false);
  follow.observe(scroll(163, 189), false);
  expect(follow.following()).toBe(false);
});

test("partial recovery accepts only the lowest clamp and respects explicit scroll input", () => {
  for (const [position, interrupted, expected] of [[145, false, true], [164, false, false], [145, true, false]] as const) {
    const follow = createTranscriptFollow(() => {});
    follow.resume(700);
    for (const end of [164, 215, 145, 189]) follow.layout(end + 815, 815);
    if (interrupted) follow.interrupt();
    follow.observe(scroll(position, 189), false);
    expect(follow.following()).toBe(expected);
  }
});

test("opposite anchor corrections after an acknowledged step keep moving to the bottom", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(204);
  follow.layout(1044, 813);
  follow.frame(0);
  const step = Math.fround(writes[0]);
  follow.observe(scroll(step, 231), false);
  follow.layout(1044, 813);
  follow.layout(1071, 813);
  follow.layout(1044, 813);
  follow.observe(scroll(step + 27, 231), false);
  follow.observe(scroll(step, 231), false);
  expect(follow.following()).toBe(true);
  for (let now = 16; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(231);
});

function reopenNarrowWorkspace(write: (offset: number) => void = () => {}) {
  const follow = createTranscriptFollow(write);
  follow.resume(196);
  follow.layout(1009, 813);
  follow.layout(1063, 813);
  follow.layout(1036, 813);
  follow.observe(scroll(223, 223), false);
  return follow;
}

test("a revised height estimate on workspace reopen preserves the tail through both native corrections", () => {
  const writes: number[] = [];
  const follow = reopenNarrowWorkspace(y => writes.push(y));
  follow.observe(scroll(196, 223), false);
  expect(follow.following()).toBe(true);
  for (let now = 0; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(223);
});

test("a revised height estimate on workspace reopen only excuses one exact return without input", () => {
  const different = reopenNarrowWorkspace();
  different.observe(scroll(190, 223), false);
  expect(different.following()).toBe(false);
  const repeated = reopenNarrowWorkspace();
  repeated.observe(scroll(196, 223), false);
  repeated.observe(scroll(223, 223), false);
  repeated.observe(scroll(196, 223), false);
  expect(repeated.following()).toBe(false);
  const wheel = reopenNarrowWorkspace();
  wheel.interrupt();
  wheel.observe(scroll(196, 223), false);
  expect(wheel.following()).toBe(false);
});

function afterAnchorShift(shift = 40) {
  const follow = createTranscriptFollow(() => {});
  follow.resume(100);
  follow.layout(500, 300);
  follow.layout(540, 300);
  follow.layout(500, 300);
  follow.observe(scroll(100 + shift, 200), false);
  return follow;
}

test("both anchor corrections must match the layout change", () => {
  const differentShift = afterAnchorShift(34);
  differentShift.observe(scroll(100, 200), false);
  expect(differentShift.following()).toBe(false);
  const differentReturn = afterAnchorShift();
  differentReturn.observe(scroll(94, 200), false);
  expect(differentReturn.following()).toBe(false);
});

test("the same upward movement on a stable layout interrupts after the correction", () => {
  const follow = afterAnchorShift();
  follow.observe(scroll(100, 200), false);
  expect(follow.following()).toBe(true);
  follow.observe(scroll(140, 200), false);
  follow.observe(scroll(100, 200), false);
  expect(follow.following()).toBe(false);
});

test("a wheel or drag interrupts between delayed anchor corrections", () => {
  for (const drag of [false, true]) {
    const follow = afterAnchorShift();
    follow.interrupt();
    follow.observe(scroll(100, 200), false);
    if (drag) follow.endDrag(140);
    expect(follow.following()).toBe(false);
    expect(follow.frame(16)).toBe(false);
  }
});

test("an upward drag to a transient bottom still interrupts following", () => {
  const follow = createTranscriptFollow(() => {});
  follow.resume(258);
  follow.layout(1044, 813);
  follow.layout(1071, 813);
  follow.interrupt();
  follow.observe(scroll(231, 258), false);
  follow.endDrag(258);
  expect(follow.following()).toBe(false);
});

test("a reflow ahead of a pending scroll does not turn its reply into an upward gesture", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(142);
  follow.layout(569, 300);
  follow.frame(0);
  follow.observe(scroll(169, 269), false);
  follow.observe(scroll(writes[0], 269), false);
  for (let now = 16; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(269);
});

function recoveredAnimation() {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(142);
  follow.layout(569, 300);
  follow.frame(0);
  const firstWrite = writes[0];
  follow.layout(430, 300);
  follow.observe(scroll(130, 130), false);
  follow.layout(569, 300);
  follow.observe(scroll(269, 269), false);
  return { follow, writes, firstWrite };
}

test("an upward scroll without a drag signal after clamp recovery stops the pending animation", () => {
  const { follow, writes, firstWrite } = recoveredAnimation();
  follow.observe(scroll(220, 269), false);
  expect(follow.following()).toBe(false);
  follow.observe(scroll(firstWrite, 269), false);
  expect(follow.frame(16)).toBe(false);
  expect(writes).toEqual([firstWrite]);
});

test("a delayed animation write after a temporary clamp and recovery keeps following", () => {
  const { follow, writes, firstWrite } = recoveredAnimation();
  follow.observe(scroll(firstWrite, 269), false);
  expect(follow.following()).toBe(true);
  for (let now = 16; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(269);
});

test("a delayed scroll report cannot replace a newer layout target", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.layout(400, 300);
  follow.frame(0);
  follow.layout(600, 300);
  follow.observe(scroll(writes[0], 100), false);
  for (let now = 16; now < 1000 && follow.frame(now); now += 16) {}
  expect(writes.at(-1)).toBe(300);
});

test("anchored while dock grows and a tool expands above the reading position", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(y => writes.push(y));
  follow.resume(400);
  follow.interrupt();
  follow.observe(scroll(280, 400), false);
  // Native key anchoring corrects the offset by 140 for the tool, not for the 36pt footer.
  expect(follow.layout(876, 300)).toBe(false);
  follow.observe(scroll(420, 576), true);
  expect(follow.frame(16)).toBe(false);
  expect(follow.following()).toBe(false);
  expect(writes).toEqual([]);
  follow.layout(780, 300);
  follow.observe(scroll(430, 490), true);
  expect(follow.following()).toBe(false);
  follow.observe(scroll(440, 490), true);
  expect(follow.following()).toBe(true);
});

test("a tool remeasurement cannot resume following within the tail distance", () => {
  const follow = createTranscriptFollow(() => {});
  follow.resume(300);
  follow.interrupt();
  follow.observe(scroll(250, 300), false);
  follow.layout(630, 300);
  follow.observe(scroll(280, 330), true);
  expect(follow.following()).toBe(false);
  follow.observe(scroll(290, 330), true);
  expect(follow.following()).toBe(true);
});

test("Web List retains the same answer cell when tool rows and Markdown both change on commit", () => {
  const live = ["older", "local", "tool/1", "answer", "tool/2", "tool/3", "text"];
  const saved = ["older", "user", "tool/1", "tool/2", "tool/3", "intermediate", "answer", "history"];
  const edits = {};
  const prior = { keys: live, key: "answer", edits };
  const next = { keys: saved, key: "answer", edits, source_seq: "24" };
  const step = answerCommitKeys(prior, next);
  // Web List v0.11 keeps only the common prefix and suffix of each splice.
  expect(step.slice(0, 4)).toEqual(live.slice(0, 4));
  expect(step.slice(3)).toEqual(saved.slice(6));
  expect(answerCommitKeys(prior, { ...next, edits: {} })).toBe(saved);
  expect(answerCommitKeys({ ...prior, source_seq: "18" }, next)).toBe(saved);
  expect(answerCommitKeys(prior, { ...next, key: "another" })).toBe(saved);
  expect(answerCommitKeys(prior, { keys: [] })).toEqual([]);
});

test("Web List retains the editor at the same index when both neighbors change", () => {
  const edits = {};
  const prior = { keys: ["local", "answer", "text"], key: "answer", edits };
  const next = { keys: ["user", "answer", "history"], key: "answer", edits, source_seq: "24" };
  expect(answerCommitKeys(prior, next)).toEqual(["local", "answer", "history"]);
  const sharedTail = ["user", "answer", "text"];
  expect(answerCommitKeys(prior, { ...next, keys: sharedTail })).toBe(sharedTail);
  expect(answerCommitKeys(prior, { ...next, edits: {} })).toBe(next.keys);
  expect(answerCommitKeys({ ...prior, source_seq: "18" }, next)).toBe(next.keys);
});

test("editor corrections use the observed offset only while following is interrupted", () => {
  const writes: number[] = [];
  const follow = createTranscriptFollow(offset => writes.push(offset));
  follow.resume(300);
  follow.interrupt();
  follow.adjustForEditor(-60);
  follow.adjustForEditor(-400);
  follow.resume(500);
  follow.adjustForEditor(100);
  expect(writes).toEqual([240, 0]);
});

const editorBox = (y: number, height = 30) => ({ pagePosition: { y }, bounds: { size: { height } } });
const editorFixture = () => {
  const writes: number[] = [];
  const pending: ((box: ReturnType<typeof editorBox>) => void)[] = [];
  const node = { measure: () => new Promise<ReturnType<typeof editorBox>>(resolve => pending.push(resolve)) };
  const list = { measure: async () => editorBox(10, 300) };
  const follow = createTranscriptFollow(offset => writes.push(offset));
  follow.resume(300);
  follow.interrupt();
  const editor = createEditorVisibility(follow);
  const blur = editor.focus(node);
  return { editor, follow, node, blur, writes, pending, read: () => editor.measure(list, 20, 50, () => false) };
};

test("editor ignores an older measurement returned after the current visible layout", async () => {
  const { read, pending, writes } = editorFixture();
  const first = read();
  const second = read();
  pending[1](editorBox(50));
  await second;
  pending[0](editorBox(-30));
  await first;
  expect(writes).toEqual([]);
});

test("editor ignores a delayed measurement after the same node regains focus", async () => {
  const { editor, node, blur, read, pending, writes } = editorFixture();
  const first = read();
  editor.release();
  editor.focus(node);
  blur();
  pending[0](editorBox(-30));
  await first;
  expect(writes).toEqual([]);
  const current = read();
  pending[1](editorBox(260));
  await current;
  expect(writes).toEqual([330]);
});

test("editor invalidates a read before the next layout frame and on blur", async () => {
  const { editor, blur, read, pending, writes } = editorFixture();
  const first = read();
  editor.invalidate();
  pending[0](editorBox(-30));
  await first;
  const second = read();
  blur();
  pending[1](editorBox(260));
  await second;
  expect(writes).toEqual([]);
});

test("editor never applies old geometry to a newly observed scroll offset", async () => {
  const { follow, read, pending, writes } = editorFixture();
  const first = read();
  follow.observe(scroll(400, 600), false);
  pending[0](editorBox(-30));
  await first;
  expect(writes).toEqual([]);
});
