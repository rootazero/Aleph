import { expect, test } from "nsh/test";
import { vialLevel, vialPercent, vialStatus } from "./vialLevel";

// The context window the panel's occupancy measurement reports.
const WINDOW_FIXTURE = 512_000;

test("Context vial level comes from the measured window", () => {
  expect(vialLevel({ used: 128_000, window: WINDOW_FIXTURE })).toBe(0.25);
  expect(vialLevel({ used: 0, window: WINDOW_FIXTURE })).toBe(0);
  expect(vialLevel({ used: 513_000, window: WINDOW_FIXTURE })).toBe(1);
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
  expect(vialStatus({ used: 128_000, window: WINDOW_FIXTURE }))
    .toBe("128,000 / 512,000 tokens (25%)");
  expect(vialStatus({ used: 0, window: WINDOW_FIXTURE })).toBe("0 / 512,000 tokens (0%)");
  expect(vialStatus({ used: 513_000, window: WINDOW_FIXTURE }))
    .toBe("513,000 / 512,000 tokens (100%)");
  expect(vialStatus({ window: WINDOW_FIXTURE })).toBe("512,000 token window");
  expect(vialStatus(null)).toBe("Context occupancy unknown");
});
