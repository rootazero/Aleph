import { expect, test } from "nsh/test";
import { bandLayout, bandScrollOffset, parseWindowChrome } from "./titleBandModel";

const clusters = { left: 28, right: 64 };

test("bandLayout follows the reported caption buttons", () => {
  expect(bandLayout({ top: 28, left: 78, right: 0 }, 1180, clusters)).toEqual({ left: 86, right: 8, draggable: true, leftOnTop: false }); // macOS
  expect(bandLayout({ top: 28, left: 0, right: 0 }, 1180, clusters)).toEqual({ left: 8, right: 8, draggable: true, leftOnTop: false }); // macOS full screen
  expect(bandLayout({ top: 32, left: 0, right: 138 }, 1180, clusters)).toEqual({ left: 8, right: 146, draggable: true, leftOnTop: false }); // Windows
  expect(bandLayout({ top: 46, left: 96, right: 0 }, 1180, clusters)).toEqual({ left: 104, right: 8, draggable: true, leftOnTop: false }); // Linux, buttons left
  expect(bandLayout({ top: 46, left: 40, right: 96 }, 1180, clusters)).toEqual({ left: 48, right: 104, draggable: true, leftOnTop: false }); // Linux, buttons on both sides
  expect(bandLayout({ top: 0, left: 0, right: 0 }, 1180, clusters)).toEqual({ left: 8, right: 8, draggable: false, leftOnTop: false }); // Web, Linux full screen
});

test("bandLayout keeps both clusters apart when they just fit", () => {
  const width = 246;
  const out = bandLayout({ top: 32, left: 0, right: 138 }, width, clusters);
  expect(out.right).toBe(146);
  expect(out.leftOnTop).toBe(false);
  expect(out.left + clusters.left).toBe(width - out.right - clusters.right);
});

test("bandLayout raises the left cluster when the right cluster fully covers it at 218 points", () => {
  const out = bandLayout({ top: 32, left: 0, right: 138 }, 218, clusters);
  expect(out).toMatchObject({ left: 8, right: 146, leftOnTop: true });
});

test("bandLayout fits both clusters at the 320 point host minimum with Windows and Linux captions", () => {
  const width = 320;
  for (const chrome of [{ top: 32, left: 0, right: 138 }, { top: 46, left: 40, right: 96 }]) {
    const out = bandLayout(chrome, width, clusters);
    expect(out.leftOnTop).toBe(false);
    expect(out.left + clusters.left).toBeLessThanOrEqual(width - out.right - clusters.right);
  }
});

test("bandScrollOffset measures the fade from rest on native and Web", () => {
  const cases = [
    { web: false, offset: -40, inset: 40, expected: 0 },
    { web: false, offset: -28, inset: 40, expected: 12 },
    { web: false, offset: -42, inset: 40, expected: 0 },
    { web: true, offset: 0, inset: 40, expected: 0 },
    { web: true, offset: 12, inset: 40, expected: 12 },
    { web: false, offset: 12, inset: 0, expected: 12 },
  ];
  for (const { web, offset, inset, expected } of cases) {
    expect(bandScrollOffset(offset, inset, web)).toBe(expected);
  }
});

test("parseWindowChrome accepts finite points through 4096 and rejects bad payloads", () => {
  expect(parseWindowChrome({ top: 28.5, left: 78, right: 0 })).toEqual({ top: 28.5, left: 78, right: 0 });
  expect(parseWindowChrome({ top: 4096, left: 4096, right: 4096 })).toEqual({ top: 4096, left: 4096, right: 4096 });
  for (const bad of [
    null, {}, { ground: 1 }, { top: 0, left: 0 }, { top: -1, left: 0, right: 0 },
    { top: Number.NaN, left: 0, right: 0 }, { top: 5000, left: 0, right: 0 },
    { top: 0, left: Number.POSITIVE_INFINITY, right: 0 }, { top: 0, left: 0, right: "0" },
  ]) {
    expect(parseWindowChrome(bad)).toBeNull();
  }
});
