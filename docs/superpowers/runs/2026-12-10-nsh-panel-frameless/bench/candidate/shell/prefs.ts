// Bench stand-in for the Panel's prefs: the real one needs the Rust model.
import { signal } from "nsh";
export type Density = "compact" | "cozy" | "spacious";
export const DENSITY_CLASSES = {
  compact: { row: "px-2 py-1", gap: "gap-1" },
  cozy: { row: "px-3 py-1.5", gap: "gap-1.5" },
  spacious: { row: "px-4 py-2", gap: "gap-2" },
} as const;
export const backdrop = signal<string | null>(null);
export const paneBackdrop = () => backdrop();
