import type { Translator } from "../../i18n";
// The occupancy the context vial shows: a fraction of the measured context
// window, never a capacity baked into the panel. A conversation can run past
// its window before compaction catches up, so the level is not capped at 1:
// the vial shows that as overflow instead of a full glass that hides it.

export type VialMeasure = { used?: number; window: number };

/** The band a level falls in; each band draws and reads differently. */
export type VialState = "unknown" | "empty" | "normal" | "warning" | "overflow";

/** From this share of the window on, the vial warns that compaction is near. */
export const VIAL_WARNING = 0.8;

/** The occupancy the vial shows: a fraction of the measured window (above 1 when over it), or null when unknown. */
export function vialLevel(measure: VialMeasure | null | undefined): number | null {
  if (!measured(measure)) return null;
  return Math.max(0, measure.used / measure.window);
}

/** The percentage the vial shows (above 100 when over the window), or null when the occupancy is unknown. */
export function vialPercent(measure: VialMeasure | null | undefined): number | null {
  const level = vialLevel(measure);
  return level === null ? null : Math.round(level * 100);
}

/** A window and a usage that are both real numbers: anything else is unknown, never `NaN%`. */
function measured(measure: VialMeasure | null | undefined): measure is { used: number; window: number } {
  return !!measure && Number.isFinite(measure.used) && Number.isFinite(measure.window) && measure.window > 0;
}

export function vialState(level: number | null): VialState {
  if (level === null) return "unknown";
  if (level <= 0) return "empty";
  if (level > 1) return "overflow";
  return level >= VIAL_WARNING ? "warning" : "normal";
}

/** The occupancy the trigger describes: the measured window, never a capacity of its own. */
export function vialStatus(measure: VialMeasure | null | undefined, t: Translator): string {
  if (!measure || !Number.isFinite(measure.window) || measure.window <= 0) return t("chat.panel.context_unknown");
  const locale = t.locale();
  const window = measure.window.toLocaleString(locale);
  if (!measured(measure)) return t("chat.panel.context_capacity", { window: String(window) });
  const usage = `${measure.used.toLocaleString(locale)} / ${window}`;
  const percent = vialPercent(measure) ?? 0;
  // The band follows the percentage the text shows, so "80%" always reads
  // "near limit" and "100%" never reads "over window".
  const state = vialState(percent / 100);
  const args = { usage, percent: String(percent) };
  if (state === "overflow") return t("chat.panel.context_overflow", args);
  if (state === "warning") return t("chat.panel.context_warning", args);
  return t("chat.panel.context_usage", args);
}

/** `214K / 512K`: the occupancy at a glance, for the context detail. */
export function vialShort(measure: VialMeasure | null | undefined): string | null {
  if (!measured(measure)) return null;
  return `${compactCount(measure.used)} / ${compactCount(measure.window)}`;
}

function compactCount(count: number): string {
  // 999,500 rounds to 1,000K: from there it is a million.
  if (count >= 999_500) return `${Math.round(count / 100_000) / 10}M`;
  if (count >= 1_000) return `${Math.round(count / 1_000)}K`;
  return String(Math.round(count));
}
