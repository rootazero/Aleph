import { expect, test } from "nsh/test";
import {
  VIAL_SUBSTEP,
  VIAL_SURFACE_POINTS,
  createVialMotion,
  createVialSurface,
} from "./vialSurface";

test("Context vial keeps an undisturbed surface level", () => {
  const surface = createVialSurface();
  expect(surface.advance(0.5)).toBe(0);
  expect(surface.offsets()).toEqual(new Array<number>(VIAL_SURFACE_POINTS).fill(0));
  expect(surface.isSettled()).toBe(true);
});

test("Context vial disturbance settles with bounded substeps", () => {
  const surface = createVialSurface();
  surface.disturb(0.75);
  expect(surface.advance(45)).toBe(6);
  expect(surface.offsets().some((height) => Math.abs(height) > 0.001)).toBe(true);
  expect(Math.abs(surface.offsets().reduce((total, height) => total + height, 0))).toBeLessThan(1e-9);
  for (let step = 0; step < 720; step += 1) surface.advance(VIAL_SUBSTEP);
  expect(surface.isSettled()).toBe(true);
  expect(surface.offsets()).toEqual(new Array<number>(VIAL_SURFACE_POINTS).fill(0));
});

test("Context vial disturbance never exceeds the flow limit", () => {
  const surface = createVialSurface();
  surface.disturb(4);
  surface.advance(VIAL_SUBSTEP);
  expect(surface.offsets().every((height) => Math.abs(height) <= 0.25)).toBe(true);
});

function motionFixture() {
  const frames = new Map<number, () => void>();
  let nextFrame = 0;
  let now = 0;
  let offsets: number[] | null = null;
  let level: number | null = null;
  const motion = createVialMotion((value) => { offsets = value?.offsets ?? null; level = value?.level ?? null; }, {
    now: () => now,
    request(callback) {
      const frame = ++nextFrame;
      frames.set(frame, callback);
      return frame;
    },
    cancel(frame) { frames.delete(frame); },
  });
  return {
    motion,
    frames,
    offsets: () => offsets,
    level: () => level,
    advanceTo(time: number) {
      now = time;
      const callbacks = [...frames.values()];
      frames.clear();
      callbacks.forEach((callback) => callback());
    },
  };
}

test("Context vial replaces the pending frame when occupancy rapidly reverses", () => {
  const { motion, frames, offsets, advanceTo } = motionFixture();
  motion.update(null, false);
  motion.update(0, false);
  expect(frames.size).toBe(0);
  motion.update(0.25, false);
  advanceTo(16);
  expect(offsets()![0]).toBeLessThan(0);
  const staleFrame = [...frames.values()][0];

  motion.update(1, false);
  motion.update(0, false);
  expect(frames.size).toBe(1);
  staleFrame();
  expect(frames.size).toBe(1);
  // The new motion starts flat from where the liquid was; the stale frame drew nothing.
  expect(offsets()!.every((height) => height === 0)).toBe(true);
  advanceTo(32);
  expect(offsets()![0]).toBeGreaterThan(0);

  motion.update(null, false);
  expect(frames.size).toBe(0);
  expect(offsets()).toBe(null);
});

test("Context vial flattens when reduced motion is enabled during animation", () => {
  const { motion, frames, offsets, advanceTo } = motionFixture();
  motion.update(0, false);
  motion.update(0.25, false);
  advanceTo(16);
  expect(offsets()![0]).toBeLessThan(0);

  motion.update(0.25, true);
  expect(frames.size).toBe(0);
  expect(offsets()).toBe(null);
  motion.update(0.75, true);
  motion.update(0.75, false);
  expect(frames.size).toBe(0);
  motion.update(0.5, false);
  expect(frames.size).toBe(1);
});

test("Context vial stops within two seconds of the level change, including a late first frame", () => {
  const { motion, frames, offsets, advanceTo } = motionFixture();
  motion.update(0.25, false);
  motion.update(0.75, false);
  advanceTo(1_999);
  expect(offsets()!.some((height) => height !== 0)).toBe(true);
  expect(frames.size).toBe(1);
  advanceTo(2_000);
  expect(offsets()).toBe(null);
  expect(frames.size).toBe(0);
});

test("Context vial cancels animation on disposal even when a frame was already queued", () => {
  const { motion, frames, offsets } = motionFixture();
  motion.update(0.25, false);
  motion.update(0.75, false);
  const staleFrame = [...frames.values()][0];
  motion.stop();
  expect(frames.size).toBe(0);
  staleFrame();
  expect(offsets()!.every((height) => height === 0)).toBe(true);
  expect(frames.size).toBe(0);
});

test("Context vial liquid rises on the settle spring instead of jumping", () => {
  const { motion, level, advanceTo } = motionFixture();
  motion.update(0.25, false);
  motion.update(0.75, false);
  expect(level()).toBe(0.25);
  advanceTo(16);
  expect(level()!).toBeGreaterThan(0.25);
  expect(level()!).toBeLessThan(0.75);
  for (let time = 32; time <= 1_200; time += 16) advanceTo(time);
  expect(level() === null || Math.abs(level()! - 0.75) < 0.01).toBe(true);
});

test("Context vial retargets from where the liquid is, keeping its velocity", () => {
  const { motion, level, advanceTo } = motionFixture();
  motion.update(0, false);
  motion.update(0.5, false);
  for (let time = 16; time <= 96; time += 16) advanceTo(time);
  const midway = level()!;
  expect(midway).toBeGreaterThan(0);
  expect(midway).toBeLessThan(0.5);
  motion.update(1, false);
  expect(level()).toBe(midway);
  advanceTo(112);
  expect(level()!).toBeGreaterThan(midway);
});
