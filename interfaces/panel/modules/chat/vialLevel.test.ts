import { createTranslator } from "../../i18n";
import { expect, test } from "nsh/test";
import { vialLevel, vialPercent, vialShort, vialState, vialStatus } from "./vialLevel";

// The context window the panel's occupancy measurement reports.
const WINDOW_FIXTURE = 512_000;

const en = createTranslator(() => "en");
const zh = createTranslator(() => "zh-Hans");

test("Context vial level comes from the measured window", () => {
  expect(vialLevel({ used: 128_000, window: WINDOW_FIXTURE })).toBe(0.25);
  expect(vialLevel({ used: 0, window: WINDOW_FIXTURE })).toBe(0);
  expect(vialLevel({ used: 512_000, window: WINDOW_FIXTURE })).toBe(1);
  expect(vialLevel({ used: 530_000, window: WINDOW_FIXTURE })!).toBeGreaterThan(1);
  expect(vialLevel({ used: -5, window: WINDOW_FIXTURE })).toBe(0);
  expect(vialLevel({ window: WINDOW_FIXTURE })).toBe(null);
  expect(vialLevel(null)).toBe(null);
  expect(vialLevel({ used: 128_000, window: 0 })).toBe(null);
});

test("Context vial percentage follows the measured window", () => {
  expect(vialPercent({ used: 128_000, window: WINDOW_FIXTURE })).toBe(25);
  expect(vialPercent({ used: 200_000, window: WINDOW_FIXTURE })).toBe(39);
  expect(vialPercent({ window: WINDOW_FIXTURE })).toBe(null);
});

test("Context vial status names the measured window", () => {
  expect(vialStatus({ used: 128_000, window: WINDOW_FIXTURE }, en))
    .toBe("128,000 / 512,000 tokens (25%)");
  expect(vialStatus({ used: 0, window: WINDOW_FIXTURE }, en)).toBe("0 / 512,000 tokens (0%)");
  expect(vialStatus({ used: 214_000, window: WINDOW_FIXTURE }, en))
    .toBe("214,000 / 512,000 tokens (42%)");
  expect(vialStatus({ used: 420_000, window: WINDOW_FIXTURE }, en))
    .toBe("420,000 / 512,000 tokens (82%) — near limit");
  expect(vialStatus({ used: 512_000, window: WINDOW_FIXTURE }, zh))
    .toBe("512,000 / 512,000 token (100%) — 接近上限");
  expect(vialStatus({ used: 532_480, window: WINDOW_FIXTURE }, en))
    .toBe("532,480 / 512,000 tokens (104%) — over window");
  expect(vialStatus({ used: 532_480, window: WINDOW_FIXTURE }, zh))
    .toBe("532,480 / 512,000 token (104%) — 超出窗口");
  expect(vialStatus({ window: WINDOW_FIXTURE }, en)).toBe("512,000 token window");
  expect(vialStatus(null, en)).toBe("Context occupancy unknown");
});

test("Context vial state names the band the level is in", () => {
  expect(vialState(null)).toBe("unknown");
  expect(vialState(0)).toBe("empty");
  expect(vialState(0.79)).toBe("normal");
  expect(vialState(0.8)).toBe("warning");
  expect(vialState(1)).toBe("warning");
  expect(vialState(1.04)).toBe("overflow");
});

test("Context vial short form rounds to thousands", () => {
  expect(vialShort({ used: 214_000, window: WINDOW_FIXTURE })).toBe("214K / 512K");
  expect(vialShort({ used: 1_499, window: 1_000_000 })).toBe("1K / 1M");
  expect(vialShort({ used: 900, window: WINDOW_FIXTURE })).toBe("900 / 512K");
  expect(vialShort({ window: WINDOW_FIXTURE })).toBe(null);
  expect(vialShort(null)).toBe(null);
});

test("Context vial text agrees with the rounded percentage and rejects non-numbers", () => {
  expect(vialStatus({ used: 409_400, window: 512_000 }, en)).toBe("409,400 / 512,000 tokens (80%) — near limit");
  expect(vialStatus({ used: 514_000, window: 512_000 }, en)).toBe("514,000 / 512,000 tokens (100%) — near limit");
  expect(vialStatus({ used: 520_000, window: 512_000 }, en)).toBe("520,000 / 512,000 tokens (102%) — over window");
  expect(vialLevel({ used: Number.NaN, window: 512_000 })).toBe(null);
  expect(vialStatus({ used: Number.NaN, window: 512_000 }, en)).toBe("512,000 token window");
  expect(vialShort({ used: 999_500, window: 1_000_000 })).toBe("1M / 1M");
  expect(vialShort({ used: 214_000, window: 512_000 })).toBe("214K / 512K");
});
