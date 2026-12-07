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
export function vialStatus(measure: VialMeasure | null | undefined, chinese = false): string {
  if (!measure || measure.window <= 0) return chinese ? "上下文占用未知" : "Context occupancy unknown";
  const locale = chinese ? "zh-CN" : "en-US";
  const window = measure.window.toLocaleString(locale);
  if (measure.used === undefined) return chinese ? `上下文容量 ${window} token` : `${window} token window`;
  const usage = `${measure.used.toLocaleString(locale)} / ${window}`;
  const percent = vialPercent(measure) ?? 0;
  return `${usage} ${chinese ? "token" : "tokens"} (${percent}%)`;
}
