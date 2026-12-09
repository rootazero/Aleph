// The context vial's liquid: a linearized shallow-water surface with reflecting
// walls and fixed substeps, ported from the retired Leptos panel's
// `context_vial/water.rs`. The level it shows always comes from the measured
// context window, never from a capacity baked into the panel.

import { SPRINGS } from "../../ui/motion";

export const VIAL_SURFACE_POINTS = 16;
export const VIAL_SUBSTEP = 1 / 120;
const MAX_STEPS = 6;
const SPEED = 20;
const FLOW_DAMPING = 4.5;
const SETTLED = 0.00002;
const FLOW_LIMIT = 0.25;
const SLOSH_MS = 2_000;
const SLOSH_THRESHOLD = 0.005;

export type VialSurface = {
  /** Adds a disturbance to the flow between the surface points. */
  disturb(amount: number): void;
  /** Advances the surface by `seconds` in bounded substeps; returns the steps taken. */
  advance(seconds: number): number;
  /** The surface offsets, in level units. */
  offsets(): number[];
  /** Whether the surface has come to rest. */
  isSettled(): boolean;
  /** Returns the surface to rest. */
  reset(): void;
};

export function createVialSurface(): VialSurface {
  let height = new Array<number>(VIAL_SURFACE_POINTS).fill(0);
  let flow = new Array<number>(VIAL_SURFACE_POINTS - 1).fill(0);
  let remainder = 0;

  const isSettled = () => height.concat(flow).every((value) => Math.abs(value) < SETTLED);

  const reset = () => {
    height = new Array<number>(VIAL_SURFACE_POINTS).fill(0);
    flow = new Array<number>(VIAL_SURFACE_POINTS - 1).fill(0);
    remainder = 0;
  };

  const disturb = (amount: number) => {
    const clamped = Math.max(-1, Math.min(1, amount));
    for (let index = 0; index < flow.length; index += 1) {
      const location = (index + 1) / VIAL_SURFACE_POINTS;
      const flux = flow[index] + clamped * location * (1 - location);
      flow[index] = Math.max(-FLOW_LIMIT, Math.min(FLOW_LIMIT, flux));
    }
  };

  const advance = (seconds: number): number => {
    if (isSettled() || !Number.isFinite(seconds) || seconds <= 0) return 0;
    remainder += Math.min(seconds, VIAL_SUBSTEP * MAX_STEPS);
    const steps = Math.min(Math.floor(remainder / VIAL_SUBSTEP + 1e-9), MAX_STEPS);
    remainder = Math.max(0, remainder - steps * VIAL_SUBSTEP);
    const courant = SPEED * VIAL_SUBSTEP;
    const decay = 1 - FLOW_DAMPING * VIAL_SUBSTEP;
    for (let step = 0; step < steps; step += 1) {
      for (let edge = 0; edge < flow.length; edge += 1) {
        flow[edge] = (flow[edge] + courant * (height[edge] - height[edge + 1])) * decay;
      }
      let inflow = 0;
      for (let index = 0; index < height.length; index += 1) {
        const outflow = index < flow.length ? flow[index] : 0;
        height[index] += courant * (inflow - outflow);
        inflow = outflow;
      }
    }
    if (isSettled()) reset();
    return steps;
  };

  return {
    disturb,
    advance,
    offsets: () => height.slice(),
    isSettled,
    reset,
  };
}

type FrameClock = {
  now(): number;
  request(callback: () => void): number;
  cancel(frame: number): void;
};

/** What the vial draws while it moves: the level on its way and the surface on it. */
export type VialFrame = { level: number; offsets: number[] };

const LEVEL_SETTLED = 0.0005;

/**
 * The vial's motion after a level change: the shown level rises or falls on
 * the `settle` spring while the surface sloshes, both stopping within two
 * seconds. A change during the motion retargets the spring from where the
 * liquid is, keeping its velocity, so the liquid never jumps. `publish(null)`
 * means "at rest: draw the measured level flat".
 */
export function createVialMotion(publish: (frame: VialFrame | null) => void, clock: FrameClock) {
  const surface = createVialSurface();
  const { stiffness, damping } = SPRINGS.settle;
  let previous: number | null = null;
  // The level the liquid shows while it moves; null at rest (it shows `previous`).
  let shown: number | null = null;
  let velocity = 0;
  let frame: number | undefined;
  let generation = 0;

  const stop = () => {
    generation += 1;
    if (frame !== undefined) clock.cancel(frame);
    frame = undefined;
  };

  const rest = () => {
    shown = null;
    velocity = 0;
    publish(null);
  };

  const advanceLevel = (target: number, seconds: number) => {
    let remaining = Math.min(seconds, VIAL_SUBSTEP * MAX_STEPS);
    while (remaining > 0 && shown !== null) {
      const step = Math.min(remaining, VIAL_SUBSTEP);
      velocity += (stiffness * (target - shown) - damping * velocity) * step;
      shown += velocity * step;
      remaining -= step;
    }
  };

  const update = (level: number | null, reducedMotion: boolean) => {
    const before = previous;
    previous = level;
    if (before === level && !reducedMotion) return;
    const from = shown ?? before;
    stop();
    surface.reset();
    if (reducedMotion || level === null || before === null || from === null) return rest();
    const delta = level - before;
    if (Math.abs(delta) < SLOSH_THRESHOLD && Math.abs(level - from) < SLOSH_THRESHOLD) return rest();

    shown = from;
    if (Math.abs(delta) >= SLOSH_THRESHOLD) surface.disturb(delta * 5);
    publish({ level: from, offsets: surface.offsets() });
    const started = clock.now();
    let lastFrame = started;
    const current = generation;
    const tick = () => {
      if (generation !== current) return;
      frame = undefined;
      const now = clock.now();
      if (now - started >= SLOSH_MS) return rest();
      const seconds = (now - lastFrame) / 1_000;
      lastFrame = now;
      surface.advance(seconds);
      advanceLevel(level, seconds);
      const levelSettled = Math.abs(level - (shown ?? level)) < LEVEL_SETTLED && Math.abs(velocity) < LEVEL_SETTLED;
      if (surface.isSettled() && levelSettled) return rest();
      publish({ level: shown ?? level, offsets: surface.offsets() });
      frame = clock.request(tick);
    };
    frame = clock.request(tick);
  };

  return { update, stop };
}
