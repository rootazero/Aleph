// The context vial's liquid: a linearized shallow-water surface with reflecting
// walls and fixed substeps, ported from the retired Leptos panel's
// `context_vial/water.rs`. The level it shows always comes from the measured
// context window, never from a capacity baked into the panel.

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

export function createVialMotion(publish: (offsets: number[] | null) => void, clock: FrameClock) {
  const surface = createVialSurface();
  let previous: number | null = null;
  let frame: number | undefined;
  let generation = 0;

  const stop = () => {
    generation += 1;
    if (frame !== undefined) clock.cancel(frame);
    frame = undefined;
  };

  const update = (level: number | null, reducedMotion: boolean) => {
    const before = previous;
    previous = level;
    if (before === level && !reducedMotion) return;
    stop();
    surface.reset();
    publish(null);
    if (reducedMotion || level === null || before === null) return;
    const delta = level - before;
    if (Math.abs(delta) < SLOSH_THRESHOLD) return;

    surface.disturb(delta * 5);
    const started = clock.now();
    let lastFrame = started;
    const current = generation;
    const tick = () => {
      if (generation !== current) return;
      frame = undefined;
      const now = clock.now();
      if (now - started >= SLOSH_MS) {
        publish(null);
        return;
      }
      surface.advance((now - lastFrame) / 1_000);
      lastFrame = now;
      if (surface.isSettled()) {
        publish(null);
        return;
      }
      publish(surface.offsets());
      frame = clock.request(tick);
    };
    frame = clock.request(tick);
  };

  return { update, stop };
}
