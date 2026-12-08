import { LayoutAnimation, reduceMotion, type AnimatedValue } from "nsh";

// The Panel's three springs. Every motion names one; no page writes its own
// stiffness or damping (the style guard rejects the literals outside `ui/`).
//   snap   — direct feedback: presses, toggles, tab indicators
//   glide  — surfaces that appear: popovers, dialogs, panes
//   settle — ambient motion that should not draw the eye: the vial, counters
export const SPRINGS = {
  snap: { stiffness: 520, damping: 40 },
  glide: { stiffness: 380, damping: 34 },
  settle: { stiffness: 180, damping: 24 },
} as const;

export type SpringName = keyof typeof SPRINGS;

/** A style transition on a named spring, for state changes driven by classes (`active:`, `selected:`, `hover:`). */
export function springTransition(name: SpringName): string {
  const { stiffness, damping } = SPRINGS[name];
  return `ease-spring-[${stiffness},${damping}]`;
}

const STAGGER_STEP_MS = 24;
const STAGGER_MAX_STEPS = 3;

/**
 * Spring `value` to `target`. A running spring is retargeted, keeping its
 * velocity, so an interrupted motion continues instead of restarting.
 * `jump` lands on the target at once (a first placement); reduced motion
 * always does, whatever the caller asks. `reduced` stands in for the
 * system setting in tests only.
 */
export function springTo(
  value: Pick<AnimatedValue, "set" | "spring">,
  target: number,
  name: SpringName,
  options: { jump?: boolean; reduced?: boolean } = {},
): void {
  const reduced = options.reduced ?? reduceMotion();
  if (options.jump || reduced) {
    value.set(target);
    return;
  }
  void value.spring(target, SPRINGS[name]);
}

/** The entrance delay of the `index`th item of a list: 24 ms apart, at most three steps. */
export function staggerDelay(index: number): number {
  return Math.min(Math.max(index, 0), STAGGER_MAX_STEPS) * STAGGER_STEP_MS;
}

/**
 * Animate the frames the next commit changes on a named spring: rows that
 * stay slide to their new place and removed rows fade, so a list closes the
 * gap instead of jumping. Call it in the same tick as the state change; it
 * never delays the change. Under reduced motion the change lands at once.
 */
export function springNextLayout(name: SpringName, reduced: boolean = reduceMotion()): void {
  if (reduced) return;
  const { stiffness, damping } = SPRINGS[name];
  const spring = { type: "spring" as const, stiffness, damping };
  // `duration` is required by the config but unused by physical springs, which last until they settle.
  LayoutAnimation.configureNext({ duration: 300, update: spring, delete: { ...spring, property: "opacity" } });
}
