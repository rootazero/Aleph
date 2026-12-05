// The occupancy the context vial shows: a fraction of the measured context
// window, never a capacity baked into the panel.

export type VialMeasure = { used?: number; window: number };

/** The occupancy the vial shows: a fraction of the measured window, or null when unknown. */
export function vialLevel(measure: VialMeasure | null | undefined): number | null {
  if (!measure || measure.used === undefined || measure.window <= 0) return null;
  return Math.min(1, Math.max(0, measure.used / measure.window));
}

/** The percentage the vial shows, or null when the occupancy is unknown. */
export function vialPercent(measure: VialMeasure | null | undefined): number | null {
  const level = vialLevel(measure);
  return level === null ? null : Math.round(level * 100);
}

/** The occupancy the trigger describes: the measured window, never a capacity of its own. */
export function vialStatus(measure: VialMeasure | null | undefined): string {
  if (!measure || measure.window <= 0) return "Context occupancy unknown";
  if (measure.used === undefined) return `${measure.window.toLocaleString()} token window`;
  const percent = vialPercent(measure) ?? 0;
  return `${measure.used.toLocaleString()} / ${measure.window.toLocaleString()} tokens (${percent}%)`;
}
