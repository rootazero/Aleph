import { expect, test } from "nsh/test";
import {
  VIAL_SUBSTEP,
  VIAL_SURFACE_POINTS,
  createVialSurface,
} from "./vialSurface";

test("an undisturbed surface stays level", () => {
  const surface = createVialSurface();
  expect(surface.advance(0.5)).toBe(0);
  expect(surface.offsets()).toEqual(new Array<number>(VIAL_SURFACE_POINTS).fill(0));
  expect(surface.isSettled()).toBe(true);
});

test("a disturbance settles with bounded substeps", () => {
  const surface = createVialSurface();
  surface.disturb(0.75);
  expect(surface.advance(45)).toBe(6);
  expect(surface.offsets().some((height) => Math.abs(height) > 0.001)).toBe(true);
  expect(Math.abs(surface.offsets().reduce((total, height) => total + height, 0))).toBeLessThan(1e-9);
  for (let step = 0; step < 720; step += 1) surface.advance(VIAL_SUBSTEP);
  expect(surface.isSettled()).toBe(true);
  expect(surface.offsets()).toEqual(new Array<number>(VIAL_SURFACE_POINTS).fill(0));
});

test("a disturbance never exceeds the flow limit", () => {
  const surface = createVialSurface();
  surface.disturb(4);
  surface.advance(VIAL_SUBSTEP);
  expect(surface.offsets().every((height) => Math.abs(height) <= 0.25)).toBe(true);
});
